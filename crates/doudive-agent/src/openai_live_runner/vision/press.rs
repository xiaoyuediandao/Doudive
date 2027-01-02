//! Keep the planner's AX object alive across the pre-commit tree refresh.
//! A changed target gets one fresh observation, never an automatic replay.
use super::*;
use crate::live_runner::{
    extract_ax_id_and_label, is_clickable_control_role, resolve_press, strip_target_noise, Press,
    PressGuard,
};
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use doudive_vision::{SIG_H, SIG_W};

fn is_high_risk_press_text(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    [
        "提交",
        "发送",
        "确认支付",
        "支付",
        "付款",
        "转账",
        "购买",
        "下单",
        "删除",
        "永久删除",
        "清空",
        "移除",
        "卸载",
        "格式化",
        "退出登录",
        "注销",
        "发布",
        "批准",
        "授权",
        "重装",
        "submit",
        "send",
        "pay",
        "payment",
        "purchase",
        "checkout",
        "delete",
        "remove",
        "erase",
        "uninstall",
        "publish",
        "approve",
        "transfer",
        "confirm order",
        "buy now",
        "sign out",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn can_visual_fallback_press(
    x: f64,
    y: f64,
    target: &str,
    ax: Option<&AxSnapshot>,
    reason: &str,
) -> bool {
    if !matches!(
        reason,
        "point_title"
            | "id_title"
            | "unknown_id"
            | "id_distance"
            | "overlap"
            | "covered"
            | "unavailable"
    ) {
        return false;
    }
    if !(0.0..=1000.0).contains(&x) || !(0.0..=1000.0).contains(&y) {
        return false;
    }
    let (id, label) = extract_ax_id_and_label(target);
    let clean = strip_target_noise(&label);
    if is_high_risk_press_text(target) || is_high_risk_press_text(&clean) {
        return false;
    }
    let Some(ax) = ax else {
        return true;
    };
    let contains_point = |e: &ReadableElement| {
        x >= f64::from(e.x1) && x <= f64::from(e.x2) && y >= f64::from(e.y1) && y <= f64::from(e.y2)
    };
    // Never visually bypass a destructive or password control underneath the target point or ID.
    if ax.elements.iter().any(|e| {
        let relevant = contains_point(e) || id.is_some_and(|want| e.id == want);
        relevant
            && (e.role == "AXSecureTextField"
                || e.value == "[secure]"
                || is_high_risk_press_text(&e.title))
    }) {
        return false;
    }
    // Preserve exact sibling disambiguation: if the requested label matches another distinct
    // clickable control by exact title, do NOT click the wrong sibling visually; let the model
    // re-observe and pick the right control.
    let named_exact = |e: &ReadableElement| {
        let title = e.title.trim();
        !title.is_empty()
            && (title.eq_ignore_ascii_case(&label) || title.eq_ignore_ascii_case(&clean))
    };
    if !clean.is_empty()
        && ax
            .elements
            .iter()
            .any(|e| is_clickable_control_role(&e.role) && named_exact(e) && !contains_point(e))
    {
        return false;
    }
    true
}

#[derive(Default)]
pub(in crate::openai_live_runner) struct PressRetries(Option<u64>);

impl PressRetries {
    pub(in crate::openai_live_runner) fn pending(&self, rev: u64) -> bool {
        self.0 == Some(rev)
    }

    pub(in crate::openai_live_runner) fn retry(&mut self, rev: u64) -> bool {
        self.0.replace(rev) != Some(rev)
    }

    pub(in crate::openai_live_runner) fn clear(&mut self) {
        self.0 = None;
    }
}

// For visual-only targets check the destination, not the whole desktop.
// An unrelated clock, animation or progress indicator needn't stop a click.
fn changed_near(old: &[u8], now: &[u8], x: f64, y: f64) -> bool {
    if old.len() != SIG_W * SIG_H || now.len() != old.len() {
        return true;
    }
    let col = ((x * SIG_W as f64 / 1000.) as usize).min(SIG_W - 1);
    let row = ((y * SIG_H as f64 / 1000.) as usize).min(SIG_H - 1);
    let mut changed = 0;
    for r in row.saturating_sub(3)..=(row + 3).min(SIG_H - 1) {
        for c in col.saturating_sub(4)..=(col + 4).min(SIG_W - 1) {
            let i = r * SIG_W + c;
            if old[i].abs_diff(now[i]) > 18 {
                changed += 1;
            }
        }
    }
    changed >= 9
}

pub(in crate::openai_live_runner) fn bind_press(
    exec: &Execution,
    action: &mut AgentAction,
    view: Option<&LiveSnapshot>,
    window: Option<u32>,
) -> Result<Option<PressGuard>, &'static str> {
    let (x, y, target) = match action {
        AgentAction::Click { x, y, target }
        | AgentAction::DoubleClick { x, y, target }
        | AgentAction::RightClick { x, y, target } => (x, y, target),
        _ => return Ok(None),
    };
    let Some(view) = view else {
        return Err("no_frame");
    };
    let ax = view.ax_snap.as_deref();
    let mut visual_fallback_reason: Option<&'static str> = None;
    let placement = match resolve_press(*x, *y, target, ax) {
        Ok(p) => p,
        Err(reason) if can_visual_fallback_press(*x, *y, target, ax, reason) => {
            visual_fallback_reason = Some(reason);
            Press {
                point: (*x, *y),
                control: None,
            }
        }
        Err(reason) => return Err(reason),
    };
    let (nx, ny) = placement.point;
    let geom = view.geometry;
    let (lx, ly) = geom.norm_to_logical(nx, ny);
    let rt = exec.runtime_arc();
    let delta = (*x - nx).hypot(*y - ny);
    let control = placement.control;
    let verify: PressGuard = if let Some(e) = control {
        let pid = ax.ok_or("missing_tree")?.app_pid;
        let retained = exec.live_ax.control_identity(e);
        if retained.is_none() && !cfg!(test) {
            return Err("lost_handle");
        }
        let element = e.clone();
        Arc::new(move || {
            #[cfg(test)]
            if let Some(ov) = rt.test_scene_override.lock().as_ref() {
                return ov.front_pid == Some(pid)
                    && ov.window_id == window
                    && !ov.focus_ambiguous
                    && !ov.screen_has_sensitive_window
                    && rt
                        .test_ax_override
                        .lock()
                        .as_ref()
                        .is_some_and(|s| s.app_pid == pid && s.elements.contains(&element))
                    && rt.frames.latest().is_some_and(|f| f.geometry == geom);
            }
            !cfg!(test)
                && rt.frames.latest().is_some_and(|f| f.geometry == geom)
                && bridge::frontmost_app_info().is_some_and(|(p, _)| p == pid)
                && bridge::frontmost_window_id() == window
                && retained.as_ref().is_some_and(|identity| {
                    identity.matches_hit(lx, ly, &element.role, element.title.trim())
                })
        })
    } else {
        let sig = view.luma_sig.clone();
        let seq = view.seq;
        Arc::new(move || {
            rt.frames.latest().is_some_and(|f| {
                f.geometry == geom && (seq == f.seq || !changed_near(&sig, &f.luma_sig, nx, ny))
            })
        })
    };
    // The safety layer also checks the original point. Never convert a
    // rejected proposal into permission by changing its coordinates.
    (*x, *y) = (nx, ny);
    if let Some(reason) = visual_fallback_reason {
        bridge::append_log(&format!(
            "[PERF] press=visual_fallback reason={reason} x={nx:.0} y={ny:.0}"
        ));
    } else {
        bridge::append_log(&format!(
            "[PERF] press={} shift_norm={delta:.1}",
            if control.is_some() { "ax" } else { "visual" }
        ));
    }
    Ok(Some(verify))
}

#[test]
fn visual_guard_ignores_remote_noise_but_detects_target_replacement() {
    let old = vec![10; SIG_W * SIG_H];
    let mut now = old.clone();
    now[..50].fill(200);
    assert!(!changed_near(&old, &now, 858., 97.));
    assert!(!changed_near(&old, &now, 0., 0.));
    for y in 8..=10 {
        now[y * SIG_W + 136..y * SIG_W + 139].fill(200);
    }
    assert!(changed_near(&old, &now, 858., 97.));
    assert!(changed_near(&old, &[], 1000., 1000.));
}

#[test]
fn visual_fallback_allows_benign_mismatch_but_blocks_siblings_and_destructive_controls() {
    let btn = |id: &str, title: &str, x: i32| ReadableElement {
        id: id.into(),
        role: "AXButton".into(),
        title: title.into(),
        value: String::new(),
        cx: x,
        cy: 350,
        x1: x - 20,
        y1: 330,
        x2: x + 20,
        y2: 370,
        focused: false,
        enabled: true,
        checked: None,
        occluded: false,
    };
    let ax = AxSnapshot {
        app_name: "Chrome".into(),
        app_pid: 42,
        elements: vec![
            btn("e1", "Copy", 330),
            btn("e2", "设置", 410),
            btn("e3", "删除", 520),
            btn("e4", "帮助", 620),
        ],
        web: None,
        document: None,
        incomplete: false,
        elapsed_ms: 0.0,
    };
    // Benign localized label ("e1 复制" vs AX title "Copy") with no conflicting sibling: fallback OK.
    assert!(can_visual_fallback_press(
        330.,
        350.,
        "e1 复制",
        Some(&ax),
        "id_title"
    ));
    // Benign point_title on doc/code element where no sibling matches: fallback OK.
    assert!(can_visual_fallback_press(
        330.,
        350.,
        "示例代码",
        Some(&ax),
        "point_title"
    ));
    // Exact conflicting sibling ("e4" is "帮助", "e2" is "设置", model asks for "e4 设置"): MUST block.
    assert!(!can_visual_fallback_press(
        620.,
        350.,
        "e4 设置",
        Some(&ax),
        "id_title"
    ));
    // Destructive control underneath ("e3" is "删除") or destructive label: MUST block.
    assert!(!can_visual_fallback_press(
        520.,
        350.,
        "按钮",
        Some(&ax),
        "point_title"
    ));
    assert!(!can_visual_fallback_press(
        330.,
        350.,
        "确认付款",
        Some(&ax),
        "point_title"
    ));
}
