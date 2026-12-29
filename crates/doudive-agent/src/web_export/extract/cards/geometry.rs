//! Some renderers flatten cards into independently positioned siblings.
//! Recover column and row boundaries from repeated photos in logical screen
//! coordinates, not a fixed grid width, screen resolution or site selector.
use super::*;

fn middle(n: &Node) -> (i32, i32) {
    let [x, y, w, h] = n.rect;
    (x + w / 2, y + h / 2)
}
fn same_size(a: &Node, b: &Node) -> bool {
    [2, 3]
        .iter()
        .all(|&i| a.rect[i].abs_diff(b.rect[i]) <= (a.rect[i] / 7) as u32)
}
fn inside(n: &Node, left: i32, top: i32, right: i32, bottom: i32) -> bool {
    let (x, y) = middle(n);
    (left..right).contains(&x) && (top..bottom).contains(&y) && n.rect[2] <= (right - left) * 5 / 4
}
// With native lazy loading, image nodes can be absent below the fold.
// Treat every priced heading as its own tile. Validate spatial containment
// and tree order, then parse the same field types as for grouped cards.
pub(super) fn headings(nodes: &[Node], page: u16) -> Option<Result<WebRows>> {
    let mut main = vec![];
    for (i, n) in nodes.iter().enumerate().filter(|(_, n)| marker(n)) {
        if !n.text.starts_with(SIGNS) && primary(nodes, i, i + 1).is_none() {
            continue;
        }
        if main.len() >= MAX_ROWS {
            return Some(Err(anyhow::anyhow!("价格数量超限")));
        }
        let (cx, cy) = middle(n);
        let root = (i.saturating_sub(28)..i).rev().find(|&j| {
            let t = &nodes[j];
            let [x, y, w, h] = t.rect;
            t.role == Heading
                && w >= 72
                && t.end <= i
                && (x - 6..=x + w + 6).contains(&cx)
                && (y + h - 6..=y + h + 135).contains(&cy)
                && title_like(&t.text)
        })?;
        // Do not split alternate prices of a single title into two records.
        if main.last().is_some_and(|&(j, _)| j == root) {
            return Some(Err(anyhow::anyhow!("一个标题对应多个候选主价")));
        }
        main.push((root, i));
    }
    if main.len() < 2 {
        return None;
    }
    let cohort = nodes[main[0].0].parent;
    if main.iter().any(|(j, _)| nodes[*j].parent != cohort) {
        return None;
    }
    let mut virtual_nodes = Vec::with_capacity(main.len() * 7);
    for (j, &(title, idx)) in main.iter().enumerate() {
        let h = &nodes[title];
        let [x, y, w, _] = h.rect;
        let end = main.get(j + 1).map_or(nodes.len(), |t| t.0).min(idx + 30);
        let bottom = nodes[idx].rect[1] + 95;
        let base = virtual_nodes.len();
        // Synthetic boundaries exist only in this local slice. Never use
        // them to choose or authorize a physical input target.
        virtual_nodes.push(Node {
            clipped: false,
            role: Item,
            rect: [x, y, w.max(120), bottom - y],
            text: String::new(),
            parent: None,
            end: 0,
        });
        for fragment in nodes[title..end].iter().filter(|v| {
            matches!(v.role, Heading | Text | Link) && inside(v, x - 8, y - 4, x + w + 8, bottom)
        }) {
            virtual_nodes.push(Node {
                clipped: false,
                role: fragment.role,
                text: fragment.text.clone(),
                rect: fragment.rect,
                parent: Some(base),
                end: virtual_nodes.len() + 1,
            });
        }
        virtual_nodes[base].end = virtual_nodes.len();
    }
    // The first row of a responsive grid can have wider featured tiles.
    // The pairing above is its own layout proof, independent of width.
    Some((|| {
        let mut rows = vec![];
        let mut unit = None;
        for (i, t) in virtual_nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.role == Item)
        {
            let ids = (i + 1..t.end)
                .filter(|&p| marker(&virtual_nodes[p]))
                .collect::<Vec<_>>();
            let (symbol, row) = product(&virtual_nodes, i, &ids, page)?;
            ensure!(unit.is_none_or(|s| s == symbol), "页面包含多种货币");
            unit = Some(symbol);
            rows.push(row);
        }
        Ok(WebRows::Products {
            rows,
            symbol: unit.context("货币单位缺失")?,
        })
    })())
}

