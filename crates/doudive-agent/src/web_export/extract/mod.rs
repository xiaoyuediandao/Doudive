//! A page is a bounded, immutable snapshot. The extractor has no URL,
//! browser, model, input controller or site-specific selectors. Recognize
//! recurring containers, then read strictly inside each row/card.
mod cards;
mod records;

use anyhow::{ensure, Context, Result};
use doudive_ark::types::WebListKind;
use doudive_documents::products::{Product, WebRecord, WebRows, MAX_FIELDS, MAX_RECORDS, MAX_ROWS};
use doudive_macos_sys::ax::{ListNode as Node, ListPage, ListRole::*};
use std::collections::HashSet;

fn clean(s: &str) -> String {
    s.trim().replace(['\n', '\r', '\t'], " ")
}

fn contents(nodes: &[Node], i: usize) -> &[Node] {
    &nodes[i + 1..nodes[i].end]
}

fn text(nodes: &[Node], i: usize) -> String {
    let pieces = contents(nodes, i)
        .iter()
        .filter(|v| v.role == Text && !v.text.is_empty())
        .map(|v| v.text.as_str())
        .collect::<Vec<_>>();
    if pieces.is_empty() {
        let n = &nodes[i];
        let label = if n.text.is_empty() {
            contents(nodes, i)
                .iter()
                .find(|v| matches!(v.role, Link | Image | Heading) && !v.text.is_empty())
                .map_or("", |v| &v.text)
        } else {
            &n.text
        };
        clean(label)
    } else {
        clean(&pieces.join(" "))
    }
}

pub(super) fn read(page: &ListPage, layout: WebListKind) -> Result<WebRows> {
    let p = page.page.unwrap_or(1);
    let result = match layout {
        WebListKind::Products => cards::products(&page.nodes, p),
        WebListKind::Table => records::table(&page.nodes, p),
        WebListKind::List => records::list(&page.nodes, p),
    };
    if page.blocked_frame && result.is_err() {
        anyhow::bail!("请先确认登录或弹窗，未读取内嵌页面")
    }
    let data = result?;
    ensure!(
        (1..=data.row_limit()).contains(&data.len()),
        "网页没有可核实的记录或超出行数上限"
    );
    Ok(data)
}

/// Never silently drop a repeated card (e.g. a paid result on both pages).
/// Do reject a stale/reordered first-page grid during asynchronous paging.
fn fresh<T: Eq + std::hash::Hash>(
    old: impl Iterator<Item = T>,
    new: impl Iterator<Item = T>,
) -> bool {
    let old = old.collect::<Vec<_>>();
    let new = new.collect::<Vec<_>>();
    let old_set = old.iter().collect::<HashSet<_>>();
    let new_set = new.iter().collect::<HashSet<_>>();
    let additional = new_set.difference(&old_set).count();
    // A query can have an extremely small catalogue. For a highly
    // overlapping next page require multiple new records *and* a new
    // ordering across most positions. A price/sales tick is not proof.
    let retained = old.iter().zip(&new).filter(|(a, b)| a == b).count();
    additional > 0
        && (additional * 4 >= new_set.len() || additional >= 2 && retained * 2 < new.len())
}
pub(super) fn check_next(a: &WebRows, b: &WebRows) -> Result<()> {
    ensure!(
        a.len() + b.len() <= a.row_limit(),
        "合计记录超过上限，未保存部分结果"
    );
    match (a, b) {
        (
            WebRows::Products {
                rows: old,
                symbol: l,
            },
            WebRows::Products {
                rows: new,
                symbol: r,
            },
        ) => {
            ensure!(l == r, "两页货币不一致");
            fn key(v: &Product) -> (&str, &str) {
                (&v.name, &v.shop)
            }
            ensure!(
                fresh(old.iter().map(key), new.iter().map(key)),
                "下一页商品尚未刷新"
            );
        }
        (
            WebRows::Records {
                headers: l,
                rows: old,
                is_table: lt,
            },
            WebRows::Records {
                headers: r,
                rows: new,
                is_table: rt,
            },
        ) => {
            ensure!(l == r && lt == rt, "两页的字段不一致");
            ensure!(
                fresh(old.iter().map(|v| &v.cells), new.iter().map(|v| &v.cells)),
                "下一页列表尚未刷新"
            );
        }
        _ => anyhow::bail!("翻页后网页布局已改变"),
    }
    Ok(())
}
pub(super) fn combine(mut a: WebRows, b: WebRows) -> Result<WebRows> {
    check_next(&a, &b)?;
    match (&mut a, b) {
        (WebRows::Products { rows: a, .. }, WebRows::Products { rows: b, .. }) => a.extend(b),
        (WebRows::Records { rows: a, .. }, WebRows::Records { rows: b, .. }) => a.extend(b),
        _ => unreachable!(),
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap_does_not_allow_a_stale_grid_or_erase_real_listings() {
        let old = (0..47).collect::<Vec<_>>();
        assert!(!fresh(old.iter(), old.iter()));
        assert!(!fresh(old.iter(), old.iter().rev()));
        assert!(!fresh(0..47, 1..48));
        assert!(fresh(0..47, (4..51).rev()));
        let list = |p: u16, values: &[&str]| WebRows::Records {
            is_table: false,
            headers: vec!["标题".into(), "摘要".into()],
            rows: values
                .iter()
                .map(|v| WebRecord {
                    page: p,
                    cells: vec![v.to_string(), String::new()],
                })
                .collect(),
        };
        let a = list(2, &["one", "two", "three"]);
        assert!(combine(a.clone(), a.clone()).is_err());
        let WebRows::Records { rows, .. } = combine(a, list(3, &["two", "four", "five"])).unwrap()
        else {
            panic!()
        };
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[1].cells, rows[3].cells);
    }
}
