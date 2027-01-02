//! Scene identity hashing, egress surface construction, focused-input classification,
//! and structured `present_brief` / `ask_user` UI snapshot builders.

use super::*;

/// Base window identity hash from `(front_pid, front_bundle, frontmost_window_id)` without AX.
pub(crate) fn compute_base_window_signature(
    front_pid: Option<i32>,
    front_bundle: Option<&str>,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
    };
    if let Some(pid) = front_pid {
        mix(&pid.to_le_bytes());
    }
    if let Some(b) = front_bundle {
        mix(b.as_bytes());
    }
    if !cfg!(test) {
        if let Some(wid) = bridge::frontmost_window_id() {
            if wid != 0 {
                mix(&wid.to_le_bytes());
            }
        }
    }
    if h == 0 {
        1
    } else {
        h
    }
}

/// Optional sub-window AX structural identity hash (`Some` ONLY when AX exposes real web origin/title,
/// checked conversation rows, top-band static headers, or a focused control).
/// Empty `AxSnapshot` returns `None` so it never creates a spurious mismatch against `None`!
pub(crate) fn compute_ax_struct_signature(
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<u64> {
    let ax = ax_snap?;
    let mut h: u64 = 0xcbf29ce484222325;
    let mut has_tokens = false;
    let mut mix = |bytes: &[u8]| {
        has_tokens = true;
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^= 0xff;
    };
    if let Some(web) = &ax.web {
        if !web.origin.is_empty() || !web.title.is_empty() {
            mix(web.origin.as_bytes());
            mix(web.title.as_bytes());
        }
    }
    // Include selected chat/list rows and top-band static headers (y1 < 180) so switching
    // conversations inside the same messaging process changes the structural signature!
    let mut header_count = 0usize;
    for el in &ax.elements {
        if el.checked == Some(true)
            || (el.role == "AXStaticText" && el.y1 < 180 && !el.title.is_empty())
        {
            mix(el.role.as_bytes());
            mix(el.title.as_bytes());
            header_count += 1;
            if header_count >= 6 {
                break;
            }
        }
    }
    if let Some(focused) = ax.elements.iter().find(|e| e.focused) {
        mix(b"focus:");
        mix(focused.role.as_bytes());
        mix(focused.title.as_bytes());
    }
    has_tokens.then_some(if h == 0 { 1 } else { h })
}

pub(crate) fn detect_web_messaging(ax_snap: Option<&doudive_macos_sys::AxSnapshot>) -> bool {
    let Some(web) = ax_snap.and_then(|a| a.web.as_ref()) else {
        return false;
    };
    let origin = web.origin.to_ascii_lowercase();
    const WEB_CHAT_ORIGINS: &[&str] = &[
        "wx.qq.com",
        "wx2.qq.com",
        "mail.google.com",
        "mail.qq.com",
        "outlook.live.com",
        "outlook.office.com",
        "web.whatsapp.com",
        "app.slack.com",
        "feishu.cn",
        "larksuite.com",
        "discord.com",
        "web.telegram.org",
        "teams.microsoft.com",
    ];
    WEB_CHAT_ORIGINS.iter().any(|h| origin.contains(h))
}

pub(crate) fn extract_recipient_sig(
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<String> {
    let ax = ax_snap?;
    if let Some(el) = ax
        .elements
        .iter()
        .find(|e| e.checked == Some(true) && !e.title.trim().is_empty())
    {
        return Some(el.title.trim().to_owned());
    }
    if let Some(el) = ax
        .elements
        .iter()
        .find(|e| e.role == "AXStaticText" && e.y1 < 180 && !e.title.trim().is_empty())
    {
        return Some(el.title.trim().to_owned());
    }
    if let Some(web) = &ax.web {
        if !web.title.trim().is_empty() && detect_web_messaging(Some(ax)) {
            return Some(format!("{}|{}", web.origin, web.title.trim()));
        }
    }
    None
}

pub(super) fn extract_focused_editable_value(
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> Option<String> {
    let ax = ax_snap?;
    let el = ax.elements.iter().find(|e| e.focused)?;
    if matches!(
        el.role.as_str(),
        "AXTextArea" | "AXTextField" | "AXSearchField" | "AXComboBox"
    ) {
        Some(el.value.clone())
    } else {
        None
    }
}

pub(crate) fn build_egress_surface(
    rt: &DoudiveRuntime,
    front_pid: Option<i32>,
    front_bundle: Option<String>,
    window_id: Option<u32>,
    display_id: Option<u32>,
) -> crate::task_ledger::EgressSurface {
    if let Some(ov) = rt.test_scene_override.lock().as_ref() {
        let unknown_surface =
            ov.focus_ambiguous || (ov.front_pid.is_none() && ov.front_bundle.is_none());
        return crate::task_ledger::EgressSurface {
            front_pid: ov.front_pid,
            front_bundle: ov.front_bundle.clone(),
            window_id: ov.window_id,
            display_id,
            screen_has_sensitive_window: ov.screen_has_sensitive_window,
            unknown_surface,
        };
    }
    if cfg!(test) {
        return crate::task_ledger::EgressSurface {
            front_pid,
            front_bundle,
            window_id,
            display_id,
            screen_has_sensitive_window: false,
            unknown_surface: false,
        };
    }
    let unknown_surface = front_pid.is_none() && front_bundle.is_none();
    crate::task_ledger::EgressSurface {
        front_pid,
        front_bundle,
        window_id,
        display_id,
        screen_has_sensitive_window: bridge::screen_has_sensitive_window(),
        unknown_surface,
    }
}

/// Short read-only operations outside the planner still pass through the
/// same egress gate. Retain only the identity observed with the capture.
/// A later safe window must not authorize an earlier sensitive frame.
pub(crate) struct ReadSurface {
    initial: crate::task_ledger::EgressSurface,
    pub(super) geometry: Option<doudive_vision::DisplayGeometry>,
    share_epoch: u64,
}

impl ReadSurface {
    fn sample(rt: &DoudiveRuntime, display_id: Option<u32>) -> crate::task_ledger::EgressSurface {
        if cfg!(test) {
            return build_egress_surface(rt, None, None, None, display_id);
        }
        build_egress_surface(
            rt,
            bridge::frontmost_app_info().map(|a| a.0),
            bridge::frontmost_bundle_id(),
            bridge::frontmost_window_id(),
            display_id,
        )
    }

    pub(super) fn capture(
        rt: &DoudiveRuntime,
        geometry: Option<doudive_vision::DisplayGeometry>,
        share_epoch: u64,
    ) -> Self {
        let initial = Self::sample(rt, geometry.map(|g| g.display_id));
        Self {
            initial,
            geometry,
            share_epoch,
        }
    }

    pub(crate) fn bind(
        rt: &DoudiveRuntime,
        geometry: Option<doudive_vision::DisplayGeometry>,
        share_epoch: u64,
    ) -> Result<Self> {
        let view = Self::capture(rt, geometry, share_epoch);
        view.check(rt, &view.initial)?;
        Ok(view)
    }

    pub(crate) fn front_pid(&self) -> Option<i32> {
        self.initial.front_pid
    }

    fn check(
        &self,
        rt: &DoudiveRuntime,
        surface: &crate::task_ledger::EgressSurface,
    ) -> Result<()> {
        use crate::task_ledger::EgressKind;
        if let Some(geometry) = self.geometry {
            anyhow::ensure!(
                rt.settings
                    .read()
                    .locked_display_id
                    .filter(|&id| id != 0)
                    .is_none_or(|id| id == geometry.display_id),
                "EGRESS_BLOCKED: 画面不属于选定的显示器"
            );
            rt.task_ledger.verify_egress(
                EgressKind::TerraKeyframe,
                surface,
                Some(self.share_epoch),
            )?;
        }
        rt.task_ledger
            .verify_egress(EgressKind::AxContext, surface, Some(self.share_epoch))
    }

    // A changed foreground is retryable only for a new planner observation.
    // Permission and egress errors must never enter the retry path.
    fn drift(&self, rt: &DoudiveRuntime) -> Result<Option<SceneDrift>> {
        self.check(rt, &self.initial)?;
        if self.geometry.is_some() {
            #[cfg(test)]
            let permitted = !rt
                .test_scene_override
                .lock()
                .as_ref()
                .is_some_and(|s| s.screen_permission_denied);
            #[cfg(not(test))]
            let permitted = doudive_macos_sys::check_screen_recording();
            anyhow::ensure!(permitted, "EGRESS_BLOCKED: 无录屏权限，未使用已缓存画面");
        }
        let surface = Self::sample(rt, self.initial.display_id);
        self.check(rt, &surface)?;
        if self
            .geometry
            .is_some_and(|g| rt.frames.latest().is_none_or(|f| f.geometry != g))
        {
            return Ok(Some(SceneDrift::Display));
        }
        if surface.front_pid != self.initial.front_pid
            || surface.front_bundle != self.initial.front_bundle
        {
            return Ok(Some(SceneDrift::App));
        }
        Ok((surface.window_id != self.initial.window_id).then_some(SceneDrift::Window))
    }

    pub(crate) fn validate(&self, rt: &DoudiveRuntime) -> Result<()> {
        // A pending answer/marker belongs to the original page. Unlike a
        // planner step, it cannot be transferred to a different surface.
        if let Some(reason) = self.drift(rt)? {
            return Err(anyhow::Error::msg(reason));
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SceneDrift {
    App,
    Window,
    Display,
    Target,
    Page,
}

impl std::fmt::Display for SceneDrift {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Display => "显示范围已变化",
            Self::App => "前台应用已变化",
            Self::Window => "窗口标识已变化",
            Self::Target => "目标位置已变化",
            Self::Page => "页面已切换，未标记",
        })
    }
}

#[derive(Default)]
pub(super) struct SceneRefresh {
    attempts: u8,
    // Keep the identity observed BEFORE waiting for pixels through the next AX read.
    pending: Option<(ReadSurface, u64)>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Observation {
    Ready,
    Recapture,
    End,
}

impl SceneRefresh {
    pub(super) fn begin(&mut self, exec: &Execution, epoch: u64) -> Result<Option<ReadSurface>> {
        if let Some((view, takeover)) = self.pending.take() {
            anyhow::ensure!(
                epoch == view.share_epoch,
                "EGRESS_BLOCKED: 屏幕共享授权已变更"
            );
            anyhow::ensure!(
                exec.interrupt.takeover_epoch() == takeover,
                "HUMAN_TAKEOVER"
            );
            return Ok(Some(view));
        }
        Ok(exec
            .frames
            .latest()
            .map(|frame| ReadSurface::capture(exec, Some(frame.geometry), epoch)))
    }

    /// Never retry a tool or reuse any pixels here. The caller drops the entire
    /// unsent observation and starts the same step with a new frame and AX tree.
    pub(super) async fn check(
        &mut self,
        exec: &Execution,
        view: &ReadSurface,
        task: u64,
        takeover: u64,
        pinned: bool,
        stage: &str,
    ) -> Result<Observation> {
        let Some(reason) = view.drift(exec)? else {
            return Ok(Observation::Ready);
        };
        let active = || {
            !exec.token.load(Ordering::Acquire)
                && exec.task_ledger.current_ids().0 == task
                && !exec.task_ledger.is_hard_stopped()
        };
        let pause = |message: &str| {
            if active() {
                exec.task_ledger.mark_paused(message);
            }
            Ok(Observation::End)
        };
        if !active() {
            return Ok(Observation::End);
        }
        bridge::append_log(&format!(
            "[SCENE] task={task} stage={stage} drift={reason:?} retries={}",
            self.attempts
        ));
        const TARGET: &str = "暂时无法核对目标，请停在要操作的页面后说「继续」";
        const SHARING: &str = "没有收到新画面，请检查屏幕共享后说「继续」";
        const TAKEOVER: &str = "已暂停操作，需要我接着做时请说「继续」";
        let Some(geometry) = view.geometry else {
            return pause(TARGET);
        };
        if pinned || reason == SceneDrift::Display || self.attempts >= 2 {
            return pause(TARGET);
        }
        let interrupted =
            || takeover != exec.interrupt.takeover_epoch() || exec.interrupt.is_interrupted();
        if interrupted() {
            return pause(TAKEOVER);
        }
        let next = ReadSurface::bind(exec, Some(geometry), view.share_epoch)?;
        let Some((mut seq, pixels)) = exec.frames.latest().map(|f| (f.seq, f.pixel_seq)) else {
            return pause(SHARING);
        };
        // Idle notifications advance seq but still reference the rejected
        // pixel buffer. Only an actual capture can supply a fresh observation.
        let mut changes = exec.task_ledger.watch_execution();
        let wait = async {
            loop {
                tokio::select! {
                    _ = changes.changed() => {
                        if !active() || exec.task_ledger.is_paused() || interrupted() {
                            break None;
                        }
                    }
                    frame = exec.frames.newer_than(seq) => {
                        let frame = frame?;
                        if frame.pixel_seq > pixels {
                            break Some(frame.geometry);
                        }
                        seq = frame.seq;
                    }
                }
            }
        };
        let newer = tokio::time::timeout(Duration::from_millis(450), wait)
            .await
            .ok()
            .flatten();
        if !active() || exec.task_ledger.is_paused() {
            return Ok(Observation::End);
        }
        // The foreground can still differ from the rejected observation.
        // Re-check security policies before restarting the planner step.
        if next.drift(exec)? == Some(SceneDrift::Display) {
            return pause(TARGET);
        }
        if interrupted() {
            return pause(TAKEOVER);
        }
        let Some(newer) = newer else {
            return pause(SHARING);
        };
        if geometry != newer {
            return pause(TARGET);
        }
        self.attempts += 1;
        self.pending = Some((next, takeover));
        Ok(Observation::Recapture)
    }
}

/// Re-samples the live frontmost scene immediately before commit using the EXACT SAME two-tier
/// `(base_window_sig, ax_struct_sig, window_id, recipient_sig)` comparison rule as step start.
pub(super) fn refresh_scene_before_commit(
    rt: &DoudiveRuntime,
    live_ax: &Arc<AxEngine>,
    frames: &FrameHub,
    fallback_pid: Option<i32>,
) -> (Option<i32>, Option<u32>) {
    if let Some(ov) = rt.test_scene_override.lock().as_ref() {
        let ax_override = rt.test_ax_override.lock().clone();
        let ax_sig = compute_ax_struct_signature(ax_override.as_deref());
        let recip = ov
            .recipient_sig
            .clone()
            .or_else(|| extract_recipient_sig(ax_override.as_deref()));
        let web_msg = ov.web_messaging || detect_web_messaging(ax_override.as_deref());
        rt.task_ledger
            .observe_scene_identity(&crate::task_ledger::SceneIdentity {
                front_pid: ov.front_pid,
                front_bundle: ov.front_bundle.clone(),
                window_id: ov.window_id,
                window_sig: ov.window_sig,
                ax_struct_sig: ax_sig,
                recipient_sig: recip,
                web_messaging: web_msg,
                focus_ambiguous: ov.focus_ambiguous,
                focused_editable_value: ov
                    .focused_editable_value
                    .clone()
                    .or_else(|| extract_focused_editable_value(ax_override.as_deref())),
            });
        return (ov.front_pid, ov.window_id);
    }
    if cfg!(test) {
        if let Some(ax_override) = rt.test_ax_override.lock().clone() {
            let pid_now = Some(ax_override.app_pid)
                .filter(|p| *p > 0)
                .or(fallback_pid);
            let base_sig = compute_base_window_signature(pid_now, None);
            let ax_sig = compute_ax_struct_signature(Some(&ax_override));
            rt.task_ledger
                .observe_scene_identity(&crate::task_ledger::SceneIdentity {
                    front_pid: pid_now,
                    front_bundle: None,
                    window_id: None,
                    window_sig: base_sig,
                    ax_struct_sig: ax_sig,
                    recipient_sig: extract_recipient_sig(Some(&ax_override)),
                    web_messaging: detect_web_messaging(Some(&ax_override)),
                    focus_ambiguous: false,
                    focused_editable_value: extract_focused_editable_value(Some(&ax_override)),
                });
            return (pid_now, None);
        }
        return (fallback_pid, None);
    }
    let own_pid = std::process::id() as i32;
    let front = bridge::frontmost_app_info();
    let pid_now = front.as_ref().map(|(p, _)| *p);
    let b_now = bridge::frontmost_bundle_id();
    let wid_now = bridge::frontmost_window_id();
    let base_sig = compute_base_window_signature(pid_now, b_now.as_deref());
    let fresh_ax = front
        .as_ref()
        .filter(|(pid, _)| *pid != own_pid)
        .and_then(|(pid, app)| {
            let geom = frames.latest().map(|f| f.geometry)?;
            Some(live_ax.capture_frontmost_bounded(
                Some(*pid),
                Some(app),
                geom,
                128,
                LIVE_AX_BUDGET_MS,
            ))
        });
    let ax_sig = compute_ax_struct_signature(fresh_ax.as_ref());
    rt.task_ledger
        .observe_scene_identity(&crate::task_ledger::SceneIdentity {
            front_pid: pid_now,
            front_bundle: b_now,
            window_id: wid_now,
            window_sig: base_sig,
            ax_struct_sig: ax_sig,
            recipient_sig: extract_recipient_sig(fresh_ax.as_ref()),
            web_messaging: detect_web_messaging(fresh_ax.as_ref()),
            focus_ambiguous: pid_now.is_none(),
            focused_editable_value: extract_focused_editable_value(fresh_ax.as_ref()),
        });
    (pid_now, wid_now)
}

/// Classifies the currently focused AX control so messaging apps permit pressing Return ONLY inside
/// a verified `AXSearchField` (or single-line `AXTextField` explicitly labelled search/filter),
/// NEVER relaxing `AXTextArea` or arbitrary message composers (R2).
pub(crate) fn classify_focused_input(
    ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
) -> crate::task_ledger::FocusedInputKind {
    use crate::task_ledger::FocusedInputKind;
    let Some(ax) = ax_snap else {
        return FocusedInputKind::Unknown;
    };
    let Some(el) = ax.elements.iter().find(|e| e.focused) else {
        return FocusedInputKind::Unknown;
    };
    if el.role == "AXSearchField" {
        return FocusedInputKind::SearchBox;
    }
    let title_lower = el.title.to_ascii_lowercase();
    let is_single_line_search_field = el.role == "AXTextField"
        && (title_lower.contains("搜索")
            || title_lower.contains("查找")
            || title_lower.contains("search")
            || title_lower.contains("filter"));
    if is_single_line_search_field {
        return FocusedInputKind::SearchBox;
    }
    if matches!(
        el.role.as_str(),
        "AXTextArea" | "AXTextField" | "AXComboBox" | "AXWebArea"
    ) {
        return FocusedInputKind::MessageBox;
    }
    FocusedInputKind::Other
}

/// Parses and applies a `present_brief` tool payload into Rust's `TaskLedger` full snapshot and
/// pushes it to the native AppKit brief canvas. Never allows the model to forge verified ticks!
pub(crate) fn apply_present_brief_json(
    rt: &DoudiveRuntime,
    payload_json: &str,
    front_bundle: Option<String>,
) -> Result<String> {
    apply_observed_brief(rt, payload_json, front_bundle, None, None)
}

pub(super) fn apply_observed_brief(
    rt: &DoudiveRuntime,
    payload_json: &str,
    front_bundle: Option<String>,
    ax: Option<&AxSnapshot>,
    surface: Option<&crate::task_ledger::EgressSurface>,
) -> Result<String> {
    use crate::task_ledger::{BriefProposal, BriefSection, BriefSource, ChecklistProposalItem};
    let v: serde_json::Value = serde_json::from_str(payload_json)?;
    let title = v
        .get("title")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_owned();
    let sections = v
        .get("sections")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| {
                    let heading = s
                        .get("heading")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim();
                    let body = s.get("body").and_then(|x| x.as_str()).unwrap_or("").trim();
                    (!heading.is_empty() || !body.is_empty()).then(|| BriefSection {
                        heading: heading.to_owned(),
                        body: body.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let checklist = v
        .get("checklist")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    let label = it.get("label").and_then(|x| x.as_str())?.trim();
                    if label.is_empty() {
                        return None;
                    }
                    Some(ChecklistProposalItem {
                        id: it.get("id").and_then(|x| x.as_str()).map(str::to_owned),
                        number: it.get("number").and_then(|x| x.as_u64()).map(|n| n as u32),
                        label: label.to_owned(),
                        detail: it
                            .get("detail")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_owned(),
                        doc_target: it
                            .get("doc_target")
                            .and_then(|x| x.as_str())
                            .map(str::to_owned),
                        paragraph: it
                            .get("paragraph")
                            .and_then(|x| x.as_u64())
                            .and_then(|n| (n > 0).then_some(n as usize)),
                        kind: it.get("kind").and_then(|x| x.as_str()).map(str::to_owned),
                        source_ref: it
                            .get("source_ref")
                            .and_then(|x| x.as_str())
                            .map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let sources = v
        .get("sources")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let label = s.get("label").and_then(|x| x.as_str())?.trim();
                    if label.is_empty() {
                        return None;
                    }
                    let number = s
                        .get("number")
                        .and_then(|x| x.as_u64())
                        .map(|n| n as u32)
                        .unwrap_or((i + 1) as u32);
                    let id = s
                        .get("id")
                        .and_then(|x| x.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("s{number}"));
                    let rect = s.get("rect").and_then(|r| r.as_array()).and_then(|arr| {
                        if arr.len() == 4 {
                            Some([
                                arr[0].as_f64()?,
                                arr[1].as_f64()?,
                                arr[2].as_f64()?,
                                arr[3].as_f64()?,
                            ])
                        } else {
                            None
                        }
                    });
                    Some(BriefSource {
                        anchor: None,
                        id,
                        number,
                        label: label.to_owned(),
                        kind: s
                            .get("kind")
                            .and_then(|x| x.as_str())
                            .unwrap_or("page")
                            .to_owned(),
                        rect,
                        paragraph: s
                            .get("paragraph")
                            .and_then(|x| x.as_u64())
                            .and_then(|n| (n > 0).then_some(n as usize)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let sources = crate::brief_sources::verified(rt, sources, ax, surface);
    let prop = BriefProposal {
        title,
        sections,
        checklist,
        sources,
        status_note: v
            .get("status_note")
            .and_then(|x| x.as_str())
            .map(str::to_owned),
        font_scale: v
            .get("font_scale")
            .and_then(|x| x.as_f64())
            .map(|f| f as f32),
        theme: v.get("theme").and_then(|x| x.as_str()).map(str::to_owned),
        anchor: v.get("anchor").and_then(|x| x.as_str()).map(str::to_owned),
        style_only: v
            .get("style_only")
            .and_then(|x| x.as_bool())
            .unwrap_or(false),
        bound_bundle_id: front_bundle,
    };
    let snap = rt.task_ledger.apply_brief_proposal(prop);
    rt.push_brief_snapshot(&snap);
    Ok(format!(
        "Presented persistent brief on screen (brief_id={}, display_rev={}, list_rev={}, items={}).",
        snap.brief_id,
        snap.display_rev,
        snap.list_rev,
        snap.checklist.len()
    ))
}

/// Wait for the exact brief revision mounted by the main queue. Unit tests drive
/// the same state transitions with an in-process native view substitute.
pub(super) async fn acknowledge_panel(exec: &Execution, ids: (u64, u64, u64)) -> bool {
    let Some(panel) = exec.task_ledger.current_brief() else {
        return false;
    };
    let until = Instant::now() + Duration::from_millis(450);
    while !cfg!(test) && !bridge::brief_mounted(panel.session_gen, panel.display_rev) {
        if exec.token.load(Ordering::Acquire)
            || Instant::now() >= until
            || exec.task_ledger.current_ids() != ids
        {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(8)).await;
    }
    exec.task_ledger.acknowledge_brief(ids, panel.display_rev)
}

pub(super) async fn present_answer_panel(
    exec: &Execution,
    ids: (u64, u64, u64),
    text: &str,
    bundle: Option<String>,
) -> bool {
    if exec.task_ledger.current_ids() != ids
        || exec.task_ledger.is_speech_frozen()
        || exec.token.load(Ordering::Acquire)
        || exec.task_ledger.is_paused()
    {
        return false;
    }
    let snapshot = exec
        .task_ledger
        .apply_brief_proposal(crate::presentation::answer_panel(text, bundle));
    exec.push_brief_snapshot(&snapshot) && acknowledge_panel(exec, ids).await
}

/// Applies an `ask_user` tool invocation, recording the pending question in `TaskLedger`,
/// transitioning the task into `AwaitingAnswer` (NEVER `Done`), and refreshing the brief.
pub(crate) fn apply_ask_user_json(
    rt: &DoudiveRuntime,
    kind: &str,
    question: &str,
    options_json: &str,
) -> String {
    use crate::task_ledger::QuestionOption;
    let options: Vec<QuestionOption> = serde_json::from_str::<Vec<serde_json::Value>>(options_json)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(i, o)| {
            let label = o.get("label").and_then(|x| x.as_str())?.trim().to_owned();
            if label.is_empty() {
                return None;
            }
            let id = o
                .get("id")
                .and_then(|x| x.as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("opt_{}", i + 1));
            let value = o.get("value").and_then(|x| x.as_str()).map(str::to_owned);
            Some(QuestionOption { id, label, value })
        })
        .collect();
    let (pq, snap) = rt
        .task_ledger
        .record_ask_user(kind.to_owned(), question.to_owned(), options);
    rt.push_brief_snapshot(&snap);
    bridge::set_status(PillStatusCode::Confirming, "Paused · 需要确认");
    format!(
        "Paused task and awaiting user answer (question_id={}, kind={}).",
        pq.question_id, pq.kind
    )
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use crate::orchestrator::TestSceneOverride;
    use crate::task_ledger::ShareScopeMode;

    fn pixels(rt: &DoudiveRuntime) {
        rt.frames
            .push_bgra(32, 32, 128, Default::default(), vec![72; 32 * 128]);
    }

    fn setup() -> (Execution, u64) {
        let rt = DoudiveRuntime::for_isolated_test(
            tokio::runtime::Handle::current(),
            "http://127.0.0.1:1/v1",
            Default::default(),
        );
        *rt.test_scene_override.lock() = Some(TestSceneOverride {
            front_pid: Some(13),
            window_id: Some(1),
            front_bundle: Some("test.browser".into()),
            ..Default::default()
        });
        pixels(&rt);
        let (task, _) = rt.task_ledger.begin_task("打开合成页面");
        (Execution::for_isolated_test(rt), task)
    }

    fn switch(rt: &DoudiveRuntime) -> ReadSurface {
        let view = ReadSurface::capture(rt, Some(Default::default()), rt.task_ledger.share_epoch());
        let mut scene = rt.test_scene_override.lock();
        let window = &mut scene.as_mut().unwrap().window_id;
        *window = window.map(|n| n + 1);
        view
    }

    #[tokio::test]
    async fn handoff_drift_needs_new_pixels_and_has_a_retry_bound() {
        let (exec, task) = setup();
        let mut retry = SceneRefresh::default();
        for count in 1..=3 {
            let view = switch(&exec);
            assert!(
                view.validate(&exec).is_err(),
                "fixed read cannot switch its subject"
            );
            let check = retry.check(
                &exec,
                &view,
                task,
                exec.interrupt.takeover_epoch(),
                false,
                "handoff",
            );
            let (out, _) = tokio::join!(biased; check, async {
                tokio::task::yield_now().await;
                pixels(&exec);
            });
            if count < 3 {
                assert_eq!(out.unwrap(), Observation::Recapture);
                assert!(!exec.task_ledger.is_paused());
            } else {
                assert_eq!(out.unwrap(), Observation::End);
                assert!(exec.task_ledger.is_paused());
            }
        }
        assert_eq!(retry.attempts, 2);
    }

    #[tokio::test]
    async fn retry_keeps_the_pre_frame_identity_and_original_grant() {
        for fault in ["window", "share", "takeover"] {
            let (exec, task) = setup();
            let mut retry = SceneRefresh::default();
            let view = switch(&exec);
            let check = retry.check(
                &exec,
                &view,
                task,
                exec.interrupt.takeover_epoch(),
                false,
                "capture",
            );
            let (result, _) = tokio::join!(biased; check, async { pixels(&exec); });
            assert_eq!(result.unwrap(), Observation::Recapture);
            match fault {
                "window" => {
                    switch(&exec);
                }
                "share" => {
                    exec.task_ledger.revoke_screen_share();
                    exec.task_ledger
                        .grant_screen_share(ShareScopeMode::FullDisplay(0));
                }
                _ => exec.interrupt.invalidate_input(),
            }
            let next = retry.begin(&exec, exec.task_ledger.share_epoch());
            match fault {
                "window" => assert_eq!(
                    next.unwrap().unwrap().drift(&exec).unwrap(),
                    Some(SceneDrift::Window)
                ),
                "share" => assert!(next.err().unwrap().to_string().contains("EGRESS_BLOCKED")),
                _ => assert!(next.err().unwrap().to_string().contains("HUMAN_TAKEOVER")),
            }
        }
    }

    #[tokio::test]
    async fn idle_notices_never_refresh_rejected_pixels() {
        let (exec, task) = setup();
        let mut retry = SceneRefresh::default();
        let view = switch(&exec);
        let check = retry.check(
            &exec,
            &view,
            task,
            exec.interrupt.takeover_epoch(),
            false,
            "capture",
        );
        let (out, _) = tokio::join!(biased; check, async { exec.frames.confirm_unchanged(); });
        assert_eq!(out.unwrap(), Observation::End);
        assert!(exec.task_ledger.is_paused());
        assert_eq!(retry.attempts, 0);
    }

    #[tokio::test]
    async fn drift_cannot_hide_permission_failures_or_override_a_stop_or_handoff() {
        for fault in [
            "regrant",
            "sensitive",
            "permission",
            "unknown",
            "bound",
            "stop",
            "keyboard",
            "pinned",
            "successor",
        ] {
            let (exec, task) = setup();
            let mut retry = SceneRefresh::default();
            let view = switch(&exec);
            let check = retry.check(
                &exec,
                &view,
                task,
                exec.interrupt.takeover_epoch(),
                fault == "pinned",
                "handoff",
            );
            let (out, _) = tokio::join!(biased; check, async {
                match fault {
                    "stop" => exec.task_ledger.trigger_hard_stop(),
                    "successor" => {exec.task_ledger.begin_task("独立任务");}
                    "regrant" => {
                        exec.task_ledger.revoke_screen_share();
                        exec.task_ledger.grant_screen_share(ShareScopeMode::FullDisplay(0));
                    }
                    "sensitive" => exec.test_scene_override.lock().as_mut().unwrap().screen_has_sensitive_window=true,
                    "permission" => exec.test_scene_override.lock().as_mut().unwrap().screen_permission_denied=true,
                    "unknown" => exec.test_scene_override.lock().as_mut().unwrap().focus_ambiguous=true,
                    "bound" => {exec.task_ledger.grant_screen_share(ShareScopeMode::BoundWindow {pid:13,window_id:1});}
                    "keyboard" => exec.interrupt.record_human_takeover(doudive_macos_sys::InterruptReason::HumanKeyPress),
                    "pinned" => {}
                    _=> unreachable!()
                }
                pixels(&exec);
            });
            match fault {
                "stop" | "successor" => {
                    assert_eq!(out.unwrap(), Observation::End);
                    assert!(!exec.task_ledger.is_paused());
                }
                "keyboard" | "pinned" => {
                    assert_eq!(out.unwrap(), Observation::End);
                    assert!(exec.task_ledger.is_paused());
                }
                _ => assert!(
                    out.unwrap_err().to_string().contains("EGRESS_BLOCKED"),
                    "{fault}"
                ),
            }
            assert_eq!(retry.attempts, 0, "{fault}");
        }
    }
}
