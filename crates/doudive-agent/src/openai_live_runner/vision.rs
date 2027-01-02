//! Live desktop snapshot capture, Volcengine/OpenAI vision detail profiles, screen-change
//! receipts, click oscillation history, and capability-scoped tool schemas.

use super::*;

mod press;
pub(super) use press::{bind_press, PressRetries};

#[derive(Clone)]
pub(super) struct LiveSnapshot {
    pub(super) geometry: doudive_vision::DisplayGeometry,
    pub(super) seq: u64,
    pub(super) luma_sig: Vec<u8>,
    pub(super) jpeg: Arc<Vec<u8>>,
    pub(super) ax_text: Option<String>,
    pub(super) ax_snap: Option<Arc<AxSnapshot>>,
    pub(super) focus_crop: Option<(Arc<Vec<u8>>, String)>,
    pub(super) is_zero_ax_visual: bool,
}

/// Elevates `ModelSpeed::Fastest` (`reasoning: "none"` on `gpt-6.1-terra`) to `ModelSpeed::Default`
/// (`reasoning: "low"`) only when recovering from repeated/oscillating actions or inspecting a
/// manual zoom crop. Normal first-pass zero-AX canvas/browser clicks stay on `Fastest` so Terra
/// maintains ~800ms latency with 0–1px visual grounding (Astra always clamps to `"low"` in Ark).
pub(super) fn effective_flagship_speed(
    configured: ModelSpeed,
    _is_zero_ax_visual: bool,
    _has_focus_crop: bool,
    has_manual_zoom: bool,
    is_oscillating: bool,
) -> ModelSpeed {
    if configured == ModelSpeed::Fastest && (has_manual_zoom || is_oscillating) {
        ModelSpeed::Default
    } else {
        configured
    }
}

