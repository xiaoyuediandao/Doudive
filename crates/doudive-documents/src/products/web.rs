//! Cross-site reports. Keep the rendered order and inert, literal cell
//! content. Only page numbers, counts and verified prices are numeric.
use super::*;
use std::collections::BTreeMap;

pub const MAX_FIELDS: usize = 22;
/// A simple article index or data table can have hundreds of rows in
/// a single document. Product cards have their own smaller budget.
pub const MAX_RECORDS: usize = 1000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebRecord {
    pub page: u16,
    pub cells: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WebRows {
    Products {
        rows: Vec<Product>,
        symbol: char,
    },
    Records {
        headers: Vec<String>,
        rows: Vec<WebRecord>,
        is_table: bool,
    },
}
impl WebRows {
    pub fn row_limit(&self) -> usize {
        match self {
            Self::Products { .. } => MAX_ROWS,
            Self::Records { .. } => MAX_RECORDS,
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Products { rows, .. } => rows.len(),
            Self::Records { rows, .. } => rows.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Products { .. } => "网页商品",
            Self::Records { is_table: true, .. } => "网页表格",
            Self::Records { .. } => "网页列表",
        }
    }
}

fn page_summary(stamp: &str, pages: BTreeMap<u16, [usize; 3]>, products: bool) -> Table {
    let count = pages.values().map(|v| v[0]).sum::<usize>();
    let headers = if products {
        labels([
            "页码",
            "商品数",
            "显示销量",
            "未显示销量",
            "显示店名",
            "未显示店名",
        ])
    } else {
        labels([
            "页码",
            "记录数",
            "非空单元格",
            "空白单元格",
            "原表列数",
            "单元格总数",
        ])
    };
    let rows = pages
        .into_iter()
        .map(|(p, [n, filled, k])| {
            let total = if products { n } else { n * k };
            [
                p as usize,
                n,
                filled,
                total - filled,
                k,
                if products { n - k } else { total },
            ]
            .map(|v| v.to_string())
            .to_vec()
        })
        .collect();
    Table {
        title: "逐页核对".into(),
        stamp: stamp.into(),
        caption: format!(
            "共 {count} 条记录      /      统计范围为本次读取的网页内容，空白字段按原样保留。"
        ),
        headers,
        widths: vec![16, 19, 24, 24, 26, 28],
        formats: vec![Count; 6],
        rows,
    }
}

fn encode(data: &WebRows, date: &str, source: &str, subject: Option<&str>) -> Result<Vec<u8>> {
    ensure!(
        (1..=data.row_limit()).contains(&data.len()),
        "网页记录为空或行数超限"
    );
    ensure!(
        !source.is_empty()
            && source.len() <= 253
            && source
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
        "缺少网页来源"
    );
    let mut pages = BTreeMap::<u16, [usize; 3]>::new();
    let stamp = format!("{source}     /     {date}");
    match data {
        WebRows::Products { rows, symbol } => {
            let (mut detail, mut shops) = tables(rows, date, subject)?;
            detail.stamp.clone_from(&stamp);
            shops.stamp.clone_from(&stamp);
            detail.headers[4] = format!("主价（{symbol}）");
            detail.headers[5] = "销售情况".into();
            detail.widths = vec![9, 9, 13, 52, 18, 20, 31, 23, 28];
            shops.headers[5] = format!("最低价（{symbol}）");
            shops.headers[6] = format!("最高价（{symbol}）");
            shops.headers[7] = "广告标记数".into();
            shops.widths[7] = 16;
            let mut absent = 0;
            for item in rows {
                let v = pages.entry(item.page).or_default();
                v[0] += 1;
                v[1] += usize::from(item.sales != "未显示");
                v[2] += usize::from(!matches!(
                    item.shop.as_str(),
                    "未读到" | "未显示" | "未标明"
                ));
                absent += usize::from(item.sales == "未显示");
            }
            let n = rows.len();
            let start = format!("{n} 件商品     /     {} 页", pages.len());
            let (summary, name) = if shops.rows.is_empty() {
                detail.caption =
                    format!("{start}          主价按卡片原文记录，未显示的店名和销量不作推测。");
                (page_summary(&stamp, pages, true), "逐页核对")
            } else {
                detail.caption = format!(
                    "{start}     /     {} 家店铺     /     {absent} 件未显示销量          品类参考卡片与标题，付款数按原文保留。主价以采集时的页面为准。",
                    shops.rows.len()
                );
                (shops, "店铺汇总")
            };
            package(&detail, &summary, "商品明细", name, *symbol)
        }
        WebRows::Records {
            headers,
            rows,
            is_table,
        } => {
            let n = headers.len();
            ensure!((2..=MAX_FIELDS).contains(&n), "网页列数超限");
            ensure!(
                rows.iter()
                    .flat_map(|r| &r.cells)
                    .map(String::len)
                    .sum::<usize>()
                    <= 4_000_000,
                "网页表格文字总量超限"
            );
            let mut values = Vec::with_capacity(rows.len());
            let units = |s: &str| {
                s.chars()
                    .map(|c| if c.is_ascii() { 1 } else { 2 })
                    .sum::<usize>()
            };
            let mut widths = vec![12, 16];
            widths.extend(headers.iter().map(|s| (units(s) + 7).clamp(14, 55)));
            for (i, r) in rows.iter().enumerate() {
                ensure!(r.page > 0 && r.cells.len() == n, "网页表格列数不符");
                let v = pages.entry(r.page).or_default();
                v[0] += 1;
                v[1] += r.cells.iter().filter(|c| !c.is_empty()).count();
                v[2] = n;
                let mut row = vec![r.page.to_string(), (i + 1).to_string()];
                for (j, c) in r.cells.iter().enumerate() {
                    let limit = match headers[j].as_str() {
                        "摘要" | "正文" => 72,
                        "标题" => 55,
                        _ if j == 0 => 74,
                        _ => 48,
                    };
                    widths[j + 2] = widths[j + 2].max((units(c) + 6).min(limit));
                    row.push(c.clone());
                }
                values.push(row);
            }
            if n <= 3 {
                widths[2] = widths[2].max(57);
                widths[3] = widths[3].max(32);
            }
            if n >= 4 {
                widths[n + 1] = widths[n + 1].max(22);
            }
            let mut names = labels(["页码", "序号"]);
            names.extend_from_slice(headers);
            let mut formats = vec![Count, Count];
            formats.extend(vec![Text; n]);
            let title = if *is_table {
                "表格明细"
            } else {
                "列表明细"
            };
            let detail = Table {
                title: title.to_owned(),
                stamp: stamp.clone(),
                caption: format!(
                    "{} 条记录     /     {} 页     /     {n} 个字段          按网页顺序保留原文。",
                    data.len(),
                    pages.len()
                ),
                headers: names,
                widths,
                formats,
                rows: values,
            };
            package(
                &detail,
                &page_summary(&stamp, pages, false),
                title,
                "逐页核对",
                '¥',
            )
        }
    }
}

/// Publish only after both sheets have been read back, using the same
/// exclusive creation and cancellation checks as other local reports.
pub fn publish_web(
    data: &WebRows,
    date: &str,
    source: &str,
    subject: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    ensure!(!cancelled(), "任务已停止");
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|v| v.is_absolute())
        .context("无法定位下载目录")?;
    let bytes = encode(data, date, source, subject)?;
    publish_download(&home, &bytes, data.label(), "xlsx", date, cancelled, |_| {
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn part(bytes: &[u8], key: &str) -> String {
        let mut arc = ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut out = String::new();
        arc.by_name(key).unwrap().read_to_string(&mut out).unwrap();
        out
    }
    #[test]
    fn dynamic_table_preserves_empty_and_formula_like_cells() {
        for n in [2, 3, 5, 6, MAX_FIELDS] {
            let mut cells = vec!["".to_owned(); n];
            cells[1] = "=A2 & <test>".to_owned();
            let mut data = WebRows::Records {
                headers: vec!["标题".into(); n],
                rows: vec![WebRecord { page: 3, cells }],
                is_table: true,
            };
            let x = encode(&data, "2026-12-27", "example.org", None).unwrap();
            let xml = part(&x, SHEET);
            assert!(xml.contains("=A2 &amp; &lt;test&gt;") && !xml.contains("<f>"));
            assert!(xml.contains(&format!("A3:{}", address(n + 1, 4))));
            if let WebRows::Records { rows, .. } = &mut data {
                rows[0].cells.pop();
            }
            assert!(encode(&data, "2026-12-27", "example.org", None).is_err());
        }
    }
    #[test]
    fn foreign_prices_and_unseen_shops_do_not_create_a_fictitious_store() {
        let data = WebRows::Products {
            symbol: '£',
            rows: vec![Product {
                page: 1,
                category: "未标明".into(),
                name: "Example".into(),
                price_fen: 2205,
                price_label: "".into(),
                sales: "未显示".into(),
                shop: "未显示".into(),
                note: String::new(),
            }],
        };
        let b = encode(&data, "2026-12-27", "site.example", None).unwrap();
        assert!(part(&b, "xl/workbook.xml").contains("逐页核对"));
        assert!(part(&b, "xl/styles.xml").contains("£"));
        assert!(!part(&b, SHEET).contains("京东"));
        assert!(part(&b, SHEET).contains("<v>22.05</v>"));
    }
}
