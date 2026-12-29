//! Work on byte ranges of the existing WordprocessingML instead of
//! rebuilding the document tree. Unchanged runs, styles, part relations and
//! tables never pass through a serializer.
use super::*;
use roxmltree::{Node, ParsingOptions};
use std::collections::HashMap;
use std::ops::Range;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// Resolved effective character styling on a paragraph or character range, accounting for
/// `word/styles.xml` (`docDefaults`, `<w:pStyle>`, `<w:rStyle>`, `basedOn` inheritance) and
/// direct `<w:rPr>` overrides (`<w:b>`, `<w:i>`, `<w:u>`).
/// `Some(true)` = uniformly enabled across all non-whitespace text runs in the range;
/// `Some(false)` = uniformly disabled; `None` = mixed across runs or whitespace-only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveStyle {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PartialStyle {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
}

impl PartialStyle {
    /// Applies `child` overrides on top of `base` (`child` fields win when `Some`).
    fn overlay(self, child: Self) -> Self {
        Self {
            bold: child.bold.or(self.bold),
            italic: child.italic.or(self.italic),
            underline: child.underline.or(self.underline),
        }
    }

    fn resolve(self) -> (bool, bool, bool) {
        (
            self.bold.unwrap_or(false),
            self.italic.unwrap_or(false),
            self.underline.unwrap_or(false),
        )
    }
}

#[derive(Clone, Default)]
struct StyleSheet {
    doc_defaults: PartialStyle,
    styles: HashMap<String, (Option<String>, PartialStyle)>,
}

impl StyleSheet {
    fn parse_optional(styles_xml: Option<&str>) -> Self {
        let Some(raw) = styles_xml.filter(|s| !s.trim().is_empty()) else {
            return Self::default();
        };
        let Ok(doc) = roxmltree::Document::parse_with_options(
            raw,
            ParsingOptions {
                nodes_limit: 200_000,
                ..Default::default()
            },
        ) else {
            return Self::default();
        };
        let root = doc.root_element();
        if !word(root, "styles") {
            return Self::default();
        }
        let mut sheet = Self::default();
        for child in root.children().filter(Node::is_element) {
            if word(child, "docDefaults") {
                for rpr_def in child.children().filter(|n| word(*n, "rPrDefault")) {
                    for rpr in rpr_def.children().filter(|n| word(*n, "rPr")) {
                        sheet.doc_defaults = sheet.doc_defaults.overlay(parse_rpr_node(rpr));
                    }
                }
            } else if word(child, "style") {
                let Some(id) = child.attribute((W, "styleId")).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let based_on = child
                    .children()
                    .find(|n| word(*n, "basedOn"))
                    .and_then(|n| n.attribute((W, "val")))
                    .map(str::to_owned);
                let rpr = child
                    .children()
                    .find(|n| word(*n, "rPr"))
                    .map(parse_rpr_node)
                    .unwrap_or_default();
                sheet.styles.insert(id.to_owned(), (based_on, rpr));
            }
        }
        sheet
    }

    fn resolve_style_chain(&self, style_id: Option<&str>) -> PartialStyle {
        let Some(mut cur) = style_id else {
            return PartialStyle::default();
        };
        let mut chain = Vec::with_capacity(8);
        for _ in 0..12 {
            if chain.iter().any(|&(seen, _)| seen == cur) {
                break;
            }
            let Some((parent, rpr)) = self.styles.get(cur) else {
                break;
            };
            chain.push((cur, *rpr));
            match parent.as_deref() {
                Some(next) => cur = next,
                None => break,
            }
        }
        let mut acc = PartialStyle::default();
        for (_, rpr) in chain.into_iter().rev() {
            acc = acc.overlay(rpr);
        }
        acc
    }

    fn effective_run_style(
        &self,
        p_style: Option<&str>,
        p_rpr: PartialStyle,
        r_style: Option<&str>,
        r_rpr: PartialStyle,
    ) -> (bool, bool, bool) {
        self.doc_defaults
            .overlay(self.resolve_style_chain(p_style))
            .overlay(p_rpr)
            .overlay(self.resolve_style_chain(r_style))
            .overlay(r_rpr)
            .resolve()
    }
}