/// Detects consecutive duplicates (`A, A`), 2-step / 3-step cycles (`A, B, A, B` or
/// `A, B, C, A, B, C`), or multi-step navigation loops where the same click/fill target repeats
/// after an intermediate click (like a Back button) also repeated within the recent window.
pub(super) fn is_action_oscillating(recent: &VecDeque<String>) -> bool {
    let n = recent.len();
    if n >= 2 && recent[n - 1] == recent[n - 2] {
        return true;
    }
    if n >= 4 && recent[n - 1] == recent[n - 3] && recent[n - 2] == recent[n - 4] {
        return true;
    }
    if n >= 6
        && recent[n - 1] == recent[n - 4]
        && recent[n - 2] == recent[n - 5]
        && recent[n - 3] == recent[n - 6]
    {
        return true;
    }
    // Catch longer scroll-interleaved navigation loops (e.g. `Click Card A -> Back -> Click Card B
    // -> Back -> Click Card A`): if the latest click/fill target already appeared earlier in the
    // window AND either appeared >= 2 prior times OR another action between the two visits also
    // repeated, trigger oscillation recovery immediately.
    if n >= 5 {
        let last = &recent[n - 1];
        if last.starts_with("click:") || last.starts_with("modclick:") || last.starts_with("fill:")
        {
            let prior_indices: Vec<usize> = (0..n - 1).filter(|&i| &recent[i] == last).collect();
            if prior_indices.len() >= 2 {
                return true;
            }
            if let Some(&prev_idx) = prior_indices.last() {
                for i in (prev_idx + 1)..(n - 1) {
                    if recent
                        .iter()
                        .enumerate()
                        .any(|(j, k)| j != i && k == &recent[i])
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Repetition of a Finder *route* is different from the ordinary repeated
/// click heuristic: Back is often a keyboard shortcut. Remember only
/// successful navigation, the window and a short, in-memory luma signature.
#[derive(Default)]
pub(crate) struct FolderHistory(VecDeque<FolderStep>);

#[derive(PartialEq, Eq)]
enum FolderKey {
    Click(i32, i32),
    Double(i32, i32),
    Shortcut(String),
}

pub(crate) struct FolderStep {
    // Task revision, process, window and display identify the route.
    scope: (u64, i32, u32, u32),
    key: FolderKey,
    luma: Vec<u8>,
}

impl FolderStep {
    pub(crate) fn navigation(
        goal: &str,
        bundle: Option<&str>,
        scope: (u64, i32, u32, u32),
        action: &AgentAction,
        luma: &[u8],
    ) -> Option<Self> {
        if !bundle.is_some_and(|b| b.eq_ignore_ascii_case("com.apple.finder"))
            || luma.is_empty()
            || scope.1 <= 0
            || scope.2 == 0
            || ![
                "只浏览",
                "仅浏览",
                "只查看",
                "仅查看",
                "停在",
                "不要进入",
                "不要打开子",
                "别进入",
                "不要点开",
            ]
            .iter()
            .any(|p| goal.contains(p))
            || [
                "依次", "分别", "重复", "反复", "连续", "多次", "循环", "来回", "比较", "对比",
                "遍历", "每个", "逐个", "逐一",
            ]
            .iter()
            .any(|p| goal.contains(p))
        {
            return None;
        }
        let grid = |s: f64| (s / 6.).round() as i32;
        let key = match action {
            AgentAction::Click { x, y, .. } => FolderKey::Click(grid(*x), grid(*y)),
            AgentAction::DoubleClick { x, y, .. } => FolderKey::Double(grid(*x), grid(*y)),
            AgentAction::Hotkey { keys, .. } => {
                let k = doudive_macos_sys::input::normalize_macos_hotkey(keys, bundle);
                if !matches!(
                    k.as_str(),
                    "cmd ["
                        | "cmd ]"
                        | "cmd up"
                        | "cmd down"
                        | "cmd shift o"
                        | "shift cmd o"
                        | "cmd leftbracket"
                        | "cmd rightbracket"
                ) {
                    return None;
                }
                FolderKey::Shortcut(k)
            }
            _ => return None,
        };
        Some(Self {
            scope,
            key,
            luma: luma.to_vec(),
        })
    }

    fn same(&self, other: &Self) -> bool {
        if self.key != other.key || self.scope != other.scope {
            return false;
        }
        let (global, tile) = luma_change_metrics(&self.luma, &other.luma);
        !is_significant_change(global, tile)
    }
}

impl FolderHistory {
    // Require two complete passes before blocking a third attempt.
    pub(crate) fn repeats(&self, next: &FolderStep) -> bool {
        let n = self.0.len();
        (1..=3).any(|len| {
            n >= 2 * len
                && next.same(&self.0[n - len])
                && (n - len..n).all(|i| self.0[i].same(&self.0[i - len]))
        })
    }
    pub(crate) fn record(&mut self, step: Option<FolderStep>) {
        if let Some(step) = step {
            if self.0.len() >= 6 {
                self.0.pop_front();
            }
            self.0.push_back(step);
        } else {
            self.0.clear();
        }
    }
}

/// A model can describe the same control several ways. Look for a return
/// to the same point *and* screen in the same application. Keep at most six
/// local luma signatures. Never persist the frames or compare key presses.
#[derive(Default)]
pub(super) struct ClickHistory(pub(super) VecDeque<ClickVisit>);

pub(super) struct ClickVisit {
    pub(super) pid: i32,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) luma: Vec<u8>,
}

impl ClickHistory {
    pub(super) fn visit(
        action: &AgentAction,
        pid: Option<i32>,
        view: Option<&LiveSnapshot>,
    ) -> Option<ClickVisit> {
        let (AgentAction::Click { x, y, .. } | AgentAction::DoubleClick { x, y, .. }) = action
        else {
            return None;
        };
        let view = view?;
        if view.luma_sig.is_empty() {
            return None;
        }
        // The caller has already bound the proposal to this exact position.
        Some(ClickVisit {
            pid: pid?,
            x: *x,
            y: *y,
            luma: view.luma_sig.clone(),
        })
    }

    pub(super) fn matches(a: &ClickVisit, b: &ClickVisit) -> bool {
        if a.pid != b.pid || (a.x - b.x).hypot(a.y - b.y) > 5.0 {
            return false;
        }
        let (g, t) = luma_change_metrics(&a.luma, &b.luma);
        !is_significant_change(g, t)
    }

    pub(super) fn needs_confirmation(&self, visit: &ClickVisit) -> bool {
        self.0
            .iter()
            .filter(|old| Self::matches(old, visit))
            .nth(1)
            .is_some()
    }

    pub(super) fn revisited(&self) -> bool {
        let mut it = self.0.iter().rev();
        it.next()
            .is_some_and(|last| it.any(|old| Self::matches(old, last)))
    }

    pub(super) fn record(&mut self, visit: Option<ClickVisit>) {
        if let Some(click) = visit {
            self.0.push_back(click);
            if self.0.len() > 6 {
                self.0.pop_front();
            }
        } else {
            self.0.clear();
        }
    }
}

/// Builds the Realtime tool list enforcing the SAME `TurnCapability` boundaries as the flagship
/// Responses loop (`ReadOnlyPage`, `InspectOnly`, `GuideOnly`, `ExecuteAuthorized`), and omitting
/// `gui_form` when `AX_TREE` snapshots are disabled.
pub(crate) fn realtime_tools_schema_for_capability(
    mode: OperatingMode,
    capability: crate::task_ledger::TurnCapability,
    enable_ax: bool,
    auto_memory: bool,
) -> Vec<serde_json::Value> {
    use crate::task_ledger::TurnCapability;
    let effective_mode = if matches!(capability, TurnCapability::GuideOnly) {
        OperatingMode::Guide
    } else {
        mode
    };
    let mut tools = skydive_tools_schema(effective_mode);
    if !enable_ax {
        tools.retain(|t| t["name"].as_str() != Some("gui_form"));
    }
    match capability {
        TurnCapability::ReadOnlyPage | TurnCapability::GuideOnly => {
            tools.retain(|t| {
                matches!(
                    t["name"].as_str(),
                    Some(
                        "present_brief"
                            | "ask_user"
                            | "done"
                            | "gui_zoom"
                            | "annotate_callout"
                            | "annotate_circle"
                            | "annotate_box"
                            | "annotate_arrow"
                            | "annotate_note"
                            | "annotate_badge"
                            | "set_overlay_theme"
                            | "clear_annotations"
                    )
                )
            });
        }
        TurnCapability::InspectOnly => {
            tools.retain(|t| {
                matches!(
                    t["name"].as_str(),
                    Some(
                        "present_brief"
                            | "ask_user"
                            | "done"
                            | "gui_zoom"
                            | "gui_word_doc"
                            | "gui_open_app"
                            | "gui_scroll"
                            | "gui_wait"
                            | "annotate_callout"
                            | "annotate_circle"
                            | "annotate_box"
                            | "annotate_arrow"
                            | "annotate_note"
                            | "annotate_badge"
                            | "set_overlay_theme"
                            | "clear_annotations"
                    )
                )
            });
            for tool in &mut tools {
                if tool["name"].as_str() == Some("gui_word_doc") {
                    if let Some(props) = tool
                        .get_mut("parameters")
                        .and_then(|p| p.get_mut("properties"))
                        .and_then(|p| p.as_object_mut())
                    {
                        if let Some(act) = props.get_mut("action").and_then(|a| a.as_object_mut()) {
                            act.insert("enum".into(), serde_json::json!(["inspect"]));
                        }
                        props.remove("edits");
                    }
                }
            }
        }
        TurnCapability::ExecuteAuthorized => {
            if auto_memory {
                tools.push(doudive_ark::tools::memory_tool_schema());
            }
        }
    }
    tools
}

/// Builds the Realtime tool list for full `ExecuteAuthorized` sessions (backwards-compatible wrapper).
pub(crate) fn realtime_tools_schema(
    mode: OperatingMode,
    enable_ax: bool,
    auto_memory: bool,
) -> Vec<serde_json::Value> {
    realtime_tools_schema_for_capability(
        mode,
        crate::task_ledger::TurnCapability::ExecuteAuthorized,
        enable_ax,
        auto_memory,
    )
}

/// Action-graded post-step settle profile `(min_wait_ms, quiet_ms, max_wait_ms)` so fast
/// in-place typing/hotkeys never waste time waiting while app switches, URL loads, native menu
/// triggers, and iPhone Mirroring slide transitions always settle before the next frame capture.
#[inline]
pub(super) fn settle_profile_for_step(
    is_mirror_front: bool,
    is_canvas_or_zero_ax: bool,
    had_navigation: bool,
    had_click_or_submit: bool,
) -> (u64, u64, u64) {
    if is_mirror_front {
        (120, 160, 850)
    } else if is_canvas_or_zero_ax {
        if had_navigation {
            (80, 130, 650)
        } else {
            (60, 110, 560)
        }
    } else if had_navigation {
        (60, 90, 450)
    } else if had_click_or_submit {
        (24, 50, 220)
    } else {
        (16, 32, 100)
    }
}

/// Filters noisy volatile text (clocks, timestamps, percentages, pure numbers) out of
/// `ScreenReceipt` diffs so every token in the receipt carries real UI state transition signal.
pub(super) fn is_volatile_receipt_text(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return true;
    }
    let mut has_non_volatile = false;
    for ch in s.chars() {
        if ch.is_ascii_digit()
            || matches!(
                ch,
                ':' | '/'
                    | '-'
                    | '.'
                    | ','
                    | '%'
                    | ' '
                    | 's'
                    | 'S'
                    | 'm'
                    | 'M'
                    | 'h'
                    | 'H'
                    | '秒'
                    | '分'
                    | '时'
            )
        {
            continue;
        }
        has_non_volatile = true;
        break;
    }
    !has_non_volatile
}

pub(super) fn receipt_element_tag(el: &doudive_macos_sys::ReadableElement) -> Option<String> {
    let title = el.title.trim();
    if title.is_empty() || is_volatile_receipt_text(title) {
        return None;
    }
    Some(clip(title, 26))
}

/// Pure in-memory `ScreenReceipt` comparing Step `N-1` vs Step `N` (zero threads, zero OS calls,
/// <0.2ms) so models immediately see whether their previous action switched windows/pages, opened
/// new controls/messages, changed values, or produced zero visible effect.
pub(super) fn build_screen_receipt(
    prev_ax: Option<&doudive_macos_sys::AxSnapshot>,
    curr_ax: Option<&doudive_macos_sys::AxSnapshot>,
    prev_luma: &[u8],
    curr_luma: &[u8],
) -> Option<String> {
    if prev_ax.is_none() && prev_luma.is_empty() {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    let mut had_meaningful_change = false;

    if let (Some(prev), Some(curr)) = (prev_ax, curr_ax) {
        if !prev.app_name.is_empty()
            && !curr.app_name.is_empty()
            && !prev.app_name.eq_ignore_ascii_case(&curr.app_name)
        {
            segments.push(format!("应用切换: {} → {}", prev.app_name, curr.app_name));
            had_meaningful_change = true;
        } else {
            let prev_web = prev
                .web
                .as_ref()
                .map(|w| w.title.trim())
                .filter(|t| !t.is_empty());
            let curr_web = curr
                .web
                .as_ref()
                .map(|w| w.title.trim())
                .filter(|t| !t.is_empty());
            if prev_web != curr_web {
                if let (Some(a), Some(b)) = (prev_web, curr_web) {
                    segments.push(format!("页面切换: {} → {}", clip(a, 24), clip(b, 24)));
                    had_meaningful_change = true;
                }
            }
        }

        if prev.elements.len() > 2 && curr.elements.len() > 2 {
            use std::collections::{HashMap, HashSet};
            let mut prev_keys: HashSet<(String, String)> = HashSet::new();
            let mut prev_states: HashMap<(String, String), (String, Option<bool>)> = HashMap::new();
            for el in &prev.elements {
                if let Some(tag) = receipt_element_tag(el) {
                    let key = (el.role.clone(), tag);
                    prev_keys.insert(key.clone());
                    if el.role != "AXSecureTextField" {
                        prev_states
                            .entry(key)
                            .or_insert_with(|| (clip(el.value.trim(), 18), el.checked));
                    }
                }
            }

            let mut curr_keys: HashSet<(String, String)> = HashSet::new();
            let mut appeared: Vec<String> = Vec::new();
            let mut changed: Vec<String> = Vec::new();
            let mut seen_appeared: HashSet<String> = HashSet::new();
            let mut seen_changed: HashSet<String> = HashSet::new();

            for el in &curr.elements {
                let Some(tag) = receipt_element_tag(el) else {
                    continue;
                };
                let key = (el.role.clone(), tag.clone());
                curr_keys.insert(key.clone());
                if !prev_keys.contains(&key) {
                    if appeared.len() < 6 && seen_appeared.insert(tag.clone()) {
                        let interactive = !matches!(
                            el.role.as_str(),
                            "AXStaticText" | "AXHeading" | "AXGroup" | "AXImage"
                        );
                        if interactive && !el.id.is_empty() {
                            appeared.push(format!("{} {}", el.id, tag));
                        } else {
                            appeared.push(tag);
                        }
                    }
                } else if el.role != "AXSecureTextField" && changed.len() < 3 {
                    if let Some((old_val, old_chk)) = prev_states.get(&key) {
                        let new_val = clip(el.value.trim(), 18);
                        if el.checked != *old_chk {
                            if let Some(chk) = el.checked {
                                if seen_changed.insert(tag.clone()) {
                                    changed.push(format!(
                                        "{} {}",
                                        tag,
                                        if chk { "已选" } else { "未选" }
                                    ));
                                }
                            }
                        } else if new_val != *old_val
                            && !(is_volatile_receipt_text(old_val)
                                && is_volatile_receipt_text(&new_val))
                            && seen_changed.insert(tag.clone())
                        {
                            let shown = if new_val.is_empty() {
                                "已清空".to_owned()
                            } else {
                                format!("「{new_val}」")
                            };
                            changed.push(format!("{tag}→{shown}"));
                        }
                    }
                }
            }

            let mut gone: Vec<String> = Vec::new();
            let mut seen_gone: HashSet<String> = HashSet::new();
            for el in &prev.elements {
                let Some(tag) = receipt_element_tag(el) else {
                    continue;
                };
                let key = (el.role.clone(), tag.clone());
                if !curr_keys.contains(&key) && gone.len() < 4 && seen_gone.insert(tag.clone()) {
                    gone.push(tag);
                }
            }

            if !appeared.is_empty() {
                segments.push(format!("新增: {}", appeared.join("、")));
                had_meaningful_change = true;
            }
            if !changed.is_empty() {
                segments.push(format!("状态更新: {}", changed.join("、")));
                had_meaningful_change = true;
            }
            if !gone.is_empty() {
                segments.push(format!("消失: {}", gone.join("、")));
                had_meaningful_change = true;
            }
        }
    }

    if !had_meaningful_change {
        if let Some(region) = doudive_vision::watch_content_change(prev_luma, curr_luma) {
            segments.push(format!("检测到{region}"));
        } else if !prev_luma.is_empty() && !curr_luma.is_empty() {
            segments.push(
                "画面与控件无明显变化（若上步操作预期应有响应，请核对焦点、坐标或改用原生菜单快捷键）"
                    .to_owned(),
            );
        }
    }

    if segments.is_empty() {
        None
    } else {
        Some(format!("[上步画面变更回执] {}", segments.join("；")))
    }
}

#[derive(Debug)]
pub(super) enum WatchScreenOutcome {
    Triggered {
        region: &'static str,
        elapsed_ms: u64,
        coalesced_ms: u64,
    },
    TimedOut {
        elapsed_secs: u64,
    },
    VoiceInterrupt(NativeAudioPacket),
    TextInterrupt(String),
    Cancelled,
    CaptureStopped,
}

/// Zero-token event-driven screen watcher powered by `FrameHub::newer_than` +
/// `doudive_vision::watch_content_change`:
/// - Consumes 0 API tokens & near-0 CPU while idle (wakes only on new ScreenCaptureKit frames).
/// - Ignores top 4% menu bar/clock ticks & blinking 2px text carets.
/// - Coalesces consecutive burst updates (e.g. someone sending 2 chat lines in a row) for
///   `settle_ms` (capped at `min(settle_ms * 2, 4000ms)`) before waking the model.
/// - Immediately yields on voice audio (`audio_inbox`), text (`inbox`), pause/cancel (`changes`),
///   or hard stop (`token`).
#[allow(clippy::too_many_arguments)]
pub(super) async fn watch_screen_until_change(
    frames: &FrameHub,
    token: &AtomicBool,
    changes: &mut tokio::sync::watch::Receiver<()>,
    is_stopped: impl Fn() -> bool,
    audio_inbox: &mut mpsc::UnboundedReceiver<NativeAudioPacket>,
    audio_inbox_open: &mut bool,
    inbox: &mut mpsc::UnboundedReceiver<String>,
    inbox_open: &mut bool,
    baseline_sig: &[u8],
    start_seq: u64,
    timeout_sec: u64,
    settle_ms: u64,
) -> WatchScreenOutcome {
    let watch_start = Instant::now();
    let watch_deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_sec);
    let max_coalesce = Duration::from_millis((settle_ms.saturating_mul(2)).min(4_000));
    let mut last_seq = start_seq;
    let mut first_change_region: Option<&'static str> = None;
    let mut first_change_at: Option<tokio::time::Instant> = None;
    let mut settle_deadline: Option<tokio::time::Instant> = None;
    let mut prev_changed_sig = baseline_sig.to_vec();

    loop {
        if token.load(Ordering::Acquire) || is_stopped() {
            return WatchScreenOutcome::Cancelled;
        }
        tokio::select! {
            biased;
            _ = changes.changed() => {
                if token.load(Ordering::Acquire) || is_stopped() {
                    return WatchScreenOutcome::Cancelled;
                }
            }
            a = audio_inbox.recv(), if *audio_inbox_open => {
                match a {
                    Some(pkt) => return WatchScreenOutcome::VoiceInterrupt(pkt),
                    None => *audio_inbox_open = false,
                }
            }
            m = inbox.recv(), if *inbox_open => {
                match m {
                    Some(txt) => return WatchScreenOutcome::TextInterrupt(txt),
                    None => *inbox_open = false,
                }
            }
            _ = async {
                if let Some(sd) = settle_deadline {
                    tokio::time::sleep_until(sd).await;
                }
            }, if settle_deadline.is_some() => {
                let region = first_change_region.unwrap_or("画面内容变化");
                let coalesced_ms = first_change_at
                    .map(|t| t.elapsed().as_millis() as u64)
                    .unwrap_or(settle_ms);
                return WatchScreenOutcome::Triggered {
                    region,
                    elapsed_ms: watch_start.elapsed().as_millis() as u64,
                    coalesced_ms,
                };
            }
            _ = tokio::time::sleep_until(watch_deadline) => {
                return WatchScreenOutcome::TimedOut {
                    elapsed_secs: watch_start.elapsed().as_secs().max(1),
                };
            }
            frame_opt = frames.newer_than(last_seq) => {
                let Some(frame) = frame_opt else {
                    return WatchScreenOutcome::CaptureStopped;
                };
                last_seq = frame.seq;
                if first_change_region.is_none() {
                    if let Some(region) = doudive_vision::watch_content_change(baseline_sig, &frame.luma_sig) {
                        first_change_region = Some(region);
                        let now_t = tokio::time::Instant::now();
                        first_change_at = Some(now_t);
                        prev_changed_sig = frame.luma_sig.clone();
                        settle_deadline = Some(now_t + Duration::from_millis(settle_ms));
                        bridge::append_log(&format!(
                            "[WATCH] 检测到{region}，合并等待 {settle_ms}ms 后唤醒模型..."
                        ));
                    }
                } else if doudive_vision::watch_content_change(&prev_changed_sig, &frame.luma_sig).is_some() {
                    prev_changed_sig = frame.luma_sig.clone();
                    if let Some(first_at) = first_change_at {
                        let extended = (tokio::time::Instant::now() + Duration::from_millis(settle_ms))
                            .min(first_at + max_coalesce);
                        settle_deadline = Some(extended);
                    }
                }
            }
        }
    }
}

pub(super) fn content_fingerprint(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub(super) fn action_history_label(action: &AgentAction) -> String {
    match action {
        AgentAction::Wait { ms } => format!("等待 {}ms", live_wait_ms(*ms)),
        AgentAction::Click { x, y, target } => format!("点击 {target} @({x:.0},{y:.0})"),
        AgentAction::DoubleClick { x, y, target } => format!("双击 {target} @({x:.0},{y:.0})"),
        AgentAction::LongPress {
            x,
            y,
            duration_ms,
            right_button,
            target,
        } => format!(
            "{}长按 {target} ({duration_ms}ms) @({x:.0},{y:.0})",
            if *right_button { "右键" } else { "" }
        ),
        AgentAction::ModifierClick {
            x,
            y,
            modifiers,
            target,
        } => format!("{}+点击 {target} @({x:.0},{y:.0})", modifiers.join("+")),
        AgentAction::Fill {
            x,
            y,
            target,
            content,
            ..
        } => format!(
            "填写 {target}（{} 字）@({x:.0},{y:.0})",
            content.chars().count()
        ),
        other => other.short_description(),
    }
}

/// Strips ephemeral per-snapshot AX element IDs (`e2509 返回模型广场` -> `返回模型广场`)
/// so repeated clicks on the same logical control across page reloads share one stable key.
pub(super) fn normalize_oscillation_target(target: &str) -> &str {
    let trimmed = target.trim();
    if let Some(rest) = trimmed.strip_prefix('e') {
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            let after = rest[digits..].trim_start();
            if !after.is_empty() {
                return after;
            }
        }
    }
    trimmed
}

pub(super) fn action_oscillation_key(action: &AgentAction) -> String {
    match action {
        AgentAction::Click { x, y, target } => format!(
            "click:{}:{},{}",
            clip(normalize_oscillation_target(target), 16),
            (*x / 20.0).round() as i32,
            (*y / 20.0).round() as i32
        ),
        AgentAction::LongPress {
            x,
            y,
            right_button,
            target,
            ..
        } => format!(
            "longpress:{}:{}:{},{}",
            if *right_button { "r" } else { "l" },
            clip(normalize_oscillation_target(target), 16),
            (*x / 20.0).round() as i32,
            (*y / 20.0).round() as i32
        ),
        AgentAction::ModifierClick {
            x,
            y,
            modifiers,
            target,
        } => format!(
            "modclick:{}:{}:{},{}",
            modifiers.join("+"),
            clip(normalize_oscillation_target(target), 16),
            (*x / 20.0).round() as i32,
            (*y / 20.0).round() as i32
        ),
        AgentAction::Fill { x, y, target, .. } => format!(
            "fill:{}:{},{}",
            clip(normalize_oscillation_target(target), 16),
            (*x / 20.0).round() as i32,
            (*y / 20.0).round() as i32
        ),
        AgentAction::TypeText { content, .. } => format!(
            "type:{}:{:016x}",
            content.chars().count(),
            content_fingerprint(content)
        ),
        AgentAction::Hotkey { keys, .. } => format!("key:{keys}"),
        AgentAction::KeyHold { keys, hold_ms, .. } => format!("keyhold:{keys}:{hold_ms}"),
        other => other.short_description(),
    }
}

/// True when the screen differs significantly from the frame the model planned on.
pub(super) fn screen_moved(view: &LiveSnapshot, frames: &FrameHub) -> bool {
    let Some(now) = frames.latest() else {
        return false;
    };
    if now.seq == view.seq || view.luma_sig.is_empty() {
        return false;
    }
    let (global, tile) = luma_change_metrics(&view.luma_sig, &now.luma_sig);
    is_significant_change(global, tile)
}

/// Formats the user's live mouse cursor position (normalized `[0..1000]`) plus the tightest
/// hovered AX control (if any) so "Point & Ask" queries ("这个是干嘛的 / 帮我点这里") resolve cleanly.
pub(super) fn format_mouse_context(
    geom: doudive_vision::DisplayGeometry,
    mouse_logical: Option<(f64, f64)>,
    ax_snap: Option<&AxSnapshot>,
) -> Option<String> {
    let (lx, ly) = mouse_logical?;
    if lx < geom.origin_x
        || ly < geom.origin_y
        || lx > geom.origin_x + geom.logical_width
        || ly > geom.origin_y + geom.logical_height
    {
        return None;
    }
    let (mx, my) = geom.logical_to_norm(lx, ly);
    let hovered = ax_snap.and_then(|snap| {
        let mut best: Option<(&doudive_macos_sys::ReadableElement, f64)> = None;
        for el in snap
            .elements
            .iter()
            .filter(|e| !e.occluded && e.value != "[secure]" && e.role != "AXSecureTextField")
        {
            if mx >= el.x1 as f64 && mx <= el.x2 as f64 && my >= el.y1 as f64 && my <= el.y2 as f64
            {
                let area = ((el.x2 - el.x1).max(1) as f64) * ((el.y2 - el.y1).max(1) as f64);
                // Slightly prefer actionable controls over raw static text when nested.
                let weighted = if el.role == "AXStaticText" {
                    area * 1.6
                } else {
                    area
                };
                if best.is_none_or(|(_, best_w)| weighted < best_w) {
                    best = Some((el, weighted));
                }
            }
        }
        best.map(|(el, _)| el)
    });
    if let Some(el) = hovered {
        let label = if !el.title.trim().is_empty() {
            clip(el.title.trim(), 40)
        } else if !el.value.trim().is_empty() {
            clip(el.value.trim(), 40)
        } else {
            String::new()
        };
        if label.is_empty() {
            Some(format!(
                "[用户鼠标位置: ({mx:.0},{my:.0}) · 悬停控件: {} {}]",
                el.id, el.role
            ))
        } else {
            Some(format!(
                "[用户鼠标位置: ({mx:.0},{my:.0}) · 悬停控件: {} {} 「{label}」]",
                el.id, el.role
            ))
        }
    } else {
        Some(format!("[用户鼠标位置: ({mx:.0},{my:.0})]"))
    }
}

/// Captures ONE fresh RTT-adaptive desktop JPEG and bounded macOS foreground/AX tree in parallel.
pub(super) async fn capture_live_desktop_snapshot(
    frames: &FrameHub,
    live_ax: &Arc<AxEngine>,
    rtt_ms: u64,
    enable_ax: bool,
) -> Option<LiveSnapshot> {
    capture_live_desktop_snapshot_with_profile(
        frames,
        live_ax,
        AdaptiveJpegProfile::for_rtt_ms(rtt_ms),
        enable_ax,
        true,
        false,
    )
    .await
}

/// Selects the single-image capture resolution and vision detail for Volcengine Ark models.
/// Empirically verified on `doubao-seed-2-1-lite` (`ep-fast`):
/// - Attaching a 2nd cropped `focus_crop` image poisons single-image `[0..1000]` grounding by up
///   to 101px (the model outputs crop-local ratios instead of global desktop coordinates).
/// - Volcengine Doubao-Seed-2.2 `detail="high"` uses a fixed `1280` image-token grid (`5.24M px`
///   at `w*h/4096`; Seed 2.0/2.1 uses `2.26M px`), and `detail="xhigh"` unlocks up to `9.03M px`.
///   Sending undersized `1080px/q76` images forces Ark to upscale 3x-7x and blurs tiny UI controls.
/// - Always encode at crisp `2560px / q88` (matching macOS 2560px GPU capture with 0ms scale and
///   ~8ms VideoToolbox HW JPEG), keeping `detail="high"` on standard turns and escalating to
///   `detail="xhigh"` on zero-AX visual canvases, manual zoom, or oscillation recovery so pre-capture
///   encoding and post-capture `detail` can never disagree.
#[inline]
#[allow(clippy::too_many_arguments)]
pub(super) fn volcengine_vision_profile_and_detail(
    _speed: ModelSpeed,
    step: usize,
    is_zero_ax_visual: bool,
    has_manual_zoom: bool,
    oscillating: bool,
    _is_read_only_or_article: bool,
    _prev_step_changed_view: bool,
    _last_step_same_page_continuation: bool,
) -> (AdaptiveJpegProfile, &'static str) {
    // Keep full 2560p/q88 on Step 1, zero-AX visual canvases, zoom, and oscillation recovery.
    // On routine AX-backed Step 2+ continuations, encode at 1:1 logical 1440p/q82 (3.5x smaller
    // wire payload and ~3x fewer Ark vision tokens per step) to cut TTFT and context bloat.
    let need_full_res = step <= 1 || is_zero_ax_visual || has_manual_zoom || oscillating;
    let profile = if need_full_res {
        AdaptiveJpegProfile {
            max_width: 2560,
            quality: 88,
        }
    } else {
        AdaptiveJpegProfile {
            max_width: 1440,
            quality: 82,
        }
    };
    let detail = if is_zero_ax_visual || has_manual_zoom || oscillating {
        "xhigh"
    } else {
        "high"
    };
    (profile, detail)
}

/// Captures ONE fresh desktop JPEG with an explicit size/quality profile and bounded AX tree.
pub(super) async fn capture_live_desktop_snapshot_with_profile(
    frames: &FrameHub,
    live_ax: &Arc<AxEngine>,
    profile: AdaptiveJpegProfile,
    enable_ax: bool,
    include_focus_crop: bool,
    batch_candidate: bool,
) -> Option<LiveSnapshot> {
    capture_live_desktop_snapshot_with_opts(
        frames,
        live_ax,
        profile,
        enable_ax,
        include_focus_crop,
        batch_candidate,
        true,
    )
    .await
}

/// Captures ONE fresh desktop JPEG + AX snapshot; when `include_static_meta` is `false`
/// (same foreground app on an active KV-cached `previous_response_id` chain), omits redundant
/// `[运行中的应用]` and `[应用菜单与快捷键]` headers (~1,050 tokens + 45ms saved per step).
pub(super) async fn capture_live_desktop_snapshot_with_opts(
    frames: &FrameHub,
    live_ax: &Arc<AxEngine>,
    profile: AdaptiveJpegProfile,
    enable_ax: bool,
    include_focus_crop: bool,
    batch_candidate: bool,
    include_static_meta: bool,
) -> Option<LiveSnapshot> {
    let clock = Instant::now();
    let frame = match frames.latest() {
        Some(f) => f,
        None => tokio::time::timeout(Duration::from_millis(800), frames.newer_than(0))
            .await
            .ok()
            .flatten()?,
    };
    let seq = frame.seq;
    let luma_sig = frame.luma_sig.clone();
    let geom = frame.geometry;
    let frame_ms = clock.elapsed().as_millis();
    let frame_for_jpeg = frame.clone();
    let ax_engine = live_ax.clone();

    let jpeg_fut = tokio::task::spawn_blocking(move || {
        let start = Instant::now();
        let result = frame_for_jpeg.jpeg(profile.max_width, profile.quality);
        if batch_candidate {
            bridge::append_log(&format!(
                "[PERF] 网页截图编码 {}ms",
                start.elapsed().as_millis()
            ));
        }
        result
    });

    #[derive(Default)]
    struct AxCaptureMeta {
        ax_text: Option<String>,
        ax_snap: Option<Arc<AxSnapshot>>,
        front_bundle: Option<String>,
        front_name: Option<String>,
        win_rect: Option<(f64, f64, f64, f64)>,
    }

    let ax_fut = tokio::task::spawn_blocking(move || -> AxCaptureMeta {
        let at = Instant::now();
        if cfg!(test) {
            return AxCaptureMeta::default();
        }
        let own_pid = std::process::id() as i32;
        let front = bridge::frontmost_app_info();
        let front_bundle = bridge::frontmost_bundle_id();
        let win_rect = bridge::frontmost_window_rect();
        let mouse_pos = bridge::mouse_location();
        let front_name = front
            .as_ref()
            .filter(|(pid, _)| *pid != own_pid)
            .map(|(_, app)| app.clone());
        let lean = batch_candidate
            && front_bundle
                .as_deref()
                .is_some_and(crate::page_read::browser);
        let apps_line = (!lean && include_static_meta)
            .then(bridge::running_apps_summary)
            .flatten();
        let fallback_label = front_name
            .as_ref()
            .map(|app| format!("[当前前台应用: {app}]"));

        let combine = |body: Option<String>,
                       mouse_line: Option<String>,
                       menu_line: Option<String>|
         -> Option<String> {
            let mut lines: Vec<String> = Vec::with_capacity(4);
            if let Some(apps) = apps_line.as_deref() {
                if !apps.trim().is_empty() {
                    lines.push(apps.to_owned());
                }
            }
            if let Some(menu) = menu_line {
                if !menu.trim().is_empty() {
                    lines.push(menu);
                }
            }
            if let Some(m) = mouse_line {
                lines.push(m);
            }
            if let Some(b) = body {
                if !b.trim().is_empty() {
                    lines.push(b);
                }
            }
            (!lines.is_empty()).then(|| lines.join("\n"))
        };

        if !enable_ax {
            let mouse_line = format_mouse_context(geom, mouse_pos, None);
            return AxCaptureMeta {
                ax_text: combine(fallback_label, mouse_line, None),
                ax_snap: None,
                front_bundle,
                front_name,
                win_rect,
            };
        }
        let Some((pid, app)) = front.filter(|(pid, _)| *pid != own_pid) else {
            let mouse_line = format_mouse_context(geom, mouse_pos, None);
            return AxCaptureMeta {
                ax_text: combine(fallback_label, mouse_line, None),
                ax_snap: None,
                front_bundle,
                front_name,
                win_rect,
            };
        };
        let start = Instant::now();
        let snap = ax_engine.capture_frontmost_bounded(
            Some(pid),
            Some(&app),
            geom,
            if lean { 24 } else { 128 },
            LIVE_AX_BUDGET_MS,
        );
        if batch_candidate {
            bridge::append_log(&format!(
                "[PERF] 网页前台定位 {}ms · 辅助功能观察 {}ms",
                (start - at).as_millis(),
                start.elapsed().as_millis()
            ));
        }
        let menu_line = (!lean && include_static_meta)
            .then(|| ax_engine.menu_shortcuts_summary(pid))
            .flatten();
        let mouse_line = format_mouse_context(geom, mouse_pos, Some(&snap));
        let mut text = snap.to_prompt_text(72);
        if text.chars().count() > MAX_AX_CONTEXT_CHARS {
            text = text.chars().take(MAX_AX_CONTEXT_CHARS).collect();
        }
        let ax_text = if text.trim().is_empty() {
            combine(fallback_label, mouse_line, menu_line)
        } else {
            combine(Some(text), mouse_line, menu_line)
        };
        AxCaptureMeta {
            ax_text,
            ax_snap: Some(Arc::new(snap)),
            front_bundle,
            front_name,
            win_rect,
        }
    });

    let (jpeg_res, ax_res) = tokio::join!(jpeg_fut, ax_fut);
    if batch_candidate {
        bridge::append_log(&format!(
            "[PERF] 网页观察 · 首帧 {frame_ms}ms · 截图和网页定位 {}ms",
            clock.elapsed().as_millis().saturating_sub(frame_ms)
        ));
    }
    let mut jpeg = jpeg_res.ok()?.ok()?;
    let AxCaptureMeta {
        ax_text,
        ax_snap,
        front_bundle,
        front_name,
        win_rect,
    } = ax_res.unwrap_or_default();

    let is_zero_ax_visual = front_bundle.as_deref() == Some("com.apple.ScreenContinuity")
        || ax_snap.as_ref().is_none_or(|s| s.elements.len() <= 2);

    // When `focus_crop` is disabled (single-image grounding) and a zero-AX / iPhone Mirroring
    // window is frontmost, upgrade the single whole-desktop JPEG to 1600px/q82 so tiny icons
    // stay razor-sharp without multi-image coordinate confusion (~4ms from cached frame).
    if !include_focus_crop && is_zero_ax_visual && profile.max_width < 1600 {
        let frame_hi = frame.clone();
        if let Ok(Ok(hi_jpeg)) = tokio::task::spawn_blocking(move || frame_hi.jpeg(1600, 82)).await
        {
            jpeg = hi_jpeg;
        }
    }

    // For compact zero-AX windows on OpenAI models (e.g. iPhone Mirroring occupying ~15% of a
    // Retina desktop, mobile emulators, floating games), attach a crisp native-Retina close-up
    // framed by external global [0..1000] ruler ticks when `include_focus_crop` is enabled.
    let focus_crop = if include_focus_crop && is_zero_ax_visual {
        if let Some((wx, wy, ww, wh)) = win_rect {
            let dx1 = geom.origin_x;
            let dy1 = geom.origin_y;
            let dx2 = geom.origin_x + geom.logical_width;
            let dy2 = geom.origin_y + geom.logical_height;
            let ix1 = wx.max(dx1);
            let iy1 = wy.max(dy1);
            let ix2 = (wx + ww).min(dx2);
            let iy2 = (wy + wh).min(dy2);
            if ix2 > ix1 + 60.0 && iy2 > iy1 + 60.0 {
                let (nx1, ny1) = geom.logical_to_norm(ix1, iy1);
                let (nx2, ny2) = geom.logical_to_norm(ix2, iy2);
                let area_ratio = ((nx2 - nx1).max(0.0) * (ny2 - ny1).max(0.0)) / 1_000_000.0;
                if (0.03..0.48).contains(&area_ratio) {
                    let frame_crop = frame.clone();
                    let crop_bytes = tokio::task::spawn_blocking(move || {
                        encode_ruled_roi_crop_jpeg(&frame_crop, nx1, ny1, nx2, ny2, 760, 1280, 82)
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                    crop_bytes.map(|bytes| {
                        let app_label = front_name.as_deref().unwrap_or("聚焦窗口");
                        let note = format!(
                            "[聚焦小窗口原图特写 · {app_label} · 外框刻度为全局 0–1000 坐标 ROI=({nx1:.0},{ny1:.0})-({nx2:.0},{ny2:.0})，请直接按外框 X/Y 刻度精确读取按钮与输入框坐标]"
                        );
                        (Arc::new(bytes), note)
                    })
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    Some(LiveSnapshot {
        geometry: geom,
        seq,
        luma_sig,
        jpeg,
        ax_text,
        ax_snap,
        focus_crop,
        is_zero_ax_visual,
    })
}
