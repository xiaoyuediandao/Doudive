//! Short local session-control classifier. Trusts the primary transcript
//! directly without launching dual-model blind-listen rejections.
use super::*;
use focus::SessionControl;

pub(super) fn control(text: &str, strict: bool) -> Option<SessionControl> {
    focus::session_control(text, strict)
}

pub(super) fn delivery_limit(text: &str) -> Option<brain::DeliveryLimit> {
    brain::DeliveryLimit::read(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_direct_session_controls_without_blind_review() {
        assert_eq!(control("暂停任务", false), Some(SessionControl::Pause));
        assert_eq!(control("停止任务", false), Some(SessionControl::Stop));
        assert_eq!(control("关闭麦克风", false), Some(SessionControl::Mute));
        assert_eq!(control("继续", false), Some(SessionControl::Resume));
        assert_eq!(
            control("继续刚才的任务", false),
            Some(SessionControl::Resume)
        );
        assert_eq!(control("打开浏览器", false), None);
        assert_eq!(control("他说暂停任务", false), None);
    }
}
