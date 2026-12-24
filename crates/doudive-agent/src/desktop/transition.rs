//! Resolve races between the video compositor and the accessible UI.
//! An AX sheet may be gone while its final image is still being displayed.
//! Never reinterpret a button from that sheet as a raw point on the page.
use super::*;
use doudive_macos_sys::{HitTarget, ReadableElement};

fn modal(page: &AxSnapshot) -> Option<bool> {
    page.web.as_ref().map(|p| p.in_dialog)
}

fn control(e: &ReadableElement) -> bool {
    matches!(
        e.role.as_str(),
        "AXButton" | "AXMenuItem" | "AXLink" | "AXOption"
    ) && !e.title.trim().is_empty()
}

struct Retired {
    seen: HitTarget,
    x: i32,
    y: i32,
    dialog: bool,
}

#[derive(Default)]
pub(in crate::orchestrator) struct History {
    just_closed: bool,
    retired: std::collections::VecDeque<Retired>,
}

impl History {
    /// Remember names only as negative evidence. A retired object, its
    /// handle and its old position can never authorize a subsequent input.
    pub fn changed(&mut self, old: Option<&AxSnapshot>, new: Option<&AxSnapshot>) -> bool {
        self.just_closed = false;
        let (Some(a), Some(b)) = (old, new) else {
            return false;
        };
        if a.app_pid <= 0 || b.app_pid != a.app_pid {
            self.retired.clear();
            return false;
        }
        let transition = matches!((modal(a),modal(b)),(Some(x),Some(y)) if x!=y);
        self.just_closed = transition && modal(a) == Some(true);
        if !transition && (a.incomplete || b.incomplete || b.elements.is_empty()) {
            return false;
        }
        for e in a.elements.iter().filter(|e| e.enabled && control(e)) {
            if b.elements.iter().any(|other| {
                other.role == e.role
                    && other.title == e.title
                    && other.enabled
                    && !other.occluded
                    && !transition
            }) {
                continue;
            }
            self.retired.push_back(Retired {
                seen: HitTarget {
                    pid: a.app_pid,
                    role: e.role.clone(),
                    label: e.title.clone(),
                },
                x: e.cx,
                y: e.cy,
                dialog: transition && modal(a) == Some(true),
            });
            if self.retired.len() > 64 {
                self.retired.pop_front();
            }
        }
        transition
    }

    /// Reappearing buttons have to be present at the new coordinates.
    /// In particular an identical caption behind a dismissed modal is
    /// ambiguous. Never click through to it while the old view is fresh.
    pub fn stale(
        &self,
        action: &AgentAction,
        view: Option<&AxSnapshot>,
        hit: Option<&HitTarget>,
    ) -> bool {
        let (x, y, label) = match action {
            AgentAction::Click { x, y, target }
            | AgentAction::DoubleClick { x, y, target }
            | AgentAction::RightClick { x, y, target }
            | AgentAction::LongPress { x, y, target, .. }
            | AgentAction::ModifierClick { x, y, target, .. } => (*x, *y, target),
            _ => return false,
        };
        let Some(s) = view else { return false };
        let label = super::super::forms::without_id(label);
        if self.retired.is_empty() {
            return false;
        }
        let Some(old) = self.retired.iter().rev().find(|t| {
            t.seen.pid == s.app_pid
                && ((x - f64::from(t.x)).abs() <= 38. && (y - f64::from(t.y)).abs() <= 32.
                    || t.dialog)
                && (t.seen.matches_name(label)
                    || (label.is_empty()
                        && (x - f64::from(t.x)).abs() < 8.
                        && (y - f64::from(t.y)).abs() < 8.))
        }) else {
            return false;
        };
        if self.just_closed && old.dialog {
            return true;
        }
        let present = s.elements.iter().any(|el| {
            el.enabled
                && !el.occluded
                && el.role == old.seen.role
                && old.seen.matches_name(&el.title)
                && (el.x1 as f64..=el.x2 as f64).contains(&x)
                && (el.y1 as f64..=el.y2 as f64).contains(&y)
        });
        !(present
            && hit.is_some_and(|h| {
                h.pid == s.app_pid
                    && (h.role == old.seen.role || h.role == "AXStaticText")
                    && h.matches_name(&old.seen.label)
            }))
    }
}

