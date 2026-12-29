//! A bounded, data-only SpreadsheetML export. There is no path, workbook,
//! formula, relationship or macro supplied by the caller or by the page.
use super::*;
mod web;
use std::fmt::Write as _;
pub use web::{publish_web, WebRecord, WebRows, MAX_FIELDS, MAX_RECORDS};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Product {
    pub page: u16,
    pub category: String,
    pub name: String,
    pub price_fen: u64,
    pub price_label: String,
    pub sales: String,
    pub shop: String,
    pub note: String,
}

pub const MAX_ROWS: usize = 240;
const STORES: &str = "xl/worksheets/sheet2.xml";
const SHEET: &str = "xl/worksheets/sheet1.xml";

const PARTS: [(&str, &str); 5] = [
    (
        "[Content_Types].xml",
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
<Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>"#,
    ),
    (
        "_rels/.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
    ),
    (
        "xl/workbook.xml",
        r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="京东商品" sheetId="1" r:id="rId1"/><sheet name="店铺汇总" sheetId="2" r:id="rId3"/></sheets></workbook>"#,
    ),
    (
        "xl/_rels/workbook.xml.rels",
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
    ),
    ("xl/styles.xml", include_str!("products/styles.xml")),
];
// Inline strings prevent formula interpretation, including leading '=', '+',
// '-' and '@'. Escape literal Excel _xHHHH_ sequences as well as XML.
fn literal(text: &str) -> Result<String> {
    ensure!(text.len() <= 4096 && !text.chars().any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')), "表格字段过长或含控制字符");
    let mut escaped = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '_' if text.as_bytes().get(i..i + 7).is_some_and(|s| {
                s[1].eq_ignore_ascii_case(&b'x')
                    && s[2..6].iter().all(u8::is_ascii_hexdigit)
                    && s[6] == b'_'
            }) =>
            {
                escaped.push_str("_x005F_")
            }
            _ => escaped.push(c),
        }
    }
    Ok(escaped)
}

/// Only numeric fields produced here become number cells. Strings from the
/// page remain inert even if they begin with '=' or look like references.
#[derive(Clone, Copy)]
enum Format {
    Text,
    Center,
    Note,
    Count,
    Price,
}
use Format::*;

struct Table {
    title: String,
    stamp: String,
    caption: String,
    headers: Vec<String>,
    widths: Vec<usize>,
    formats: Vec<Format>,
    rows: Vec<Vec<String>>,
}

fn price(fen: u64) -> String {
    format!("{}.{:02}", fen / 100, fen % 100)
}

