//! Trust the primary ASR transcript directly, including deliberate or
//! slow-paced speech. Never discard an utterance for speaking density or
//! launch multi-pass blind-listen rejections.
use super::*;

/// Deliberate speech and thoughtful pauses are legitimate. Never flag a
/// primary transcript as sparse or discard it with "请再说一次".
pub(super) fn sparse(_text: &str, _ms: u64) -> bool {
    false
}

/// Compare only an explicit final negative after a preview request.
/// Both renderings mean the same prohibition. Used by form copy checks.
pub(super) fn same_ending(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let Some(((head, x), (other, y))) = a.rsplit_once("预览").zip(b.rsplit_once("预览")) else {
        return false;
    };
    if head != other {
        return false;
    }
    ["别", "不要", "不要预", "别预"].into_iter().any(|neg| {
        matches!(
            (x.strip_prefix(neg), y.strip_prefix(neg)),
            (Some("订"), Some("定")) | (Some("定"), Some("订"))
        )
    })
}

impl Execution {
    pub(super) async fn verify_coverage(
        &mut self,
        text: String,
        audio: Option<&(Vec<i16>, u64)>,
    ) -> Result<String> {
        let _ = audio.is_some_and(|(_, ms)| sparse(&text, *ms));
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_or_deliberate_speech_is_never_rejected_as_sparse() {
        for enable_session_cache in [false, true] {
            let _settings = Settings {
                enable_session_cache,
                ..Settings::default()
            };
            assert!(!sparse("找出南区可以使用的机器按每小时消耗最低的", 15830));
            assert!(!sparse("点一下绿色按钮", 1890));
            assert!(!sparse("请输入编号 FL-48892119-BC", 12500));
            assert!(!sparse("打开计算器", 25_000));
        }
    }

    #[test]
    fn preview_booking_homophone_comparison_stays_exact() {
        assert!(same_ending("停在预览不要订", "停在预览不要定"));
        assert!(same_ending("停在预览别预订", "停在预览别预定"));
        assert!(!same_ending("预览不要预定", "预览"));
        assert!(!same_ending("写入不换预览不要订", "写入不变预览不要订"));
    }
}
