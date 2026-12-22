//! Trust the primary ASR transcript directly without discarding tail
//! phrases or running blind-listen rejections. Keep canonical comparison
//! helpers used by form copy checks and stream matching.
use super::*;

pub(super) fn plain(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace() && !"，。；、！".contains(*c))
        .collect()
}

// WSS formats small counts as digits while secondary text can spell out
// the same quantity in Chinese. Compare ordinary positive counts with a
// classifier without altering IDs, addresses, prices or dates.
pub(in crate::orchestrator) fn comparison(text: &str) -> String {
    let mut key = String::new();
    let mut start = 0;
    for (i, _) in text.match_indices(|c: char| c.is_ascii_digit()) {
        if i < start {
            continue;
        }
        let rest = text[i..].trim_start_matches(|c: char| c.is_ascii_digit());
        let end = text.len() - rest.len();
        key.push_str(&text[start..i]);
        start = end;
        let raw = &text[i..end];
        let ordinary = !raw.starts_with('0')
            && raw.len() <= 2
            && !text[..i].trim_end().ends_with(|c: char| {
                c.is_ascii_alphanumeric() || "零一二三四五六七八九十百千万两点第.-+_/:".contains(c)
            })
            && [
                "人", "位", "名", "个", "件", "台", "份", "张", "辆", "箱", "套", "页", "项", "把",
                "本", "家", "段", "次", "款", "趟", "种",
            ]
            .iter()
            .any(|unit| rest.trim_start().starts_with(unit));
        if !ordinary {
            key.push_str(raw);
            continue;
        }
        let digit = |i: u8| {
            ['零', '一', '二', '三', '四', '五', '六', '七', '八', '九'][usize::from(i - b'0')]
        };
        let bytes = raw.as_bytes();
        if bytes.len() == 2 {
            if bytes[0] != b'1' {
                key.push(digit(bytes[0]));
            }
            key.push('十');
        }
        let last = bytes[bytes.len() - 1];
        if last != b'0' {
            key.push(digit(last));
        }
    }
    key.push_str(&text[start..]);
    let mut comparable = plain(&key);
    for verb in ["进入", "进", "打开", "点开", "查看"] {
        for control in ["详情", "详细信息", "明细"] {
            for pronoun in ["他", "她"] {
                let word = format!("{verb}{pronoun}的{control}");
                if comparable.contains(&word) {
                    comparable = comparable.replace(&word, &format!("{verb}它的{control}"));
                }
            }
        }
    }
    comparable
}

impl Execution {
    pub(super) async fn complete_tail(
        &self,
        text: String,
        _audio: Option<&(Vec<i16>, u64)>,
    ) -> Result<String> {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_quantity_comparison_preserves_ids_and_units() {
        for (a, b) in [
            ("批号18", "批号十八"),
            ("B18件", "B十八件"),
            ("第18页", "第十八页"),
            ("18元", "十八元"),
            ("018人", "十八人"),
            ("1.18人", "1.十八人"),
            ("18号", "十八号"),
            ("18人", "一八人"),
            ("18人", "十七人"),
            ("18人", "一十八人"),
            ("18台", "十八件"),
        ] {
            assert_ne!(comparison(a), comparison(b));
        }
        for spoken in [
            "我们有十八人",
            "我们有 18 人",
            "我们有 18人",
            "我们有18 人",
            "我们有18人",
        ] {
            assert_eq!(comparison("我们有18人"), comparison(spoken));
        }
        for wrong in [
            "我们有1 8人",
            "我们有180 人",
            "我们有18.1人",
            "我们有1. 18人",
            "我们有 18 件",
        ] {
            assert_ne!(comparison("我们有18人"), comparison(wrong));
        }
        assert_ne!(comparison("给他一份资料"), comparison("给她一份资料"));
        assert_eq!(comparison("进他的详情页"), comparison("进它的详情页"));
    }
}