fn cell(xml: &mut String, key: &str, style: usize, value: &str, numeric: bool) -> Result<()> {
    if numeric {
        ensure!(
            !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
            "无效的表格数字"
        );
        write!(xml, r#"<c r="{key}" s="{style}"><v>{value}</v></c>"#)?;
    } else {
        write!(
            xml,
            r#"<c r="{key}" s="{style}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
            literal(value)?
        )?;
    }
    Ok(())
}

fn address(col: usize, row: usize) -> String {
    format!("{}{row}", (b'A' + col as u8) as char)
}

fn labels<const N: usize>(names: [&str; N]) -> Vec<String> {
    names.into_iter().map(str::to_owned).collect()
}

impl Table {
    fn split(&self) -> usize {
        if self.headers.len() < 6 {
            2
        } else {
            4
        }
    }

    fn xml(&self) -> Result<String> {
        let n = self.headers.len();
        ensure!(
            (4..=26).contains(&n)
                && self.widths.len() == n
                && self.widths.iter().all(|w| (6..=96).contains(w))
                && self.formats.len() == n
                && self.rows.iter().all(|r| r.len() == n),
            "表格列数或列宽不匹配"
        );
        let split = self.split();
        let mut xml = String::from(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
<sheetPr><tabColor rgb="FF116C65"/><pageSetUpPr fitToPage="1"/></sheetPr>
<sheetViews><sheetView workbookViewId="0" showGridLines="0" zoomScale="90"><pane ySplit="3" topLeftCell="A4" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><cols>"#,
        );
        for (i, w) in self.widths.iter().enumerate() {
            write!(
                xml,
                r#"<col min="{0}" max="{0}" width="{w}" customWidth="1"/>"#,
                i + 1
            )?;
        }
        xml.push_str(r#"</cols><sheetData><row r="1" ht="38" customHeight="1">"#);
        cell(&mut xml, "A1", 1, &self.title, false)?;
        cell(&mut xml, &address(split, 1), 2, &self.stamp, false)?;
        xml.push_str(r#"</row><row r="2" ht="25" customHeight="1">"#);
        cell(&mut xml, "A2", 3, &self.caption, false)?;
        xml.push_str(r#"</row><row r="3" ht="26" customHeight="1">"#);
        for (j, header) in self.headers.iter().enumerate() {
            cell(&mut xml, &address(j, 3), 4, header, false)?;
        }
        xml.push_str("</row>");
        for (i, row) in self.rows.iter().enumerate() {
            let r = i + 4;
            let height = row
                .iter()
                .zip(&self.widths)
                .zip(&self.formats)
                .map(|((s, w), fmt)| {
                    if matches!(fmt, Price | Count) {
                        return 29;
                    }
                    let units: usize = s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
                    (units.div_ceil(w - 4) * 17 + 9).clamp(29, 403)
                })
                .max()
                .unwrap_or(29);
            write!(xml, r#"<row r="{r}" ht="{height}" customHeight="1">"#)?;
            for (j, text) in row.iter().enumerate() {
                let format = self.formats[j];
                let base = match format {
                    Price => 9,
                    _ if matches!(text.as_str(), "未显示" | "未读到" | "未标明")
                        || text.contains("待核")
                        || text.contains("省略") =>
                    {
                        11
                    }
                    Count | Center => 7,
                    Text => 5,
                    Note => 13,
                };
                cell(
                    &mut xml,
                    &address(j, r),
                    base + i % 2,
                    text,
                    matches!(format, Price | Count),
                )?;
            }
            xml.push_str("</row>");
        }
        write!(
            xml,
            r#"</sheetData><autoFilter ref="A3:{}"/><mergeCells count="3"><mergeCell ref="A1:{}"/><mergeCell ref="{}:{}"/><mergeCell ref="A2:{}"/></mergeCells><pageMargins left="0.3" right="0.3" top="0.45" bottom="0.45" header="0.2" footer="0.2"/><pageSetup paperSize="9" orientation="landscape" fitToWidth="1" fitToHeight="0"/></worksheet>"#,
            address(n - 1, self.rows.len() + 3),
            address(split - 1, 1),
            address(split, 1),
            address(n - 1, 1),
            address(n - 1, 2)
        )?;
        Ok(xml)
    }

    fn verify(&self, archive: &mut ZipArchive<Cursor<&Vec<u8>>>, path: &str) -> Result<()> {
        let mut saved = String::new();
        archive.by_name(path)?.read_to_string(&mut saved)?;
        let sheet = roxmltree::Document::parse(&saved)?;
        let mut cells = sheet.descendants().filter(|node| node.has_tag_name("c"));
        let mut check = |key: &str, text: &str, numeric: bool| -> Result<()> {
            let c = cells.next().context("工作表缺少单元格")?;
            let value = c
                .descendants()
                .find(|n| n.has_tag_name(if numeric { "v" } else { "t" }))
                .context("单元格类型不符")?;
            let actual = value.text().unwrap_or("");
            ensure!(
                c.attribute("r") == Some(key)
                    && (actual == text || (!numeric && actual.replace("_x005F_", "_") == text)),
                "工作表内容回读不符"
            );
            Ok(())
        };
        check("A1", &self.title, false)?;
        check(&address(self.split(), 1), &self.stamp, false)?;
        check("A2", &self.caption, false)?;
        for (j, t) in self.headers.iter().enumerate() {
            check(&address(j, 3), t, false)?
        }
        for (i, row) in self.rows.iter().enumerate() {
            for (j, t) in row.iter().enumerate() {
                check(
                    &address(j, i + 4),
                    t,
                    matches!(self.formats[j], Count | Price),
                )?;
            }
        }
        ensure!(cells.next().is_none(), "工作表出现多余单元格");
        Ok(())
    }
}

fn tables(rows: &[Product], date: &str, subject: Option<&str>) -> Result<(Table, Table)> {
    ensure!(
        (1..=MAX_ROWS).contains(&rows.len()),
        "未读取到商品或行数超限"
    );
    let p = rows[0].page;
    let last = rows[rows.len() - 1].page;
    let pages = if p == last {
        format!("第 {p} 页")
    } else {
        format!("第 {p}–{last} 页")
    };
    let stamp = format!("京东搜索     /     {pages}     /     {date}");
    let mut shops = std::collections::BTreeMap::<&str, Vec<&Product>>::new();
    let mut first = std::collections::BTreeMap::new();
    let mut items = Vec::with_capacity(rows.len());
    for (i, r) in rows.iter().enumerate() {
        ensure!(
            r.page > 0
                && !r.name.trim().is_empty()
                && !r.shop.trim().is_empty()
                && (1..=99_999_999_999).contains(&r.price_fen),
            "商品页码、名称、店铺或价格无效"
        );
        let mut note = r.note.clone();
        let named = !matches!(r.shop.as_str(), "未读到" | "未显示" | "未标明")
            && !r.shop.ends_with(['…', '⋯'])
            && !r.shop.ends_with("...");
        if named && !r.name.ends_with(['…', '⋯']) && !r.name.ends_with("...") {
            let pos = *first.entry((&r.shop, &r.name)).or_insert(i + 1);
            if pos != i + 1 {
                if !note.is_empty() {
                    note.push_str(" · ");
                }
                write!(note, "与序号 {pos} 同名同店")?;
            }
        }
        items.push(vec![
            r.page.to_string(),
            (i + 1).to_string(),
            r.category.clone(),
            r.name.clone(),
            price(r.price_fen),
            r.sales.clone(),
            r.shop.clone(),
            r.price_label.clone(),
            note,
        ]);
        if named {
            shops.entry(&r.shop).or_default().push(r);
        }
    }
    let count = rows.len();
    let missing = rows.iter().filter(|r| r.sales == "未显示").count();
    let subject = subject
        .filter(|s| !s.is_empty() && s.chars().count() <= 22)
        .map(|s| format!("   ·   {s}"))
        .unwrap_or_default();
    let details=Table{
        title:format!("商品明细{subject}"),
        stamp:stamp.clone(),
        caption:format!("{count} 件商品      /      {} 家店铺      /      {missing} 件未显示销量          主价按商品卡片记录，销量保留页面原文。",shops.len()),
        headers:labels(["页码","序号","品类","商品名称","主价（元）","销量","店铺名称","价格说明","备注"]),
        widths:vec![9,9,11,46,17,16,30,19,25],
        formats:vec![Count,Count,Center,Text,Price,Center,Text,Center,Note],
        rows:items,
    };
    let mut groups = shops.into_iter().collect::<Vec<_>>();
    groups.sort_by_key(|(_, items)| std::cmp::Reverse(items.len()));
    let mut stats = Vec::with_capacity(groups.len());
    let mut classified = 0;
    for (i, (name, items)) in groups.iter().enumerate() {
        classified += items.len();
        let shown = items
            .iter()
            .filter(|r| !matches!(r.sales.as_str(), "" | "未显示" | "未读到" | "未标明"))
            .count();
        let ads = items
            .iter()
            .filter(|r| r.note.split(" · ").any(|s| s == "广告"))
            .count();
        let low = items
            .iter()
            .map(|r| r.price_fen)
            .min()
            .context("店铺没有商品")?;
        let high = items
            .iter()
            .map(|r| r.price_fen)
            .max()
            .context("店铺没有商品")?;
        stats.push(vec![
            (i + 1).to_string(),
            name.to_string(),
            items.len().to_string(),
            shown.to_string(),
            (items.len() - shown).to_string(),
            price(low),
            price(high),
            ads.to_string(),
        ]);
    }
    let summary=Table{
        title:format!("店铺汇总{subject}"),
        stamp,
        caption:format!("{} 家店铺      /      {classified} 件商品          按商品数排序。价格含不同规格与促销条件，仅反映采集时的页面。",groups.len()),
        headers:labels(["序号","店铺名称","商品数","标明销量的商品","未标销量的商品","最低价（元）","最高价（元）","广告数"]),
        widths:vec![10,37,14,19,19,19,19,13],
        formats:vec![Count,Text,Count,Count,Count,Price,Price,Count],
        rows:stats,
    };
    Ok((details, summary))
}

fn encode(rows: &[Product], date: &str, subject: Option<&str>) -> Result<Vec<u8>> {
    let (mut detail, summary) = tables(rows, date, subject)?;
    detail.title.insert_str(0, "京东");
    package(&detail, &summary, "京东商品", "店铺汇总", '¥')
}

fn package(
    detail: &Table,
    summary: &Table,
    name: &str,
    summary_name: &str,
    symbol: char,
) -> Result<Vec<u8>> {
    ensure!(
        matches!(symbol, '¥' | '£' | '$' | '€' | '₹' | '₩'),
        "无法确认主价单位"
    );
    let items = detail.xml()?;
    let shops = summary.xml()?;
    let mut package = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, part) in PARTS
        .into_iter()
        .chain([(SHEET, items.as_str()), (STORES, shops.as_str())])
    {
        package.start_file(
            path,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )?;
        // These names are constants chosen by the local writer. Cell data
        // is never interpolated into a workbook relationship or style.
        match path {
            "xl/workbook.xml" => package.write_all(
                part.replace("京东商品", name)
                    .replace("店铺汇总", summary_name)
                    .as_bytes(),
            )?,
            "xl/styles.xml" => {
                package.write_all(part.replace('¥', &symbol.to_string()).as_bytes())?
            }
            _ => package.write_all(part.as_bytes())?,
        }
    }
    let bytes = package.finish()?.into_inner();
    let mut archive = ZipArchive::new(Cursor::new(&bytes))?;
    detail.verify(&mut archive, SHEET)?;
    summary.verify(&mut archive, STORES)?;
    Ok(bytes)
}

pub fn publish(
    rows: &[Product],
    date: &str,
    subject: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .context("无法定位下载目录")?;
    publish_at(&home, rows, date, subject, cancelled)
}

pub(super) fn publish_at(
    home: &Path,
    rows: &[Product],
    date: &str,
    subject: Option<&str>,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    ensure!(!cancelled(), "任务已停止");
    let data = encode(rows, date, subject)?;
    publish_download(home, &data, "京东商品", "xlsx", date, cancelled, |_| {
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(items: &[Product]) -> Result<Vec<u8>> {
        encode(items, "2026-12-27", None)
    }
    fn row() -> Product {
        Product {
            page: 1,
            category: "白酒".into(),
            name: "=1+2 & <陈年> _x0041_".into(),
            price_fen: 175560,
            price_label: "PLUS到手价".into(),
            sales: "已售80万+ 2万+人复购".into(),
            shop: "旗舰店…".into(),
            note: "店名省略".into(),
        }
    }

    #[test]
    fn repeated_display_positions_survive_and_truncated_shops_never_match() {
        let mut r = row();
        let (items, _) = tables(&[r.clone(), r.clone()], "2026-12-27", None).unwrap();
        assert!(!items.rows[1][8].contains("同名同店"));
        r.shop = "样本商家".into();
        r.note.clear();
        let mut next = r.clone();
        next.page = 2;
        next.price_fen += 20;
        let (items, shops) = tables(&[r, next], "2026-12-27", None).unwrap();
        assert_eq!(items.rows.len(), 2);
        assert_eq!(items.rows[1][8], "与序号 1 同名同店");
        assert_eq!(shops.rows[0][2], "2");
    }

    #[test]
    fn text_is_inert_and_prices_are_numbers() {
        let bytes = sample(&[row(), row()]).unwrap();
        let mut package = ZipArchive::new(Cursor::new(&bytes)).unwrap();
        assert_eq!(package.len(), 7);
        for (part, _) in PARTS {
            let mut xml = String::new();
            package
                .by_name(part)
                .unwrap()
                .read_to_string(&mut xml)
                .unwrap();
            roxmltree::Document::parse(&xml).unwrap();
        }
        let mut saved = String::new();
        package
            .by_name(SHEET)
            .unwrap()
            .read_to_string(&mut saved)
            .unwrap();
        assert!(saved.contains(r#"<autoFilter ref="A3:I5"/>"#));
        assert!(saved.contains(r#"state="frozen""#));
        assert!(saved.contains("=1+2 &amp; &lt;陈年&gt; _x005F_x0041_"));
        assert!(saved.contains(r#"<c r="E4" s="9"><v>1755.60</v>"#));
        assert!(!saved.contains("<f>"));
    }

    #[test]
    fn summary_counts_missing_sales_and_never_combines_truncated_shop_names() {
        let mut first = row();
        first.shop = "甲店".into();
        let mut ad = first.clone();
        ad.sales = "未显示".into();
        ad.note = "广告 · 20人看过".into();
        ad.price_fen = 150005;
        let labels = [first, ad, row()];
        let (detail, stores) = tables(&labels, "2026-12-27", Some("示例")).unwrap();
        assert_eq!(stores.rows.len(), 1);
        assert_eq!(
            stores.rows[0],
            ["1", "甲店", "2", "1", "1", "1500.05", "1755.60", "1"]
        );
        assert_eq!(detail.rows.len(), 3);
        assert!(detail.title.contains("示例"));
        assert!(detail.caption.contains("1 件未显示销量"));
        let xml = detail.xml().unwrap();
        assert!(xml.contains(r#"ySplit="3" topLeftCell="A4""#));
        assert!(xml.contains(r#"ref="A3:I6""#));
        assert!(xml.contains(r#"<c r="F5" s="12""#));
        assert!(sample(&labels).is_ok());
    }
    #[test]
    fn rejects_incomplete_or_unbounded_records() {
        assert!(sample(&[]).is_err());
        assert!(sample(&vec![row(); MAX_ROWS + 1]).is_err());
        assert!(sample(&[Product {
            name: "test\0".into(),
            ..row()
        }])
        .is_err());
        assert!(sample(&[Product {
            price_fen: 0,
            ..row()
        }])
        .is_err());
        assert!(sample(&[Product { page: 0, ..row() }]).is_err());
        assert!(sample(&vec![row(); MAX_ROWS]).is_ok());
    }
}
