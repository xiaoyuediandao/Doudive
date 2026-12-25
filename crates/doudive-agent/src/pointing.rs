//! A spoken “this button” refers to the pointer at speech onset. Only a
//! short-lived local handle is retained. No screenshots or transcripts here.
use crate::DoudiveRuntime;
use doudive_bridge as bridge;
use doudive_macos_sys::ax::{hit_anchor, PointAnchor};
use doudive_vision::DisplayGeometry;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Do not treat every demonstrative (e.g. “this document”) as a cursor
/// reference. A specific, quoted control name wins over a pointing hint.
pub(crate) fn refers(text: &str) -> bool {
    let input = text.trim().trim_end_matches(['。', '？', '?', '！', '!']);
    if input.contains(['「', '“', '"']) || crate::orchestrator::literal_or_clear(input) {
        return false;
    }
    direct_click(input).is_some()
        || matches!(
            input,
            "这个"
                | "这个呢"
                | "这里"
                | "这儿"
                | "这个是什么"
                | "这是什么"
                | "这是什么东西"
                | "解释一下这个"
                | "这个什么意思"
                | "这个怎么用"
                | "指一下这里"
        )
        || [
            "我指的",
            "鼠标指向",
            "鼠标指的",
            "光标指的",
            "鼠标所在",
            "鼠标悬停",
            "这个按钮",
            "这个图标",
            "这个控件",
            "这里这个",
            "我指着",
            "光标下面",
        ]
        .iter()
        .any(|p| input.contains(p))
        || input.to_ascii_lowercase().contains("under my cursor")
}

