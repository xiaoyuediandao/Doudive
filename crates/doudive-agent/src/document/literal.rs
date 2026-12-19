//! Exact, self-contained instructions supplied by the user. No paragraph
//! inference, regular expressions or generated replacements in this path.
//! Treat anything outside this small grammar as a planning task.
use super::Edit;

fn quoted(input: &str) -> Option<(&str, &str)> {
    let s = input.trim_start();
    let first = s.chars().next()?;
    let last = match first {
        '“' => '”',
        '‘' => '’',
        '「' => '」',
        '『' => '』',
        '"' => '"',
        '\'' => '\'',
        _ => return None,
    };
    let (value, tail) = s[first.len_utf8()..].split_once(last)?;
    // Never accept unbalanced embedded markup as the closing delimiter.
    if value.contains(first) || value.trim().is_empty() {
        return None;
    }
    Some((value, tail.trim_start()))
}
fn skip<'a>(s: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|p| s.trim_start().strip_prefix(*p))
        .map(str::trim_start)
}
fn finished(tail: &str) -> bool {
    matches!(tail.trim(), "" | "。" | "." | "！" | "!")
}
/// Only match an entire affirmative request on one foreground document.
/// In particular "全文把 A 换成 B" and "把全文换成 B" have different scopes.
pub(super) fn operation(input: &str) -> Option<Edit> {
    let input = input.trim();
    let start = skip(input, &["请帮我", "帮我", "麻烦", "请", ""])?;
    let start = skip(start, &["把", "将", "在", ""])?;
    let start = skip(
        start,
        &[
            "这份Word文档的",
            "当前Word文档的",
            "这份文档的",
            "这篇文档的",
            "当前文档的",
            "这份文档",
            "这篇文档",
            "当前文档",
            "",
        ],
    )?;
    let rest = skip(
        start,
        &[
            "正文全文",
            "全文中",
            "全文里",
            "全文",
            "整篇",
            "全篇",
            "全部正文",
        ],
    )?;
    let rest = skip(rest, &["，", ",", ""])?;
    let verbs = [
        "全部替换为",
        "全部替换成",
        "统一替换为",
        "统一替换成",
        "替换为",
        "替换成",
        "改成",
        "改为",
        "换成",
        "换为",
    ];
    let old = skip(rest, &["把", "将", "所有的", "所有", ""])?;
    if let Some((from, action)) = quoted(old) {
        let (to, end) = quoted(skip(action, &verbs)?)?;
        return (finished(end)
            && from != to
            && !from.contains(['\n', '\r'])
            && !to.contains(['\n', '\r']))
        .then(|| Edit::ReplaceAll {
            find: from.into(),
            text: to.into(),
        });
    }
    // "全文中"/"全文里" usually refer to occurrences, never to the body.
    if start.starts_with("全文中") || start.starts_with("全文里") {
        return None;
    }
    let content = skip(rest, &verbs)?;
    let (to, end) = quoted(skip(content, &["以下内容：", "如下内容：", "：", ":", ""])?)?;
    finished(end).then(|| Edit::ReplaceBody { text: to.into() })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entire_document_and_occurrences_are_distinct() {
        assert!(
            matches!(operation("请把这份文档的全文替换成：“A: 01，保留句号。\n B  02”。"),
            Some(Edit::ReplaceBody{text}) if text=="A: 01，保留句号。\n B  02")
        );
        assert!(
            matches!(operation("全文把 “SaaS  2.0” 统一替换为 “A&b” 。"),
            Some(Edit::ReplaceAll{find,text}) if find=="SaaS  2.0"&&text=="A&b")
        );
    }
    #[test]
    fn never_intercept_qualified_or_ambiguous_edits() {
        for s in [
            "不要把全文换为“甲”",
            "请把全文换为“甲”吗",
            "全文替换成“乙”并补上交期",
            "全文把“甲”改为“乙”，表格不改",
            "仅第三段全文替换成“内容”",
            "将全文中替换为“张三”",
            "全文换成“”",
            "把全文修改得顺畅一点",
            "先复制全文改为“乙”",
            "全文换成“甲“乙”",
        ] {
            assert!(operation(s).is_none(), "{s}");
        }
    }
}