pub(super) fn tiles(nodes: &[Node], page: u16) -> Result<WebRows> {
    let photos = nodes
        .iter()
        .filter(|n| {
            n.role == Image && (80..=800).contains(&n.rect[2]) && (76..=800).contains(&n.rect[3])
        })
        .collect::<Vec<_>>();
    ensure!(
        (2..=MAX_ROWS * 2).contains(&photos.len()),
        "未找到可核实的重复商品区域"
    );
    let mut tiles = photos
        .iter()
        .map(|v| {
            photos
                .iter()
                .copied()
                .filter(|p| same_size(v, p))
                .collect::<Vec<_>>()
        })
        .max_by_key(|v| v.len())
        .context("商品边界无法确认")?;
    ensure!(
        tiles.len() >= 2 && tiles.len() * 2 > photos.len(),
        "有多个不能区分的图片区域"
    );
    tiles.sort_by_key(|n| (n.rect[1], n.rect[0]));
    tiles.dedup_by(|a, b| a.rect == b.rect);
    ensure!(
        (2..=MAX_ROWS).contains(&tiles.len()),
        "商品图片重叠或数量超限"
    );
    let mut flat = Vec::with_capacity(nodes.len());
    for &image in &tiles {
        let [x, y, w, h] = image.rect;
        let mut left = x - w / 8;
        let mut right = x + w + w / 8;
        let mut bottom = y + h + (w * 3 / 2).clamp(140, 390);
        for &other in &tiles {
            if std::ptr::eq(image, other) {
                continue;
            }
            let [l, t, ow, _] = other.rect;
            if t.abs_diff(y) < (h / 3) as u32 {
                if l < x {
                    left = left.max((l + ow + x) / 2)
                } else {
                    right = right.min((x + w + l) / 2)
                }
            } else if t > y && l.abs_diff(x) < (w / 3) as u32 {
                bottom = bottom.min(t);
            }
        }
        ensure!(
            right - left >= w * 3 / 4 && bottom > y + h + 25,
            "商品边界重叠，未跨区域补写"
        );
        let mut fragments = nodes
            .iter()
            .filter(|n| {
                matches!(n.role, Text | Heading | Link)
                    && !n.text.is_empty()
                    && n.rect[3] > 0
                    && n.rect[3] <= 130
                    && inside(n, left, y + h - 3, right, bottom)
            })
            .filter(|n| n.role == Text || n.end <= nodes.len() && !n.text.contains(SIGNS))
            .collect::<Vec<_>>();
        fragments.sort_by_key(|v| (middle(v).1 / 8, v.rect[0]));
        ensure!(
            fragments.iter().any(|n| marker(n)),
            "部分图片下方缺少可核对的价格，未保存部分结果"
        );
        let root = flat.len();
        flat.push(Node {
            clipped: false,
            role: Item,
            rect: [x, y, w, bottom - y],
            text: String::new(),
            parent: None,
            end: 0,
        });
        for n in std::iter::once(image).chain(fragments) {
            let index = flat.len();
            flat.push(Node {
                clipped: false,
                role: n.role,
                rect: n.rect,
                text: n.text.clone(),
                parent: Some(root),
                end: index + 1,
            });
        }
        flat[root].end = flat.len();
    }
    let anchors = nodes
        .iter()
        .filter(|n| marker(n) && n.text.starts_with(SIGNS))
        .count();
    ensure!(tiles.len() == anchors, "图片与价格数量不一致，未保存残表");
    containers(&flat, page, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> Vec<Node> {
        let mut nodes = vec![];
        for (x, y, title, price) in [
            (357, 303, "Copper desk lamp", "$29.75"),
            (80, 10, "Woven bag", "$12.99"),
            (357, 10, "Cotton shirt", "$30"),
            (80, 303, "Green coat", "$51"),
        ] {
            for (role, off_y, h, s) in [
                (Image, 0, 180, title),
                (Text, 219, 17, price),
                (Text, 246, 19, "42 sold"),
            ] {
                nodes.push(Node {
                    clipped: false,
                    role,
                    text: s.into(),
                    rect: [x, y + off_y, 223, h],
                    parent: None,
                    end: nodes.len() + 1,
                });
            }
        }
        nodes
    }
    #[test]
    fn shuffled_siblings_and_adjacent_columns_are_isolated() {
        let data = tiles(&layout(), 1).unwrap();
        let WebRows::Products { rows, symbol } = data else {
            panic!()
        };
        assert_eq!(symbol, '$');
        assert_eq!(
            rows.iter().map(|v| v.price_fen).collect::<Vec<_>>(),
            [1299, 3000, 5100, 2975]
        );
        assert_eq!(rows[0].name, "Woven bag");
        assert!(rows
            .iter()
            .all(|r| r.sales == "42 sold" && r.shop == "未显示"));
        let mut missing = layout();
        missing[1].text.clear();
        assert!(tiles(&missing, 1).is_err());
    }
}