fn parse_toggle_attr(n: Node<'_, '_>) -> bool {
    !matches!(
        n.attribute((W, "val"))
            .or_else(|| n.attribute("val"))
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("0" | "false" | "off" | "none")
    )
}

fn parse_underline_attr(n: Node<'_, '_>) -> bool {
    !matches!(
        n.attribute((W, "val"))
            .or_else(|| n.attribute("val"))
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("none" | "0" | "false" | "off")
    )
}

fn parse_rpr_node(rpr: Node<'_, '_>) -> PartialStyle {
    let mut st = PartialStyle::default();
    for c in rpr.children().filter(Node::is_element) {
        if word(c, "b") {
            st.bold = Some(parse_toggle_attr(c));
        } else if word(c, "i") {
            st.italic = Some(parse_toggle_attr(c));
        } else if word(c, "u") {
            st.underline = Some(parse_underline_attr(c));
        }
    }
    st
}

pub enum ApplyOutcome {
    Modified { xml: String, changes: usize },
    AlreadySatisfied,
}

pub struct Body {
    xml: String,
    styles: StyleSheet,
    pub paragraphs: Vec<Paragraph>,
    simple_body: bool,
}

pub struct Paragraph {
    pub id: usize,
    pub text: String,
    pub editable: bool,
    pub in_table: bool,
    pub style: EffectiveStyle,
    range: Range<usize>,
    runs: Vec<Range<usize>>,
    run_details: Vec<RunDetail>,
    spans: Vec<Span>,
    can_copy_style: bool,
}

#[derive(Clone)]
struct RunDetail {
    range: Range<usize>,
    rpr_inner: Option<String>,
    chars: Range<usize>,
    eff_bold: bool,
    eff_italic: bool,
    eff_underline: bool,
}

struct Span {
    bytes: Range<usize>,
    chars: Range<usize>, // byte range in the decoded UTF-8 paragraph
}