pub(crate) fn question(text: &str) -> bool {
    refers(text)
        && (matches!(
            text.trim().trim_end_matches(['。', '？', '?']),
            "这个" | "这个呢" | "这里" | "这儿"
        ) || [
            "什么",
            "怎么用",
            "含义",
            "解释",
            "干嘛",
            "做啥",
            "意思",
            "有啥用",
            "？",
            "?",
        ]
        .iter()
        .any(|p| text.contains(p)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClickKind {
    Single,
    Double,
    Right,
}

/// A standalone request to click one pointed control cannot authorize a
/// keyboard shortcut or a second click elsewhere, even within one tool batch.
pub(crate) fn direct_click(text: &str) -> Option<ClickKind> {
    let clean = text.trim().trim_end_matches(['。', '！', '!', '.']);
    let clean = clean.strip_prefix("请").unwrap_or(clean);
    let clean = clean.strip_prefix("帮我").unwrap_or(clean);
    ["点击", "点一下", "点", "单击", "双击", "右键点击"]
        .iter()
        .find_map(|v| {
            let target = clean.strip_prefix(v)?;
            matches!(
                target,
                "这里" | "这儿" | "这个" | "这个按钮" | "这个控件" | "这个图标" | "我指的按钮"
            )
            .then_some(match *v {
                "双击" => ClickKind::Double,
                "右键点击" => ClickKind::Right,
                _ => ClickKind::Single,
            })
        })
}

struct Target {
    window: u32,
    anchor: PointAnchor,
}
pub(crate) struct Point {
    captured: Instant,
    location: (f64, f64),
    session: u64,
    share: u64,
    geometry: Option<DisplayGeometry>,
    target: OnceLock<Option<Target>>,
}

impl Point {
    pub fn capture(rt: &DoudiveRuntime) -> Option<Arc<Self>> {
        if cfg!(test)
            || rt.has_fixture()
            || !rt.settings.read().enable_ax_tree
            || !rt.task_ledger.is_screen_share_active()
        {
            return None;
        }
        Some(Self::capture_at(rt, bridge::mouse_location()?))
    }

    fn capture_at(rt: &DoudiveRuntime, location: (f64, f64)) -> Arc<Self> {
        let point = Arc::new(Self {
            captured: Instant::now(),
            location,
            session: rt.task_ledger.session_gen(),
            share: rt.task_ledger.share_epoch(),
            geometry: rt.frames.latest().map(|f| f.geometry),
            target: OnceLock::new(),
        });
        // Never wait for Accessibility on the microphone or UI event path.
        let sample = point.clone();
        rt.rt_handle.spawn_blocking(move || {
            let _ = sample.target.set(sample.observe());
        });
        point
    }

    fn observe(&self) -> Option<Target> {
        if self.captured.elapsed() > Duration::from_millis(180)
            || crate::task_ledger::is_privacy_blocked_bundle(
                bridge::frontmost_bundle_id().as_deref(),
            )
        {
            return None;
        }
        let window = bridge::frontmost_window_id()?;
        let pid = bridge::frontmost_app_info()?.0;
        let anchor = hit_anchor(self.location.0, self.location.1)?;
        if anchor.hit.pid != pid
            || anchor.hit.label.contains("[secure]")
            || matches!(
                anchor.hit.role.as_str(),
                "AXSecureTextField" | "AXWindow" | "AXApplication" | "AXWebArea" | "AXGroup"
            )
            || bridge::frontmost_window_id() != Some(window)
        {
            return None;
        }
        Some(Target { window, anchor })
    }

    fn in_scope(&self, rt: &DoudiveRuntime, geom: DisplayGeometry) -> bool {
        let (x, y) = self.location;
        self.captured.elapsed() <= Duration::from_secs(25)
            && self.session == rt.task_ledger.session_gen()
            && self.share == rt.task_ledger.share_epoch()
            && rt.task_ledger.is_screen_share_active()
            && self.geometry.is_none_or(|g| g == geom)
            && (geom.origin_x..geom.origin_x + geom.logical_width).contains(&x)
            && (geom.origin_y..geom.origin_y + geom.logical_height).contains(&y)
    }

    fn same_target(&self, destination: Option<(f64, f64)>) -> bool {
        let Some(Some(target)) = self.target.get() else {
            return false;
        };
        bridge::frontmost_window_id() == Some(target.window)
            && bridge::frontmost_app_info().is_some_and(|(pid, _)| pid == target.anchor.hit.pid)
            && target.anchor.at(self.location.0, self.location.1)
            && destination.is_none_or(|(x, y)| target.anchor.at(x, y))
    }

    /// The prompt and the last OS write gate may be separated by a user
    /// confirmation. Validate the original object and the snapped click.
    pub fn verified_now(&self, rt: &DoudiveRuntime, destination: Option<(f64, f64)>) -> bool {
        self.in_scope(rt, rt.display_geom()) && self.same_target(destination)
    }

    pub async fn resolve(
        self: Arc<Self>,
        rt: &DoudiveRuntime,
        geom: DisplayGeometry,
    ) -> Option<(f64, f64)> {
        if !self.in_scope(rt, geom) {
            return None;
        }
        let ready = tokio::time::timeout(Duration::from_millis(220), async {
            while self.target.get().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        ready.ok()?;
        let sample = self.clone();
        let valid = tokio::task::spawn_blocking(move || sample.same_target(None))
            .await
            .ok()?;
        (valid && self.in_scope(rt, rt.display_geom())).then_some(self.location)
    }
}

#[cfg(feature = "desktop-check")]
impl DoudiveRuntime {
    /// Supplies a synthetic pointing coordinate. All identity and window
    /// validation uses the same retained AX object as a real speech onset.
    pub async fn fixture_reference_valid(&self, position: Option<(f64, f64)>) -> bool {
        if !self.has_fixture() {
            return false;
        }
        if let Some(position) = position {
            *self.utterance_point.lock() = Some(Point::capture_at(self, position));
        }
        let point = self.utterance_point.lock().clone();
        let Some(point) = point else {
            return false;
        };
        let resolved = point
            .clone()
            .resolve(self, self.display_geom())
            .await
            .is_some();
        let gate = point.verified_now(self, Some(point.location));
        resolved && gate
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pointing_is_distinct_from_an_ordinary_document_or_quoted_text() {
        for cmd in [
            "这个？",
            "我指的是什么",
            "请解释一下这个按钮",
            "鼠标指向的词是什么意思",
            "what is under my cursor?",
        ] {
            assert!(refers(cmd), "{cmd}");
            assert!(question(cmd), "{cmd}");
        }
        for cmd in [
            "打开这个文件",
            "讲一下这个页面",
            "点刚才那个",
            "输入「这个是什么」",
            "打开这个网页",
        ] {
            assert!(!refers(cmd), "{cmd}");
        }
        assert!(refers("点击这个按钮") && !question("点击这个按钮"));
        for input in ["请帮我点一下这个！", "双击这个图标", "右键点击这里。"]
        {
            assert!(refers(input) && direct_click(input).is_some(), "{input}");
        }
        for input in ["点击这个按钮之后打开编辑器", "解释这个按钮", "先不要点这里"]
        {
            assert!(direct_click(input).is_none(), "{input}");
        }
    }
}
