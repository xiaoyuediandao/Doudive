//! Work on byte ranges of the existing WordprocessingML instead of
//! rebuilding the document tree. Unchanged runs, styles, part relations and
//! tables never pass through a serializer.
use super::*;
use roxmltree::{Node, ParsingOptions};
use std::ops::Range;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

pub struct Body {
    xml: String,
    pub paragraphs: Vec<Paragraph>,
    simple_body: bool,
}
pub struct Paragraph {
    pub id: usize,
    pub text: String,
    pub editable: bool,
    pub in_table: bool,
    range: Range<usize>,
    runs: Vec<Range<usize>>,
    spans: Vec<Span>,
    can_copy_style: bool,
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
fn block(s: &str) -> String {
    format!("<w:p>{s}</w:p>")
}

impl Body {
    pub fn parse(xml: String) -> Result<Self> {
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
            let mut text = String::new();
            let mut spans = Vec::new();
            let mut runs = Vec::new();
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
            // A spacer <w:p/> is safe for a literal whole-body replacement,
            // but has no visible text to target for an individual rewrite.
            // Reject fields, revisions and other unsupported structures
            // regardless of whether they contain any visible characters.
            simple_body &= editable;
            editable &= !runs.is_empty() && !spans.is_empty();
            paragraphs.push(Paragraph {
                id: paragraphs.len() + 1,
                text,
                editable,
                range: p.range(),
                runs,
                spans,
                can_copy_style,
                in_table: p.parent().is_some_and(|n| word(n, "tc")),
            });
        }
        ensure!(!paragraphs.is_empty(), "正文没有可读取的段落");
        drop(doc);
        Ok(Self {
            xml,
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
            // Preserve the original QName, paragraph properties and IDs.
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
        let b = p.runs.last().unwrap().end;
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

    /// IDs in one plan always refer to the initial view even when a
    /// previous operation inserted or relocated other paragraphs.
    pub fn apply(&self, docs: &[Document], edits: &[Edit]) -> Result<(String, usize)> {
        let mut ids: Vec<_> = self.paragraphs.iter().map(|p| p.id).collect();
        let mut next = None;
        let mut changes = 0usize;
        for edit in edits {
            let here = next.as_ref().unwrap_or(self);
            let mut expected: Vec<String> =
                here.paragraphs.iter().map(|p| p.text.clone()).collect();
            let mut chunks: Vec<(Range<usize>, String)> = Vec::new();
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
                    // Keep blank lines and the user's trailing paragraph.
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
                    chunks.push((
                        here.paragraphs[0].range.start..here.paragraphs.last().unwrap().range.end,
                        raw,
                    ));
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
            let check = Self::parse(result)?;
            ensure!(
                check.paragraphs.iter().map(|p| &p.text).eq(&expected),
                "核对正文发现差异，未保存"
            );
            next = Some(check);
        }
        let done = next.context("没有修改")?;
        ensure!(
            done.paragraphs
                .iter()
                .map(|p| &p.text)
                .ne(self.paragraphs.iter().map(|p| &p.text)),
            "修改前后正文相同"
        );
        Ok((done.xml, changes))
    }
}