fn word(n: Node<'_, '_>, name: &str) -> bool {
    n.has_tag_name((W, name))
}
fn xml_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn valid_line(s: &str) -> Result<()> {
    ensure!(
        s.len() <= 96 * 1024
            && !s
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}')),
        "内容过长或包含不支持的控制字符"
    );
    Ok(())
}
fn value(s: &str) -> String {
    format!(r#"<w:t xml:space="preserve">{}</w:t>"#, xml_text(s))
}
fn run(s: &str) -> String {
    format!("<w:r>{}</w:r>", value(s))
}
fn run_with_rpr(rpr_inner: Option<&str>, s: &str) -> String {
    match rpr_inner.filter(|inner| !inner.trim().is_empty()) {
        Some(inner) => format!("<w:r><w:rPr>{inner}</w:rPr>{}</w:r>", value(s)),
        None => run(s),
    }
}
fn block(s: &str) -> String {
    format!("<w:p>{s}</w:p>")
}

/// Strips existing `<w:b>`, `<w:bCs>`, `<w:i>`, `<w:iCs>`, or `<w:u>` elements from a raw `<w:rPr>`
/// inner XML fragment (preserving all other formatting children such as fonts, size, color, rStyle)
/// and injects deterministic target tags.
fn patch_rpr_inner(
    existing_inner: Option<&str>,
    raw_xml: &str,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
) -> Result<String> {
    let mut kept = String::new();
    if let Some(inner) = existing_inner.filter(|s| !s.trim().is_empty()) {
        let wrapped = format!(r#"<w:rPr xmlns:w="{W}">{inner}</w:rPr>"#);
        if let Ok(doc) = roxmltree::Document::parse(&wrapped) {
            for child in doc.root_element().children().filter(Node::is_element) {
                let tag = child.tag_name().name();
                let drop_b = bold.is_some() && matches!(tag, "b" | "bCs");
                let drop_i = italic.is_some() && matches!(tag, "i" | "iCs");
                let drop_u = underline.is_some() && tag == "u";
                if !drop_b && !drop_i && !drop_u {
                    kept.push_str(&wrapped[child.range()]);
                }
            }
        } else {
            let _ = raw_xml;
            kept.push_str(inner);
        }
    }
    match bold {
        Some(true) => kept.push_str("<w:b/><w:bCs/>"),
        Some(false) => kept.push_str(r#"<w:b w:val="0"/><w:bCs w:val="0"/>"#),
        None => {}
    }
    match italic {
        Some(true) => kept.push_str("<w:i/><w:iCs/>"),
        Some(false) => kept.push_str(r#"<w:i w:val="0"/><w:iCs w:val="0"/>"#),
        None => {}
    }
    match underline {
        Some(true) => kept.push_str(r#"<w:u w:val="single"/>"#),
        Some(false) => kept.push_str(r#"<w:u w:val="none"/>"#),
        None => {}
    }
    Ok(kept)
}

impl Paragraph {
    /// Computes effective `(bold, italic, underline)` over a UTF-8 byte subrange `sub` of `self.text`.
    pub fn effective_style_in_range(&self, sub: Range<usize>) -> EffectiveStyle {
        let mut saw = false;
        let (mut all_b, mut none_b) = (true, true);
        let (mut all_i, mut none_i) = (true, true);
        let (mut all_u, mut none_u) = (true, true);
        for rd in &self.run_details {
            let start = rd.chars.start.max(sub.start);
            let end = rd.chars.end.min(sub.end);
            if start >= end {
                continue;
            }
            let slice = &self.text[start..end];
            if slice.chars().all(char::is_whitespace) {
                continue;
            }
            saw = true;
            if rd.eff_bold {
                none_b = false;
            } else {
                all_b = false;
            }
            if rd.eff_italic {
                none_i = false;
            } else {
                all_i = false;
            }
            if rd.eff_underline {
                none_u = false;
            } else {
                all_u = false;
            }
        }
        if !saw {
            return EffectiveStyle::default();
        }
        let fold = |all: bool, none: bool| {
            if all {
                Some(true)
            } else if none {
                Some(false)
            } else {
                None
            }
        };
        EffectiveStyle {
            bold: fold(all_b, none_b),
            italic: fold(all_i, none_i),
            underline: fold(all_u, none_u),
        }
    }
}

impl Body {
    #[cfg(test)]
    pub fn parse(xml: String) -> Result<Self> {
        Self::parse_with_styles(xml, None)
    }

    pub fn parse_with_styles(xml: String, styles_xml: Option<&str>) -> Result<Self> {
        let sheet = StyleSheet::parse_optional(styles_xml);
        Self::parse_with_sheet(xml, sheet)
    }

    fn parse_with_sheet(xml: String, styles: StyleSheet) -> Result<Self> {
        ensure!(xml.len() as u64 <= MAX_XML, "正文太大");
        let doc = roxmltree::Document::parse_with_options(
            &xml,
            ParsingOptions {
                nodes_limit: 450_000,
                ..Default::default()
            },
        )
        .context("无法解析 Word 正文")?;
        let root = doc.root_element();
        ensure!(
            word(root, "document") && root.lookup_namespace_uri(Some("w")) == Some(W),
            "不支持此 Word XML 格式"
        );
        let body = root
            .children()
            .find(|n| word(*n, "body"))
            .context("Word 文件没有正文")?;
        let mut simple_body = body
            .children()
            .filter(Node::is_element)
            .all(|n| word(n, "p") || word(n, "sectPr"));
        let mut paragraphs = Vec::new();
        // Exclude nested text boxes, tracked deletions and field codes.
        // Refuse edits on their surrounding paragraph, too.
        let mut field_depth = 0usize;
        let mut last_end = 0;
        for p in body.descendants().filter(|n| word(*n, "p")) {
            if p.range().start < last_end {
                continue;
            }
            last_end = p.range().end;
            ensure!(paragraphs.len() < 60_000, "文档段落过多");
            let mut editable = field_depth == 0
                && p.parent().is_some_and(|n| word(n, "body") || word(n, "tc"))
                && p.ancestors().all(|n| {
                    !n.is_element()
                        || ["p", "tc", "tr", "tbl", "body", "document"]
                            .iter()
                            .any(|tag| word(n, tag))
                })
                && p.lookup_namespace_uri(Some("w")) == Some(W);

            let p_pr_node = p.children().find(|n| word(*n, "pPr"));
            let p_style = p_pr_node
                .and_then(|ppr| ppr.children().find(|n| word(*n, "pStyle")))
                .and_then(|ps| ps.attribute((W, "val")).or_else(|| ps.attribute("val")));
            // Note: `<w:pPr><w:rPr>` specifies paragraph mark formatting in WordprocessingML, not
            // an inherited override on sibling `<w:r>` runs; run inheritance flows via `pStyle`/`rStyle`.
            let p_rpr = PartialStyle::default();

            let mut text = String::new();
            let mut spans = Vec::new();
            let mut runs = Vec::new();
            let mut run_details = Vec::new();
            let mut can_copy_style = true;
            for n in p.descendants().skip(1).filter(Node::is_element) {
                if word(n, "fldChar") {
                    match n.attribute((W, "fldCharType")) {
                        Some("begin") => field_depth += 1,
                        Some("end") => field_depth = field_depth.saturating_sub(1),
                        _ => {}
                    }
                }
                if n.parent() == Some(p) {
                    if word(n, "r") {
                        runs.push(n.range());
                        let rpr_node = n.children().find(|c| word(*c, "rPr"));
                        let r_style = rpr_node
                            .and_then(|rpr| rpr.children().find(|c| word(*c, "rStyle")))
                            .and_then(|rs| {
                                rs.attribute((W, "val")).or_else(|| rs.attribute("val"))
                            });
                        let r_rpr = rpr_node.map(parse_rpr_node).unwrap_or_default();
                        let rpr_inner = rpr_node.and_then(|rpr| {
                            let mut inner = String::new();
                            for c in rpr.children() {
                                inner.push_str(&xml[c.range()]);
                            }
                            (!inner.is_empty()).then_some(inner)
                        });
                        let (eff_bold, eff_italic, eff_underline) =
                            styles.effective_run_style(p_style, p_rpr, r_style, r_rpr);
                        let run_char_start = text.len();
                        let mut run_char_len = 0usize;
                        for t_node in n.children().filter(|c| word(*c, "t")) {
                            run_char_len += t_node.text().unwrap_or("").len();
                        }
                        run_details.push(RunDetail {
                            range: n.range(),
                            rpr_inner,
                            chars: run_char_start..run_char_start + run_char_len,
                            eff_bold,
                            eff_italic,
                            eff_underline,
                        });
                    } else if !word(n, "pPr") {
                        editable = false;
                    }
                }
                if n.parent().is_some_and(|q| word(q, "r")) && !word(n, "t") && !word(n, "rPr") {
                    editable = false;
                }
                if n.tag_name().namespace() != Some(W)
                    || n.lookup_namespace_uri(Some("w")) != Some(W)
                    || matches!(
                        n.tag_name().name(),
                        "sectPr"
                            | "pPrChange"
                            | "rPrChange"
                            | "del"
                            | "ins"
                            | "vanish"
                            | "webHidden"
                            | "fldChar"
                            | "instrText"
                            | "drawing"
                            | "object"
                            | "pict"
                            | "txbxContent"
                    )
                {
                    editable = false;
                }
                if word(n, "rStyle")
                    || n.attributes().any(|a| {
                        a.namespace().is_some_and(|ns| {
                            ns != W && ns != "http://www.w3.org/XML/1998/namespace"
                        })
                    })
                {
                    can_copy_style = false;
                }
                if word(n, "t") {
                    if n.ancestors()
                        .any(|a| word(a, "del") || word(a, "moveFrom") || word(a, "txbxContent"))
                    {
                        continue;
                    }
                    let start = text.len();
                    text.push_str(n.text().unwrap_or(""));
                    spans.push(Span {
                        bytes: n.range(),
                        chars: start..text.len(),
                    });
                    if n.children().count() > 1 || n.parent().and_then(|r| r.parent()) != Some(p) {
                        editable = false;
                    }
                } else if word(n, "tab") {
                    text.push('\t');
                } else if word(n, "br") || word(n, "cr") {
                    text.push('\n');
                }
            }
            simple_body &= editable;
            editable &= !runs.is_empty() && !spans.is_empty();
            let full_len = text.len();
            let mut para = Paragraph {
                id: paragraphs.len() + 1,
                text,
                editable,
                style: EffectiveStyle::default(),
                range: p.range(),
                runs,
                run_details,
                spans,
                can_copy_style,
                in_table: p.parent().is_some_and(|n| word(n, "tc")),
            };
            para.style = para.effective_style_in_range(0..full_len);
            paragraphs.push(para);
        }
        ensure!(!paragraphs.is_empty(), "正文没有可读取的段落");
        drop(doc);
        Ok(Self {
            xml,
            styles,
            paragraphs,
            simple_body,
        })
    }

    fn inline(&self, n: usize, content: &str) -> Result<String> {
        let p = &self.paragraphs[n];
        ensure!(
            p.editable || (self.simple_body && p.text.is_empty()),
            "目标段落含域、修订、链接或不支持的结构，未修改"
        );
        if p.runs.is_empty() {
            let raw = &self.xml[p.range.clone()];
            if let Some(open) = raw.strip_suffix("/>") {
                let tag = open
                    .strip_prefix('<')
                    .and_then(|s| s.split_whitespace().next())
                    .context("缺少段落标签")?;
                return Ok(format!("{open}>{content}</{tag}>"));
            }
            let end = raw.rfind("</").context("缺少段落结束标签")?;
            return Ok(format!("{}{}{}", &raw[..end], content, &raw[end..]));
        }
        let a = p.runs.first().context("缺少段落内容")?.start;
        let b = p.runs.last().context("缺少段落内容")?.end;
        Ok(format!(
            "{}{}{}",
            &self.xml[p.range.start..a],
            content,
            &self.xml[b..p.range.end]
        ))
    }

    /// Replace across formatting boundaries. Only the first run receives
    /// the insertion. Unaffected prefixes/suffixes retain their own format.
    fn replace(
        &self,
        n: usize,
        find: &str,
        text: &str,
        all: bool,
    ) -> Result<(String, String, usize)> {
        let p = &self.paragraphs[n];
        ensure!(p.editable, "匹配段落含域、修订、链接或不支持的结构，未修改");
        valid_line(text)?;
        ensure!(
            !find.is_empty() && find != text,
            "查找内容为空或与新文本相同"
        );
        let matches: Vec<_> = p
            .text
            .match_indices(find)
            .take(65_537)
            .map(|(i, _)| i..i + find.len())
            .collect();
        ensure!(
            !matches.is_empty() && (all || matches.len() == 1),
            "指定段落的原文不存在或不唯一"
        );
        ensure!(
            matches.len() <= 65_536
                && p.text
                    .len()
                    .saturating_add(matches.len().saturating_mul(text.len()))
                    <= MAX_XML as usize,
            "替换结果超出长度限制"
        );
        let mut at = p.range.start;
        let mut rendered = String::new();
        let mut index = 0;
        for span in &p.spans {
            let s = &span.chars;
            while index < matches.len() && matches[index].end <= s.start {
                index += 1;
            }
            if index == matches.len() || matches[index].start >= s.end || s.is_empty() {
                continue;
            }
            let mut cursor = s.start;
            let mut new = String::new();
            for m in &matches[index..] {
                if m.start >= s.end {
                    break;
                }
                if m.start >= cursor {
                    new.push_str(&p.text[cursor..m.start]);
                    new.push_str(text);
                }
                cursor = m.end.min(s.end);
            }
            new.push_str(&p.text[cursor..s.end]);
            rendered.push_str(&self.xml[at..span.bytes.start]);
            rendered.push_str(&value(&new));
            at = span.bytes.end;
        }
        rendered.push_str(&self.xml[at..p.range.end]);
        Ok((rendered, p.text.replace(find, text), matches.len()))
    }

    /// Formats a whole paragraph (`find == None`) or unique substring (`find == Some(...)`) to
    /// deterministic target style values (`bold` / `italic` / `underline`), returning `Ok(None)`
    /// if the target range ALREADY satisfies every specified effective style attribute.
    fn format_paragraph(
        &self,
        n: usize,
        find: Option<&str>,
        bold: Option<bool>,
        italic: Option<bool>,
        underline: Option<bool>,
    ) -> Result<Option<(String, Range<usize>)>> {
        ensure!(
            bold.is_some() || italic.is_some() || underline.is_some(),
            "format 操作至少需要指定 bold、italic 或 underline 之一"
        );
        let p = &self.paragraphs[n];
        ensure!(
            p.editable && !p.text.trim().is_empty(),
            "目标段落为空或含域、修订、表格嵌套等不支持保真往返的结构，已暂停以免破坏原格式"
        );
        let target_chars = match find.filter(|s| !s.is_empty()) {
            Some(sub) => {
                let hits: Vec<_> = p.text.match_indices(sub).take(2).collect();
                ensure!(hits.len() == 1, "指定段落内未找到唯一匹配的格式目标片段");
                let start = hits[0].0;
                start..start + sub.len()
            }
            None => 0..p.text.len(),
        };

        let cur = p.effective_style_in_range(target_chars.clone());
        let already = bold.is_none_or(|want| cur.bold == Some(want))
            && italic.is_none_or(|want| cur.italic == Some(want))
            && underline.is_none_or(|want| cur.underline == Some(want));
        if already {
            return Ok(None);
        }

        let mut at = p.range.start;
        let mut rendered = String::with_capacity(p.range.len() + 128);
        for rd in &p.run_details {
            rendered.push_str(&self.xml[at..rd.range.start]);
            if rd.chars.end <= target_chars.start || rd.chars.start >= target_chars.end {
                // Untouched run outside target range: copy verbatim bytes.
                rendered.push_str(&self.xml[rd.range.clone()]);
            } else {
                let patched_rpr =
                    patch_rpr_inner(rd.rpr_inner.as_deref(), &self.xml, bold, italic, underline)?;
                let mid_start = rd.chars.start.max(target_chars.start);
                let mid_end = rd.chars.end.min(target_chars.end);
                if rd.chars.start < mid_start {
                    rendered.push_str(&run_with_rpr(
                        rd.rpr_inner.as_deref(),
                        &p.text[rd.chars.start..mid_start],
                    ));
                }
                rendered.push_str(&run_with_rpr(
                    Some(&patched_rpr),
                    &p.text[mid_start..mid_end],
                ));
                if mid_end < rd.chars.end {
                    rendered.push_str(&run_with_rpr(
                        rd.rpr_inner.as_deref(),
                        &p.text[mid_end..rd.chars.end],
                    ));
                }
            }
            at = rd.range.end;
        }
        rendered.push_str(&self.xml[at..p.range.end]);
        Ok(Some((rendered, target_chars)))
    }

    /// IDs in one plan always refer to the initial view even when a
    /// previous operation inserted or relocated other paragraphs.
    pub fn apply_checked(&self, docs: &[Document], edits: &[Edit]) -> Result<ApplyOutcome> {
        let mut ids: Vec<_> = self.paragraphs.iter().map(|p| p.id).collect();
        let mut next: Option<Body> = None;
        let mut changes = 0usize;
        let mut style_changes = 0usize;
        let mut already_satisfied_styles = 0usize;

        for edit in edits {
            let here = next.as_ref().unwrap_or(self);
            let mut expected: Vec<String> =
                here.paragraphs.iter().map(|p| p.text.clone()).collect();
            let mut chunks: Vec<(Range<usize>, String)> = Vec::new();
            struct PendingFormatCheck {
                para_idx: usize,
                range: Range<usize>,
                bold: Option<bool>,
                italic: Option<bool>,
                underline: Option<bool>,
            }
            let mut verify_format: Option<PendingFormatCheck> = None;
            let locate = |which: usize| {
                ids.iter()
                    .position(|id| *id == which && which != 0)
                    .context("段落编号不在原文内")
            };
            match edit {
                Edit::Replace {
                    paragraph,
                    find,
                    text,
                } => {
                    let i = locate(*paragraph)?;
                    let (raw, result, n) = here.replace(i, find, text, false)?;
                    chunks.push((here.paragraphs[i].range.clone(), raw));
                    expected[i] = result;
                    changes += n;
                }
                Edit::ReplaceAll { find, text } => {
                    ensure!(!find.trim().is_empty(), "批量替换需要明确原文");
                    let mut size = 0;
                    let old_count = changes;
                    for (i, p) in here
                        .paragraphs
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.text.contains(find))
                    {
                        let (raw, result, n) = here.replace(i, find, text, true)?;
                        size += raw.len();
                        ensure!(size <= MAX_XML as usize, "替换结果过长");
                        chunks.push((p.range.clone(), raw));
                        expected[i] = result;
                        changes += n;
                    }
                    ensure!(changes > old_count, "全文没有找到指定原文");
                }
                Edit::Rewrite { paragraph, text } => {
                    let i = locate(*paragraph)?;
                    let before = &here.paragraphs[i].text;
                    ensure!(!text.trim().is_empty(), "改写结果不能为空");
                    let (raw, result, n) = here.replace(i, before, text, false)?;
                    chunks.push((here.paragraphs[i].range.clone(), raw));
                    expected[i] = result;
                    changes += n;
                }
                Edit::Format {
                    paragraph,
                    find,
                    bold,
                    italic,
                    underline,
                } => {
                    let i = locate(*paragraph)?;
                    match here.format_paragraph(i, find.as_deref(), *bold, *italic, *underline)? {
                        Some((raw, target_chars)) => {
                            chunks.push((here.paragraphs[i].range.clone(), raw));
                            verify_format = Some(PendingFormatCheck {
                                para_idx: i,
                                range: target_chars,
                                bold: *bold,
                                italic: *italic,
                                underline: *underline,
                            });
                            changes += 1;
                            style_changes += 1;
                        }
                        None => {
                            already_satisfied_styles += 1;
                            continue;
                        }
                    }
                }
                Edit::Copy {
                    paragraph,
                    position,
                    ..
                }
                | Edit::Move {
                    paragraph,
                    position,
                    ..
                }
                | Edit::Insert {
                    paragraph,
                    position,
                    ..
                } => {
                    let dest = locate(*paragraph)?;
                    let p = &here.paragraphs[dest];
                    ensure!(
                        p.editable && (!p.in_table || position == &Placement::Replace),
                        "不能在表格、域或受保护段落间插入"
                    );
                    let mut moving = None;
                    let mut inline = true;
                    let (content, txt) = match edit {
                        Edit::Copy { from, source, .. } => {
                            let doc = docs
                                .iter()
                                .find(|d| d.id == *from)
                                .context("找不到来源文档")?;
                            let copy = doc
                                .paragraphs()
                                .get(source.wrapping_sub(1))
                                .context("找不到原段落")?;
                            ensure!(
                                copy.editable && !copy.text.trim().is_empty(),
                                "复制段落包含不支持的结构"
                            );
                            let styled = if copy.can_copy_style {
                                copy.runs.iter().map(|r| &doc.body.xml[r.clone()]).collect()
                            } else {
                                run(&copy.text)
                            };
                            (styled, copy.text.clone())
                        }
                        Edit::Move { source, .. } => {
                            let i = locate(*source)?;
                            let src = &here.paragraphs[i];
                            ensure!(
                                i != dest
                                    && position != &Placement::Replace
                                    && src.editable
                                    && !src.in_table,
                                "只能将普通段落移到另一段之前或之后"
                            );
                            moving = Some(i);
                            inline = false;
                            (here.xml[src.range.clone()].to_owned(), src.text.clone())
                        }
                        Edit::Insert { text, .. } => {
                            valid_line(text)?;
                            ensure!(!text.trim().is_empty(), "不能插入空内容");
                            (run(text), text.clone())
                        }
                        _ => unreachable!(),
                    };
                    if *position == Placement::Replace {
                        ensure!(expected[dest] != txt, "目标已包含相同内容");
                        chunks.push((p.range.clone(), here.inline(dest, &content)?));
                        expected[dest] = txt;
                    } else {
                        let after = *position == Placement::After;
                        let k = if after { p.range.end } else { p.range.start };
                        let mut index = dest + usize::from(after);
                        let id = if let Some(i) = moving {
                            if i < index {
                                index -= 1
                            }
                            chunks.push((here.paragraphs[i].range.clone(), String::new()));
                            expected.remove(i);
                            ids.remove(i)
                        } else {
                            0
                        };
                        ids.insert(index, id);
                        expected.insert(index, txt);
                        let insert = if inline { block(&content) } else { content };
                        chunks.push((k..k, insert));
                    }
                    changes += 1;
                }
                Edit::ReplaceBody { text } => {
                    ensure!(
                        edits.len() == 1 && here.simple_body && !text.trim().is_empty(),
                        "整篇改写仅支持不含表格、节、图片与特殊结构的普通正文"
                    );
                    expected = text
                        .replace("\r\n", "\n")
                        .split('\n')
                        .map(str::to_owned)
                        .collect();
                    ensure!(expected.len() <= 4096, "改写段落过多");
                    let mut raw = String::new();
                    for (i, line) in expected.iter().enumerate() {
                        valid_line(line)?;
                        if i < here.paragraphs.len() {
                            raw.push_str(&here.inline(i, &run(line))?);
                        } else {
                            raw.push_str(&block(&run(line)));
                        }
                        ensure!(raw.len() <= MAX_XML as usize, "正文长度超限");
                    }
                    let first_para = here.paragraphs.first().context("正文为空")?;
                    let last_para = here.paragraphs.last().context("正文为空")?;
                    chunks.push((first_para.range.start..last_para.range.end, raw));
                    changes += 1;
                }
            }
            chunks.sort_by_key(|(r, _)| (r.start, r.end));
            let mut result = String::with_capacity(here.xml.len());
            let mut cursor = 0;
            for (range, s) in chunks {
                ensure!(cursor <= range.start, "修改位置相互冲突");
                result.push_str(&here.xml[cursor..range.start]);
                result.push_str(&s);
                cursor = range.end;
                ensure!(result.len() <= MAX_XML as usize, "生成结果过大");
            }
            result.push_str(&here.xml[cursor..]);
            let check = Self::parse_with_sheet(result, here.styles.clone())?;
            ensure!(
                check.paragraphs.iter().map(|p| &p.text).eq(&expected),
                "核对正文发现差异，未保存"
            );
            if let Some(PendingFormatCheck {
                para_idx,
                range,
                bold: want_b,
                italic: want_i,
                underline: want_u,
            }) = verify_format
            {
                let eff = check.paragraphs[para_idx].effective_style_in_range(range);
                ensure!(
                    want_b.is_none_or(|b| eff.bold == Some(b))
                        && want_i.is_none_or(|it| eff.italic == Some(it))
                        && want_u.is_none_or(|u| eff.underline == Some(u)),
                    "回读核验有效样式未生效，未保存"
                );
            }
            next = Some(check);
        }

        if next.is_none() && already_satisfied_styles > 0 && changes == 0 {
            return Ok(ApplyOutcome::AlreadySatisfied);
        }

        let done = next.context("没有修改")?;
        let text_changed = done
            .paragraphs
            .iter()
            .map(|p| &p.text)
            .ne(self.paragraphs.iter().map(|p| &p.text));
        ensure!(
            text_changed || style_changes > 0,
            "修改前后正文与有效样式均无变化"
        );
        Ok(ApplyOutcome::Modified {
            xml: done.xml,
            changes,
        })
    }
}