/// Only on a layer change. Consume the newest frame before attempting to
/// wait, then wake on actual capture rather than a fixed transition delay.
/// A timeout cannot release the negative guard above.
pub(in crate::orchestrator) async fn align(
    frames: &FrameHub,
    original: Arc<RawFrame>,
    before: &[u8],
) -> Result<Arc<RawFrame>> {
    let start = Instant::now();
    let mut frame = original;
    while !before.is_empty() && doudive_vision::luma_diff_ratio(before, &frame.luma_sig) < 0.018 {
        let budget = Duration::from_millis(280).saturating_sub(start.elapsed());
        if budget.is_zero() {
            break;
        }
        let Ok(new) = tokio::time::timeout(budget, frames.newer_than(frame.seq)).await else {
            break;
        };
        let next = new.context("屏幕采集已中止")?;
        ensure!(same_display(&frame, &next), "显示器已切换，未操作新画面");
        frame = next;
    }
    #[cfg(feature = "desktop-check")]
    eprintln!(
        "LAYER aligned seq={} wait_ms={} diff={:.3}",
        frame.seq,
        start.elapsed().as_millis(),
        doudive_vision::luma_diff_ratio(before, &frame.luma_sig)
    );
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::forms::tests::{control, view};

    #[test]
    fn dismissed_dialog_cannot_fall_through_to_an_editor() {
        let mut old = view(vec![control("AXButton", "Use result", 400, 450)]);
        old.web.as_mut().unwrap().in_dialog = true;
        let page = view(vec![control("AXTextField", "Label", 401, 449)]);
        let mut history = History::default();
        assert!(history.changed(Some(&old), Some(&page)));
        let press = AgentAction::Click {
            x: 401.,
            y: 449.,
            target: "e23 Use result button".into(),
        };
        let hit = HitTarget {
            pid: 13,
            role: "AXTextField".into(),
            label: "Label".into(),
        };
        assert!(history.stale(&press, Some(&page), Some(&hit)));
        assert!(!history.changed(Some(&page), Some(&page)));
        assert!(history.stale(&press, Some(&page), Some(&hit)));
        assert!(!history.stale(
            &AgentAction::Click {
                x: 401.,
                y: 449.,
                target: "Label".into()
            },
            Some(&page),
            Some(&hit)
        ));
        assert!(history.changed(Some(&page), Some(&old)));
        assert!(history.stale(&press, Some(&old), None));
        let hit = HitTarget {
            pid: 13,
            role: "AXButton".into(),
            label: "Use result".into(),
        };
        assert!(!history.stale(&press, Some(&old), Some(&hit)));
    }
    #[test]
    fn closed_modal_sharing_an_underlying_caption_is_ambiguous() {
        let page = view(vec![control("AXButton", "OK", 400, 450)]);
        let mut old = page.clone();
        old.web.as_mut().unwrap().in_dialog = true;
        let mut history = History::default();
        history.changed(Some(&old), Some(&page));
        let hit = HitTarget {
            pid: 13,
            role: "AXButton".into(),
            label: "OK".into(),
        };
        assert!(history.stale(
            &AgentAction::Click {
                x: 400.,
                y: 450.,
                target: "OK".into()
            },
            Some(&page),
            Some(&hit)
        ));
    }
    #[tokio::test]
    async fn wait_for_pixels_after_a_sheet_change_not_just_a_sequence_number() {
        let frames = FrameHub::new();
        let put = |c| {
            frames.push_bgra(
                80,
                60,
                320,
                DisplayGeometry::default(),
                vec![c; 80 * 60 * 4],
            )
        };
        put(15);
        let old = frames.latest().unwrap();
        put(16);
        let (out, ()) = tokio::join!(align(&frames, old.clone(), &old.luma_sig), async {
            tokio::task::yield_now().await;
            put(222);
        });
        assert_eq!(out.unwrap().seq, 3);
    }
}
