//! OpenAI desktop runners: Realtime full-duplex voice, streaming ears, the thin flagship
//! executor for Responses models (`gpt-6.1-terra` etc.) and typed Realtime goals.
//!
//! Principles:
//! 1. The model owns task intent. Standalone emergency stops are handled locally.
//! 2. New words supersede pending actions. A lost transcription session revokes
//!    input for the task started by that session.
//! 3. A tool call is bound to the snapshot the model saw. AX ids are positional per snapshot, so
//!    a queued call is never resolved against a newer tree. Queued pointer calls are dropped when
//!    the screen changed under them; keyboard calls continue.

use crate::live_runner::{
    callout_logical_rect, callout_style_code, collect_callout_obstacles, dispatch_live_action_raw,
    effective_step_budget, is_pointer_action, live_wait_ms, sleep_abortable_ms, LiveConfirmGate,
};
use crate::orchestrator::{is_streaming_stop, DoudiveRuntime, Execution};
use anyhow::Result;
use doudive_ark::responses::InferenceOptions;
use doudive_ark::{
    build_system_prompt, openai_realtime, openai_webrtc, skydive_tools_schema, AdaptiveJpegProfile,
    AgentAction, LiveToolCall, MultimodalPart, OpenAiRealtimeConfig, OpenAiRealtimeEvent,
    OpenAiRealtimeSession, OpenAiRealtimeTransport, OpenAiResponsesWs, ResponsesTurnRequest,
    StreamEvent, DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL, DOUDIVE_IDENTITY_RULE,
};
use doudive_bridge::{self as bridge, PillStatusCode};
use doudive_config::{
    resolve_openai_api_key, ActionSpeed, ModelSpeed, OperatingMode, SecretKey, Settings,
    DEFAULT_OPENAI_TRANSCRIBE_MODEL,
};
use doudive_macos_sys::{AxEngine, AxSnapshot};
use doudive_vision::{
    encode_ruled_roi_crop_jpeg, is_significant_change, luma_change_metrics, FrameHub,
};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Fallback ears when live transcription is unavailable: server-VAD turns + transcription.
const STREAMING_EARS_MODEL: &str = "gpt-realtime-2.1-mini";

/// Internal AX deadline (ms) aligned with `AxEngine::capture_frontmost_bounded`.
const LIVE_AX_BUDGET_MS: u64 = 85;
const MAX_AX_CONTEXT_CHARS: usize = 2400;

/// Reuse warm typed Realtime sessions & standby WebSockets for up to 75s of inactivity
/// to skip the 2–3s cross-border handshake on cold and warm starts alike.
const WARM_SESSION_TTL: Duration = Duration::from_secs(75);

/// Rebase the `previous_response_id` chain periodically so server-side KV cache stays hot across
/// consecutive steps while keeping total image history bounded.
const FLAGSHIP_KV_REBASE_STEPS: usize = 8;

/// Transient stream failures (timeouts, 5xx) are retried on a fresh chain before giving up.
const FLAGSHIP_STREAM_RETRIES: usize = 2;

/// Maximum wait duration for the user to complete one interactive step-by-step walkthrough step.
const WALKTHROUGH_STEP_TIMEOUT: Duration = Duration::from_secs(25);

/// Rolling cross-task memory so a follow-up like "超过最高分" keeps its context.
const MEMORY_ENTRIES: usize = 40;
const MEMORY_CHARS: usize = 6000;

/// Speech captured while the WebSocket was still connecting is kept (not dropped), bounded.
const PRECONNECT_AUDIO_SAMPLES: usize = 16_000 * 4;

/// A spoken clause without closing punctuation is delivered after this much transcript silence.
/// Use a calmer window when idle so natural mid-sentence pauses don't launch premature half-tasks,
/// while keeping fast 380ms interruption when a task is already running (or on stop phrases).
const CLAUSE_IDLE_FLUSH_IDLE: Duration = Duration::from_millis(650);
const CLAUSE_IDLE_FLUSH_ACTIVE: Duration = Duration::from_millis(380);

/// Local near-field RMS gate for `gpt-live-transcribe` (`turn_detection: null`).
/// Zeroes out room noise and distant voices so they are never transcribed into stray turns,
/// while preserving a 320ms pre-roll and 950ms hangover so near-field speech is never clipped.
const GATE_MIN_RMS: f32 = 0.011;
const GATE_MAX_RMS: f32 = 0.055;
const GATE_PREROLL_SAMPLES: usize = 16_000 * 320 / 1000;
const GATE_HANGOVER_SAMPLES: usize = 16_000 * 950 / 1000;
/// After the hangover ends, keep streaming this much clean silence so `gpt-live-transcribe`
/// (`turn_detection: null`) still emits the trailing words and final punctuation (~1.6s total
/// tail), then pause the uplink entirely: silence is billed audio time and wastes bandwidth.
const GATE_TAIL_SILENCE_SAMPLES: usize = 16_000 * 650 / 1000;

/// How long the native WebRTC attempt gets on its own before the online WebSocket connect is
/// started in parallel (happy-eyeballs). Whichever transport becomes ready first wins.
const WEBRTC_HEAD_START: Duration = Duration::from_millis(1200);

const SKIP_USER_SPOKE: &str =
    "Not executed: the user spoke after this step was planned. Re-plan with the latest instruction.";
const SKIP_SCREEN_MOVED: &str =
    "Not executed: the screen changed after the previous action, so this pointer action is stale. Re-plan from the new screenshot.";

static AGENT_LOOP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Builds the concise, action-first Realtime desktop control system prompt.
pub(crate) fn build_openai_realtime_prompt(
    mode: OperatingMode,
    custom_instructions: &str,
) -> String {
    let base = build_system_prompt(mode, custom_instructions);
    format!(
        "{base}\n\n[OpenAI 全双工实时桌面规则]\n\
         - 你是桌面操控执行器，不是纯聊天助手。每次推理前你都会收到当前唯一最新桌面截图、`[运行中应用]`（含前台/后台/其他桌面空间）及 `[AX_TREE]`（含前台应用、网页标题/URL 与 0–1000 归一化控件坐标）。\n\
         - 【行动优先，严禁空口回复】凡是可以通过操作电脑完成的需求（打开应用/网页、搜索查资料、点击、输入、操控任意桌面软件或游戏、屏幕标注等），必须立刻调用 `gui_*` / `annotate_*` 实际执行，严禁仅凭记忆调用 `done(summary)` 口头敷衍！若用户提到的桌面 App 在 `[运行中应用]` 后台/其他空间或已安装但不在当前画面，直接调 `gui_open_app` 切到前台，绝不声称看不到或误操作同名浏览器标签；非标准/Electron 应用控件较少时直接凭画面坐标点击、输入与标注；仅当目标已全部完成、用户明确纯提问且无需操作桌面、或用户要求停下时，才调用 `done(summary)`。\n\
         - 【持续自主完成】除非目标已经完整达成或用户打断，不要做完一两步就调用 `done` 停下等待催促；持续观察最新画面并连续推进直到任务真正结束。\n\
         - 若刚才只是环境噪声、咳嗽或旁人无关说话，直接忽略并继续原任务（无任务时静默调用 `done(summary=\"\")`），不要弹出文字回复。\n\
         - 【指哪问哪 & Tips 箭头指引】上下文中的 `[用户鼠标位置]` 标明了用户当前鼠标所指坐标和悬停控件（说「这个/这里/我指的」直接用它）；需要给用户指路、标出页面按钮或做多点讲解时，首选 `annotate_callout`（自动避让 Tips 气泡 + 动态箭头，可设 `step_number=1,2,3`）；用户要求「教我一步步做 / 带我操作一遍」时用 `annotate_callout(..., wait_for_user=true)` 逐歩引导；点击和输入优先引用 `[AX_TREE]` 控件 id（如 `target=\"e12 提交\"`）；看不清细节立刻调 `gui_zoom(x1,y1,x2,y2)` 看原图局部放大。\n\
         - 需要用 `done(summary)` 回答时：结论先行、简短分点（每点一行，可用 `- ` 列表、`**重点**` 与 `` `代码` `` 标记），避免大段堆砌；纯操作完成时 `summary` 留空。"
    )
}

/// Builds the concise universal prompt for the thin flagship streaming executor.
fn build_flagship_custom_instructions(user_custom: &str) -> String {
    let core = format!(
        "{DOUDIVE_IDENTITY_RULE}\n\
    【桌面执行器核心原则】\n\
    1. 行动优先：你是 Doudive（macOS 桌面智能领航精灵与操控执行器），不是纯聊天机器人。凡是可以通过操作电脑完成的需求（打开应用/网页、查资料核实页面、点击输入、操控任意桌面 App 或游戏、屏幕标注等），每一轮必须直接调用 `gui_*` / `annotate_*` 执行，严禁仅凭记忆用 `done(summary)` 口头回答来逃避操作。若用户提到的桌面应用当前不在画面中（例如在 `[运行中应用]` 的后台/其他空间或已安装），立即调用 `gui_open_app` 切到前台再操作，绝不要声称“看不到该应用”，也不要误操作同名的浏览器网页标签。只有在用户目标已彻底完成、用户明确纯提问且无需任何桌面操作、或用户要求停止时，才调用 `done(summary)`。\n\
    2. 持续自主推进：按最新指令和画面操作。点击后先检查结果，尤其是开关和菜单项，达到目标就停止。画面、焦点或目标位置不确定时只执行一步再观察。不要提前提交、按回车或重复切换同一开关。相同方法两次没有进展时，重新定位，仍无法确认就用 `done(summary)` 说明阻碍并询问用户。等待页面加载时单独调用 `gui_wait(ms, until_stable=true)`。\n\
    3. 边说边做与过滤无关语音：执行中用户新说的话会以 `[用户刚刚说]` 注入，可能还没说完。若明显是旁人闲聊、视频声、口头禅或未对你说的话，直接忽略并继续当前任务（无活跃任务时静默 `done(summary=\"\")` 绝不弹窗）；若是补充、纠正、换任务或停止，立即服从；指令不完整时，不要猜测目标执行操作。\n\
    4. 精准定位与指哪问哪（全桌面 App 与手机镜像通用）：上下文附带的 `[用户鼠标位置]` 记录了用户当前鼠标坐标及悬停控件，当用户说「这个是干嘛的」「帮我点这里」「翻译这行」时直接依据它定位；若用户说「点你刚才指的」，参考记忆中刚标注过的坐标直接点击。点击/输入控件时若 `[AX_TREE]` 有对应控件，在 `target` 中带上 `e编号` 和名称（如 `e14 搜索`）；若目标为 iPhone 镜像、游戏、Electron/自绘/终端等无 AX 控件的视觉画面，直接依据最新画面坐标点击、拖拽滑动（`gui_drag`）和输入（`gui_fill`/`gui_type`），绝不要因“缺少输入焦点”而放弃；若附带了 `[聚焦小窗口原图特写]`，直接按其外框全局 0–1000 X/Y 刻度读取精确坐标，避免误触相邻小按钮（如清除/取消）；若上一步效果不符，立刻核对最新画面调整坐标，绝不反复来回点击。\n\
    5. Skydive 级 Tips+箭头标注、交互式分步领航与回答排版：需要指出位置、标记按钮或讲解界面时，首选 `annotate_callout`（悬浮 Tips 气泡 + 自动避让动态指示箭头，自动吸附 `target` 控件框；多点讲解可设 `step_number=1,2,3` 一次标 1–3 个具体小目标，绝不画巨框套住整块面板）；当用户让你「教我一步步做 / 带我操作一遍」时，使用 `annotate_callout(..., step_number=1, wait_for_user=true)` 指出当前步并等待用户亲自点击，待画面变化后自动推进到第 2、3 步直到完成！需要向用户汇报或回答问题时才填写 `done(summary)`——结论先行、简短分点（用 `- ` 列表、`**重点**`、`` `代码/网址` ``），纯操作任务完成后 `summary` 留空。"
    );
    if user_custom.trim().is_empty() {
        core
    } else {
        format!("{core}\n用户偏好：{}", user_custom.trim())
    }
}

/// Computes 16-bar pill waveform amplitudes directly from raw 16 kHz mono f32 mic samples.
fn waveform_from_samples(samples: &[f32]) -> [f32; 16] {
    let mut bars = [0.0f32; 16];
    if samples.is_empty() {
        return bars;
    }
    let chunk = (samples.len() / 16).max(1);
    for (idx, bar) in bars.iter_mut().enumerate() {
        let start = (idx * chunk).min(samples.len());
        let end = ((idx + 1) * chunk).min(samples.len());
        if start < end {
            let sum_sq: f32 = samples[start..end].iter().map(|s| s * s).sum();
            let rms = (sum_sq / (end - start) as f32).sqrt();
            *bar = (rms * 7.5).clamp(0.0, 1.0);
        }
    }
    bars
}

fn clip(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Appends a new user instruction onto `current_goal` while keeping the newest words intact
/// within `max_chars` (dropping oldest `；`-separated clauses first instead of cutting the tail).
fn merge_goal_tail(current: &str, update: &str, max_chars: usize) -> String {
    let current = current.trim();
    let update = update.trim();
    if update.is_empty() {
        return current.chars().take(max_chars).collect();
    }
    if current.is_empty() {
        let count = update.chars().count();
        return update
            .chars()
            .skip(count.saturating_sub(max_chars))
            .collect();
    }
    let combined = format!("{current}；{update}");
    if combined.chars().count() <= max_chars {
        return combined;
    }
    let mut parts: Vec<&str> = combined
        .split('；')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    while parts.len() > 1 {
        parts.remove(0);
        let joined = parts.join("；");
        if joined.chars().count() <= max_chars {
            return joined;
        }
    }
    let last = parts.pop().unwrap_or(update);
    let len = last.chars().count();
    last.chars().skip(len.saturating_sub(max_chars)).collect()
}

fn clause_idle_flush_delay(task_active: bool, pending_clause: &str) -> Duration {
    if task_active || is_streaming_stop(pending_clause) {
        CLAUSE_IDLE_FLUSH_ACTIVE
    } else {
        CLAUSE_IDLE_FLUSH_IDLE
    }
}

fn should_flush_idle_clause(trimmed: &str, task_active: bool) -> bool {
    let meaningful = trimmed.chars().filter(|c| c.is_alphanumeric()).count();
    if meaningful == 0 {
        return false;
    }
    if is_streaming_stop(trimmed) {
        return true;
    }
    task_active || meaningful >= 2
}

fn remember(rt: &DoudiveRuntime, entry: String) {
    let entry = entry.trim();
    if entry.is_empty() {
        return;
    }
    let mut memory = rt.agent_memory.lock();
    memory.push_back(clip(entry, 300));
    while memory.len() > MEMORY_ENTRIES {
        memory.pop_front();
    }
}

fn recall(rt: &DoudiveRuntime) -> String {
    let memory = rt.agent_memory.lock();
    let mut lines: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for entry in memory.iter().rev() {
        used += entry.chars().count() + 1;
        if used > MEMORY_CHARS {
            break;
        }
        lines.push(entry);
    }
    lines.reverse();
    lines.join("\n")
}

fn remember_actions(rt: &DoudiveRuntime, history: &[String]) {
    if history.is_empty() {
        return;
    }
    let recent: Vec<&str> = history
        .iter()
        .rev()
        .take(5)
        .rev()
        .map(String::as_str)
        .collect();
    remember(rt, format!("已执行：{}", recent.join(" → ")));
}

/// Consume in arrival order at the last synchronous point before building
/// the request. Compute confirmation policy before clipping the rolling goal.
fn drain_flagship_updates(
    inbox: &mut mpsc::UnboundedReceiver<String>,
    updates: &mut Vec<String>,
    mut remember_new: impl FnMut(&str),
) -> bool {
    while let Ok(m) = inbox.try_recv() {
        remember_new(&m);
        updates.push(m);
    }
    updates.iter().any(|m| crate::safety::ask_each(m))
}

/// The planner has seen neither a queued correction nor one received
/// during this turn. This applies to the first tool as well as later ones.
fn newer_input(inbox: &mpsc::UnboundedReceiver<String>, updates: &[String]) -> bool {
    !updates.is_empty() || !inbox.is_empty()
}

fn stale_tool_message(partial_text: bool) -> &'static str {
    if partial_text {
        "Interrupted by new user input. A prefix was typed without pressing Return. Inspect the current field and do not replay already typed text."
    } else {
        SKIP_USER_SPOKE
    }
}

/// An optional loading wait can only be the first tool of a fresh live
/// observation. Ordinary waits (including explicit delays) keep their duration.
fn loading_wait_ms(
    inv: &doudive_ark::ToolInvocation,
    mode: OperatingMode,
    first_tool: bool,
) -> Option<u64> {
    if !first_tool || mode != OperatingMode::Live || inv.name != "gui_wait" {
        return None;
    }
    let AgentAction::Wait { ms } = inv.action else {
        return None;
    };
    let args: serde_json::Value = serde_json::from_str(&inv.arguments_raw).ok()?;
    (args["until_stable"] == true && args["ms"].as_u64() == Some(ms)).then_some(live_wait_ms(ms))
}

// A focus ring or a caret is useful evidence for a click, but insufficient
// evidence of a page transition. Require at least 80 of 16,000 luma samples.
const MIN_TRANSITION_RATIO: f32 = 0.005;

async fn observe_loading(
    frames: &FrameHub,
    before: &[u8],
    canvas: bool,
    limit_ms: u64,
    abort: &AtomicBool,
) -> u64 {
    let start = Instant::now();
    // Compare to the frame supplied to the model. Loading may have already
    // finished while the call was being generated. No change -> full timeout.
    let quiet = if canvas { 220 } else { 160 };
    let wait_abort = async {
        while !abort.load(Ordering::Acquire) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    let settled_ok = if before.is_empty() {
        false
    } else {
        tokio::select! {
            biased;
            _ = wait_abort => return start.elapsed().as_millis() as u64,
            res = frames.wait_for_settle(before, 100, quiet, limit_ms) => {
                res.is_some_and(|s| {
                    !s.stalled
                        && s.diff_from_before >= MIN_TRANSITION_RATIO
                        && s.frame.luma_sig.len() == before.len()
                        && s.frame.received.elapsed() <= Duration::from_millis(500)
                })
            }
        }
    };
    if !settled_ok {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let remain_ms = limit_ms.saturating_sub(elapsed_ms);
        if remain_ms > 0 {
            let _ = sleep_abortable_ms(remain_ms, abort).await;
        }
    }
    start.elapsed().as_millis() as u64
}

// OpenApp already waits for 70 ms of quiet after activation. Credit that
// observation only when even the most recent capture/idle confirmation is
// old enough and the desktop visibly changed. A new frame invalidates it.
fn settled_open_frame(frames: &FrameHub, before: &[u8]) -> Option<u64> {
    let frame = frames.latest()?;
    if before.is_empty()
        || before.len() != frame.luma_sig.len()
        || !(70..=500).contains(&frame.received.elapsed().as_millis())
    {
        return None;
    }
    let (global, _) = luma_change_metrics(before, &frame.luma_sig);
    (global >= MIN_TRANSITION_RATIO).then_some(frame.pixel_seq)
}

fn reuse_open_settle(frames: &FrameHub, settled: Option<u64>, canvas: bool) -> bool {
    !canvas && settled.is_some_and(|seq| frames.latest().is_some_and(|f| f.pixel_seq == seq))
}

/// Splits streamed transcript text into clauses at sentence or pause punctuation.
/// Terminal punctuation (`。！？.!?`) flushes once ≥2 meaningful chars are accumulated;
/// pause punctuation (`，；,;`) requires ≥4 chars so tiny stubs like `"嗯，"` or `"帮我，"`
/// stay buffered to join the real command instead of triggering an empty reply.
fn take_clause(buffer: &mut String) -> Option<String> {
    const TERMINAL: [char; 6] = ['。', '！', '？', '.', '!', '?'];
    const ALL_STOPS: [char; 10] = ['，', '。', '！', '？', '；', ',', '.', '!', '?', ';'];

    let cut = buffer.rfind(|c| ALL_STOPS.contains(&c))?;
    let ch = buffer[cut..].chars().next()?;
    let end = cut + ch.len_utf8();
    let candidate = buffer[..cut].trim().trim_end_matches(ALL_STOPS).trim();
    let meaningful = candidate.chars().filter(|c| c.is_alphanumeric()).count();

    if meaningful == 0 {
        // Pure punctuation noise: discard without firing.
        buffer.drain(..end);
        return None;
    }
    let min_chars = if TERMINAL.contains(&ch) { 2 } else { 4 };
    // Keep a one-character fragment until another word or the existing idle
    // deadline. A standalone stop must not wait for the online planner.
    if meaningful < min_chars && !is_streaming_stop(candidate) {
        return None;
    }
    let mut clause = candidate.to_owned();
    if matches!(ch, '?' | '？') {
        clause.push(ch);
    }
    buffer.drain(..end);
    Some(clause)
}

/// Adaptive local near-field RMS gate for `gpt-live-transcribe` (`turn_detection: null`).
/// Preserves a short pre-roll and hangover around active near-field speech while zeroing out
/// quiet ambient audio so distant conversations/videos are not transcribed into stray tasks.
struct NearFieldGate {
    noise_floor: f32,
    hangover: usize,
    preroll: VecDeque<f32>,
    /// Samples of clean silence emitted since the hangover ended (gate fully closed).
    closed_samples: usize,
}

impl NearFieldGate {
    fn new() -> Self {
        Self {
            noise_floor: 0.004,
            hangover: 0,
            preroll: VecDeque::with_capacity(GATE_PREROLL_SAMPLES + 512),
            closed_samples: 0,
        }
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    fn process(&mut self, samples: &[f32]) -> Vec<f32> {
        if samples.is_empty() {
            return Vec::new();
        }
        let rms = Self::rms(samples);
        let threshold = (self.noise_floor * 2.6).clamp(GATE_MIN_RMS, GATE_MAX_RMS);

        if rms >= threshold {
            let was_closed = self.hangover == 0;
            self.hangover = GATE_HANGOVER_SAMPLES;
            self.closed_samples = 0;
            if was_closed && !self.preroll.is_empty() {
                let mut out = Vec::with_capacity(self.preroll.len() + samples.len());
                out.extend(self.preroll.drain(..));
                out.extend_from_slice(samples);
                return out;
            }
            self.preroll.clear();
            return samples.to_vec();
        }

        // Track background noise floor smoothly when below speech threshold.
        self.noise_floor = (self.noise_floor * 0.96 + rms * 0.04).clamp(0.002, 0.020);
        if self.hangover > 0 {
            self.hangover = self.hangover.saturating_sub(samples.len());
            return samples.to_vec();
        }

        // Gate is closed: ring-buffer recent samples for pre-roll and feed clean silence.
        self.closed_samples = self.closed_samples.saturating_add(samples.len());
        self.preroll.extend(samples.iter().copied());
        if self.preroll.len() > GATE_PREROLL_SAMPLES {
            let drop_n = self.preroll.len() - GATE_PREROLL_SAMPLES;
            self.preroll.drain(..drop_n);
        }
        vec![0.0f32; samples.len()]
    }

    /// False once the gate has stayed closed past the silence tail: the caller pauses the uplink
    /// until speech resumes (the pre-roll is then released with the first speech chunk).
    fn should_transmit(&self) -> bool {
        self.closed_samples <= GATE_TAIL_SILENCE_SAMPLES
    }

    /// Processes buffered pre-connect audio in 20ms (320-sample) frames so leading silence during
    /// a cold WebSocket handshake never dilutes whole-buffer RMS and drops the user's first words.
    fn filter_preconnect(&mut self, samples: &[f32]) -> Vec<f32> {
        const FRAME_SAMPLES: usize = 320;
        let mut out = Vec::with_capacity(samples.len());
        let mut any_speech = false;
        for chunk in samples.chunks(FRAME_SAMPLES) {
            let gated = self.process(chunk);
            if self.hangover > 0 {
                any_speech = true;
            }
            if any_speech {
                out.extend_from_slice(&gated);
            }
        }
        out
    }
}

#[derive(Clone)]
struct LiveSnapshot {
    seq: u64,
    luma_sig: Vec<u8>,
    jpeg: Arc<Vec<u8>>,
    ax_text: Option<String>,
    ax_snap: Option<Arc<AxSnapshot>>,
    focus_crop: Option<(Arc<Vec<u8>>, String)>,
    is_zero_ax_visual: bool,
}

/// Elevates `ModelSpeed::Fastest` (`reasoning: "none"` on `gpt-6*`) to `ModelSpeed::Default`
/// (`reasoning: "low"`) when operating on zero-AX pure-vision surfaces (e.g. iPhone Mirroring,
/// games, remote canvases), zoomed detail views, or repeated/oscillating steps so visual spatial
/// grounding and self-correction stay sharp without slowing normal AX-grounded desktop clicks.
fn effective_flagship_speed(
    configured: ModelSpeed,
    is_zero_ax_visual: bool,
    has_focus_crop: bool,
    has_manual_zoom: bool,
    is_oscillating: bool,
) -> ModelSpeed {
    if configured == ModelSpeed::Fastest
        && (is_zero_ax_visual || has_focus_crop || has_manual_zoom || is_oscillating)
    {
        ModelSpeed::Default
    } else {
        configured
    }
}

/// Detects consecutive duplicate actions (`A, A`) or 2-step oscillation (`A, B, A, B`).
fn is_action_oscillating(recent: &VecDeque<String>) -> bool {
    let n = recent.len();
    if n >= 2 && recent[n - 1] == recent[n - 2] {
        return true;
    }
    n >= 4 && recent[n - 1] == recent[n - 3] && recent[n - 2] == recent[n - 4]
}

/// A model can describe the same control several ways. Look for a return
/// to the same point *and* screen in the same application. Keep at most six
/// local luma signatures. Never persist the frames or compare key presses.
#[derive(Default)]
struct ClickHistory(VecDeque<ClickVisit>);

struct ClickVisit {
    pid: i32,
    x: f64,
    y: f64,
    luma: Vec<u8>,
}

impl ClickHistory {
    fn visit(
        action: &AgentAction,
        pid: Option<i32>,
        view: Option<&LiveSnapshot>,
    ) -> Option<ClickVisit> {
        let (AgentAction::Click { x, y, target } | AgentAction::DoubleClick { x, y, target }) =
            action
        else {
            return None;
        };
        let view = view?;
        if view.luma_sig.is_empty() {
            return None;
        }
        let (x, y) = crate::live_runner::snap_to_ax_center(*x, *y, target, view.ax_snap.as_deref());
        Some(ClickVisit {
            pid: pid?,
            x,
            y,
            luma: view.luma_sig.clone(),
        })
    }

    fn matches(a: &ClickVisit, b: &ClickVisit) -> bool {
        if a.pid != b.pid || (a.x - b.x).hypot(a.y - b.y) > 5.0 {
            return false;
        }
        let (g, t) = luma_change_metrics(&a.luma, &b.luma);
        !is_significant_change(g, t)
    }

    fn needs_confirmation(&self, visit: &ClickVisit) -> bool {
        self.0
            .iter()
            .filter(|old| Self::matches(old, visit))
            .nth(1)
            .is_some()
    }

    fn revisited(&self) -> bool {
        let mut it = self.0.iter().rev();
        it.next()
            .is_some_and(|last| it.any(|old| Self::matches(old, last)))
    }

    fn record(&mut self, visit: Option<ClickVisit>) {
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

/// Builds the Realtime tool list, omitting `gui_form` when `AX_TREE` snapshots
/// are disabled (since `gui_form` relies strictly on `AX_TREE` element IDs).
pub(crate) fn realtime_tools_schema(
    mode: OperatingMode,
    enable_ax: bool,
) -> Vec<serde_json::Value> {
    let mut tools = skydive_tools_schema(mode);
    if !enable_ax {
        tools.retain(|t| t["name"].as_str() != Some("gui_form"));
    }
    tools
}

fn content_fingerprint(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn action_history_label(action: &AgentAction) -> String {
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

fn action_oscillation_key(action: &AgentAction) -> String {
    match action {
        AgentAction::Click { x, y, target } => format!(
            "click:{}:{},{}",
            clip(target.trim(), 16),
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
            clip(target.trim(), 16),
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
            clip(target.trim(), 16),
            (*x / 20.0).round() as i32,
            (*y / 20.0).round() as i32
        ),
        AgentAction::Fill { x, y, target, .. } => format!(
            "fill:{}:{},{}",
            clip(target.trim(), 16),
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
fn screen_moved(view: &LiveSnapshot, frames: &FrameHub) -> bool {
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
fn format_mouse_context(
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
        for el in snap.elements.iter().filter(|e| !e.occluded) {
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
async fn capture_live_desktop_snapshot(
    frames: &FrameHub,
    live_ax: &Arc<AxEngine>,
    rtt_ms: u64,
    enable_ax: bool,
) -> Option<LiveSnapshot> {
    let frame = match frames.latest() {
        Some(f) => f,
        None => tokio::time::timeout(Duration::from_millis(800), frames.newer_than(0))
            .await
            .ok()
            .flatten()?,
    };
    let seq = frame.seq;
    let luma_sig = frame.luma_sig.clone();
    let profile = AdaptiveJpegProfile::for_rtt_ms(rtt_ms);
    let geom = frame.geometry;
    let frame_for_jpeg = frame.clone();
    let ax_engine = live_ax.clone();

    let jpeg_fut = tokio::task::spawn_blocking(move || {
        frame_for_jpeg.jpeg(profile.max_width, profile.quality)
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
        let own_pid = std::process::id() as i32;
        let front = bridge::frontmost_app_info();
        let front_bundle = bridge::frontmost_bundle_id();
        let win_rect = bridge::frontmost_window_rect();
        let mouse_pos = bridge::mouse_location();
        let front_name = front
            .as_ref()
            .filter(|(pid, _)| *pid != own_pid)
            .map(|(_, app)| app.clone());
        let apps_line = bridge::running_apps_summary();
        let fallback_label = front_name
            .as_ref()
            .map(|app| format!("[当前前台应用: {app}]"));

        let combine = |body: Option<String>, mouse_line: Option<String>| -> Option<String> {
            let mut lines: Vec<String> = Vec::with_capacity(3);
            if let Some(apps) = apps_line.as_deref() {
                if !apps.trim().is_empty() {
                    lines.push(apps.to_owned());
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
                ax_text: combine(fallback_label, mouse_line),
                ax_snap: None,
                front_bundle,
                front_name,
                win_rect,
            };
        }
        let Some((pid, app)) = front.filter(|(pid, _)| *pid != own_pid) else {
            let mouse_line = format_mouse_context(geom, mouse_pos, None);
            return AxCaptureMeta {
                ax_text: combine(fallback_label, mouse_line),
                ax_snap: None,
                front_bundle,
                front_name,
                win_rect,
            };
        };
        let snap =
            ax_engine.capture_frontmost_bounded(Some(pid), Some(&app), geom, 64, LIVE_AX_BUDGET_MS);
        let mouse_line = format_mouse_context(geom, mouse_pos, Some(&snap));
        let mut text = snap.to_prompt_text(48);
        if text.chars().count() > MAX_AX_CONTEXT_CHARS {
            text = text.chars().take(MAX_AX_CONTEXT_CHARS).collect();
        }
        let ax_text = if text.trim().is_empty() {
            combine(fallback_label, mouse_line)
        } else {
            combine(Some(text), mouse_line)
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
    let jpeg = jpeg_res.ok()?.ok()?;
    let AxCaptureMeta {
        ax_text,
        ax_snap,
        front_bundle,
        front_name,
        win_rect,
    } = ax_res.unwrap_or_default();

    let is_zero_ax_visual = front_bundle.as_deref() == Some("com.apple.ScreenContinuity")
        || ax_snap.as_ref().is_none_or(|s| s.elements.len() <= 2);

    // For compact zero-AX windows (e.g. iPhone Mirroring occupying ~15% of a Retina desktop,
    // mobile emulators, floating games), automatically attach a crisp native-Retina close-up
    // framed by external global [0..1000] ruler ticks so small controls are readable & clickable.
    let focus_crop = if is_zero_ax_visual {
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
        seq,
        luma_sig,
        jpeg,
        ax_text,
        ax_snap,
        focus_crop,
        is_zero_ax_visual,
    })
}

/// Reusable warm OpenAI Realtime session for typed commands when microphone is off.
pub(crate) struct WarmOpenAiRealtime {
    pub(crate) model: String,
    pub(crate) base_url: String,
    pub(crate) mode: OperatingMode,
    pub(crate) session: OpenAiRealtimeSession,
    pub(crate) last_used: Instant,
}

/// Reusable warm OpenAI Responses WebSocket (`wss://api.openai.com/v1/responses`) for
/// flagship models (`gpt-6.1-terra`, `gpt-6.2-sol`, etc.) so turns skip TLS/HTTP setup.
pub(crate) struct WarmResponsesWs {
    base_url: String,
    socket: StandbySocket,
    last_used: Instant,
}

enum StandbySocket {
    Ready(Box<OpenAiResponsesWs>),
    Opening(tokio::sync::oneshot::Receiver<Result<OpenAiResponsesWs>>),
}

impl WarmResponsesWs {
    fn ready(base_url: String, ws: OpenAiResponsesWs) -> Self {
        Self {
            base_url,
            socket: StandbySocket::Ready(Box::new(ws)),
            last_used: Instant::now(),
        }
    }

    fn fresh(&self, url: &str) -> bool {
        self.base_url == url && self.last_used.elapsed() < WARM_SESSION_TTL
    }

    fn opening(handle: &tokio::runtime::Handle, key: SecretKey, base_url: String) -> Self {
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        let url = base_url.clone();
        handle.spawn(async move {
            // Clearing the session or replacing the slot cancels an unused handshake.
            tokio::select! {
                biased;
                _ = tx.closed() => {}
                res = OpenAiResponsesWs::connect(&key, &url) => { let _ = tx.send(res); }
            }
        });
        Self {
            base_url,
            socket: StandbySocket::Opening(rx),
            last_used: Instant::now(),
        }
    }

    async fn claim(self, key: &SecretKey) -> Result<OpenAiResponsesWs> {
        match self.socket {
            StandbySocket::Ready(ws) => Ok(*ws),
            StandbySocket::Opening(mut rx) => match rx.try_recv() {
                Ok(Ok(ws)) => Ok(ws),
                // An idle connection attempt may have failed long before
                // submission. Give the foreground request its normal chance.
                Ok(Err(_)) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    OpenAiResponsesWs::connect(key, &self.base_url).await
                }
                // No second handshake (or second timeout) when joining an
                // active attempt. Its error goes straight to HTTP fallback.
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => rx.await?,
            },
        }
    }
}

/// Overlap only the authenticated handshake with typing or a partial speech
/// clause. Never send an image, text, audio or response.create on this path.
pub(crate) fn begin_flagship_input(rt: &DoudiveRuntime) {
    if cfg!(test) || rt.prewarming_openai.load(Ordering::Acquire) || rt.agent_inbox.lock().is_some()
    {
        return;
    }
    let settings = rt.settings.read();
    if settings.live_backend != doudive_config::LiveBackendKind::OpenAi
        || !settings.enable_session_cache
        || doudive_config::is_openai_realtime_model(&settings.openai_model)
    {
        return;
    }
    let Ok(mut slot) = rt.warm_responses_ws.try_lock() else {
        return;
    };
    if slot
        .as_ref()
        .is_some_and(|w| w.fresh(&settings.openai_base_url))
    {
        return;
    }
    let key = rt.openai_key.read().0.clone();
    if !key.is_empty() {
        *slot = Some(WarmResponsesWs::opening(
            &rt.rt_handle,
            key,
            settings.openai_base_url.clone(),
        ));
    }
}

/// Pre-connected, virgin standby OpenAI live-transcription WebSocket (`gpt-live-transcribe`).
/// Never receives audio until the user actually clicks the microphone, so cold starts connect
/// in ~0ms with zero token spend and zero stale trailing transcript bleed.
pub(crate) struct WarmEarsWs {
    pub(crate) base_url: String,
    pub(crate) live: bool,
    pub(crate) session: OpenAiRealtimeSession,
    pub(crate) last_used: Instant,
}

/// Connects and 0-token pre-warms `OpenAiResponsesWs` if no fresh warm socket is cached.
async fn ensure_warm_responses_ws(
    rt: &Arc<DoudiveRuntime>,
    api_key: &SecretKey,
    settings: &Settings,
) {
    let warm_url = settings.openai_base_url.clone();
    let needs_connect = {
        let guard = rt.warm_responses_ws.lock().await;
        guard.as_ref().is_none_or(|w| !w.fresh(&warm_url))
    };
    if !needs_connect {
        return;
    }
    if let Ok(mut ws) = OpenAiResponsesWs::connect(api_key, &warm_url).await {
        let custom = build_flagship_custom_instructions(&settings.custom_instructions);
        let opts = InferenceOptions {
            fast_tier: false,
            disable_thinking: false,
            require_tool_call: settings.operating_mode == OperatingMode::Live,
            strip_final_flag: true,
            adaptive_loading_wait: settings.operating_mode == OperatingMode::Live,
        };
        // A timed-out socket can deliver its *prewarm* completion to the next task.
        // Never put a socket of unknown protocol state back into the standby slot.
        if ws
            .prewarm(
                &settings.openai_model,
                settings.operating_mode,
                &custom,
                settings.model_speed,
                opts,
            )
            .await
            .is_err()
        {
            return;
        }
        let mut guard = rt.warm_responses_ws.lock().await;
        if rt.settings.read().openai_base_url != warm_url
            || rt.openai_key.read().0.expose() != api_key.expose()
            || guard.as_ref().is_some_and(|w| w.fresh(&warm_url))
        {
            return;
        }
        *guard = Some(WarmResponsesWs::ready(warm_url, ws));
    }
}

/// Connects a fresh virgin standby `gpt-live-transcribe` session in background (0 tokens, no audio).
async fn ensure_warm_ears_ws(rt: &Arc<DoudiveRuntime>, api_key: &SecretKey, settings: &Settings) {
    let warm_url = settings.openai_base_url.clone();
    let needs_connect = {
        let guard = rt.warm_ears_ws.lock().await;
        guard.as_ref().is_none_or(|w| {
            w.base_url != warm_url
                || w.last_used.elapsed() >= WARM_SESSION_TTL
                || !w.session.is_alive()
        })
    };
    if !needs_connect {
        return;
    }
    if let Ok((session, live)) = connect_ears(api_key, settings).await {
        let mut guard = rt.warm_ears_ws.lock().await;
        if let Some(old) = guard.replace(WarmEarsWs {
            base_url: warm_url,
            live,
            session,
            last_used: Instant::now(),
        }) {
            old.session.transport.close();
        }
    }
}

/// Pre-warms BOTH OpenAI WebSockets (`Responses WS` + virgin `gpt-live-transcribe`) in parallel
/// at 0 tokens so the user's very first voice command starts with 0ms handshake wait.
pub(crate) async fn prewarm_openai_standby(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
) {
    let _reset = PrewarmGuard(&rt.prewarming_openai);
    if api_key.is_empty()
        || settings.live_backend != doudive_config::LiveBackendKind::OpenAi
        || doudive_config::is_openai_realtime_model(&settings.openai_model)
    {
        return;
    }
    let _ = tokio::task::spawn_blocking(openai_webrtc::prewarm_dtls_cert).await;
    tokio::join!(
        ensure_warm_responses_ws(&rt, &api_key, &settings),
        ensure_warm_ears_ws(&rt, &api_key, &settings),
    );
}

struct PrewarmGuard<'a>(&'a AtomicBool);
impl Drop for PrewarmGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

enum LiveUserCmd {
    Audio(Vec<f32>),
    Text(String),
    Shutdown,
}

struct ToolCompletion {
    generation: u64,
    call_id: String,
    is_done: bool,
    done_summary: String,
    confirm_denied: Option<String>,
    output: String,
    post_snapshot: Option<LiveSnapshot>,
}

struct RunningTool {
    call_id: String,
    abort: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<()>,
}

/// A tool call together with the snapshot the model saw when it produced the call.
struct BoundCall {
    call: LiveToolCall,
    view: Option<LiveSnapshot>,
}

struct ToolExecEnv {
    frames: FrameHub,
    live_ax: Arc<AxEngine>,
    speed: ActionSpeed,
    mode: OperatingMode,
    enable_ax: bool,
    rtt_ms: u64,
    view: Option<LiveSnapshot>,
    /// Not the first call executed for the current response.
    queued: bool,
    confirm: LiveConfirmGate,
}

/// Active OpenAI voice pipeline: either all-in-one full-duplex (`gpt-realtime-2.1*`)
/// or streaming ears feeding the thin flagship executor (`gpt-6.1-terra`, etc.).
pub(crate) enum OpenAiVoiceSession {
    FullDuplex(OpenAiLiveHandle),
    StreamingEars(OpenAiEarsHandle),
}

impl OpenAiVoiceSession {
    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        match self {
            Self::FullDuplex(h) => h.push_audio(samples),
            Self::StreamingEars(h) => h.push_audio(samples),
        }
    }

    pub(crate) fn inject_text(&self, text: String) -> bool {
        match self {
            Self::FullDuplex(h) => h.inject_text(text),
            Self::StreamingEars(_) => false,
        }
    }

    pub(crate) fn status_label(&self) -> &'static str {
        match self {
            Self::FullDuplex(_) => "OpenAI 全双工 · 聆听中",
            Self::StreamingEars(_) => "OpenAI 边说边做 · 聆听中",
        }
    }
}

/// Handle to a persistent OpenAI Realtime voice + desktop-video full-duplex session.
pub(crate) struct OpenAiLiveHandle {
    cmd_tx: mpsc::UnboundedSender<LiveUserCmd>,
    alive: Arc<AtomicBool>,
    shared_abort: Arc<parking_lot::Mutex<Arc<AtomicBool>>>,
}

impl OpenAiLiveHandle {
    pub(crate) fn start(rt: Arc<DoudiveRuntime>, api_key: SecretKey, settings: Settings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let shared_abort = Arc::new(parking_lot::Mutex::new(Arc::new(AtomicBool::new(false))));

        let alive_task = alive.clone();
        let abort_slot = shared_abort.clone();
        let handle = rt.rt_handle.clone();
        handle.spawn(async move {
            run_persistent_voice_session(rt, api_key, settings, cmd_rx, alive_task, abort_slot)
                .await;
        });

        Self {
            cmd_tx,
            alive,
            shared_abort,
        }
    }

    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        bridge::set_waveform(&waveform_from_samples(&samples));
        let _ = self.cmd_tx.send(LiveUserCmd::Audio(samples));
    }

    /// Injects any typed user instruction directly into the live full-duplex WebSocket,
    /// immediately aborting any in-flight mouse/keyboard action (zero keyword filtering).
    pub(crate) fn inject_text(&self, text: String) -> bool {
        if !self.alive.load(Ordering::Acquire) {
            return false;
        }
        self.shared_abort.lock().store(true, Ordering::Release);
        self.cmd_tx.send(LiveUserCmd::Text(text)).is_ok()
    }
}

impl Drop for OpenAiLiveHandle {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        self.shared_abort.lock().store(true, Ordering::Release);
        let _ = self.cmd_tx.send(LiveUserCmd::Shutdown);
    }
}

/// Streaming ears: transcribe the microphone continuously and deliver each clause to the
/// running agent loop (or start one) without ever stopping work on the speech signal alone.
pub(crate) struct OpenAiEarsHandle {
    cmd_tx: mpsc::UnboundedSender<LiveUserCmd>,
    alive: Arc<AtomicBool>,
}

impl OpenAiEarsHandle {
    pub(crate) fn start(rt: Arc<DoudiveRuntime>, api_key: SecretKey, settings: Settings) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_task = alive.clone();
        let handle = rt.rt_handle.clone();
        handle.spawn(async move {
            run_streaming_ears_session(rt, api_key, settings, cmd_rx, alive_task).await;
        });
        Self { cmd_tx, alive }
    }

    pub(crate) fn push_audio(&self, samples: Vec<f32>) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        bridge::set_waveform(&waveform_from_samples(&samples));
        let _ = self.cmd_tx.send(LiveUserCmd::Audio(samples));
    }
}

impl Drop for OpenAiEarsHandle {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let _ = self.cmd_tx.send(LiveUserCmd::Shutdown);
    }
}

fn spawn_tool_execution(
    generation: u64,
    call: LiveToolCall,
    env: ToolExecEnv,
    done_tx: mpsc::UnboundedSender<ToolCompletion>,
    abort: Arc<AtomicBool>,
) -> RunningTool {
    let ToolExecEnv {
        frames,
        live_ax,
        speed,
        mode,
        enable_ax,
        rtt_ms,
        view,
        queued,
        confirm,
    } = env;
    let abort_exec = abort.clone();
    let call_id = call.id.clone();

    let handle = tokio::spawn(async move {
        if let AgentAction::Done { summary } = &call.action {
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: true,
                done_summary: summary.trim().to_owned(),
                confirm_denied: None,
                output: "Task completed.".into(),
                post_snapshot: None,
            });
            return;
        }

        bridge::show_answer("");

        if let AgentAction::ZoomRegion {
            x1,
            y1,
            x2,
            y2,
            reason,
        } = &call.action
        {
            bridge::set_status(PillStatusCode::Thinking, "局部放大核对");
            let (x1, y1, x2, y2) = (*x1, *y1, *x2, *y2);
            let reason = reason.clone();
            let ax_snap = view.as_ref().and_then(|v| v.ax_snap.clone());
            let crop_snap = if let Some(frame) = frames.latest() {
                let seq = frame.seq;
                let sig = frame.luma_sig.clone();
                tokio::task::spawn_blocking(move || {
                    encode_ruled_roi_crop_jpeg(&frame, x1, y1, x2, y2, 960, 1280, 82)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .map(|bytes| LiveSnapshot {
                    seq,
                    luma_sig: sig,
                    jpeg: Arc::new(bytes),
                    ax_text: Some(format!(
                        "[局部放大 ROI=({x1:.0},{y1:.0})-({x2:.0},{y2:.0}) {reason}] 外框刻度即为全局 0–1000 坐标，请据此看清文字或小按钮后直接执行。"
                    )),
                    ax_snap,
                    focus_crop: None,
                    is_zero_ax_visual: true,
                })
            } else {
                None
            };
            let output = if crop_snap.is_some() {
                "Zoomed crop attached."
            } else {
                "ERROR: No frame available to zoom."
            };
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: false,
                done_summary: String::new(),
                confirm_denied: None,
                output: output.into(),
                post_snapshot: crop_snap,
            });
            return;
        }

        // A queued pointer call was planned on an older frame. If an earlier call in the same
        // response changed the screen, its coordinates and AX ids no longer apply.
        if queued
            && is_pointer_action(&call.action)
            && view.as_ref().is_some_and(|v| screen_moved(v, &frames))
        {
            let post_snapshot =
                capture_live_desktop_snapshot(&frames, &live_ax, rtt_ms, enable_ax).await;
            let _ = done_tx.send(ToolCompletion {
                generation,
                call_id: call.id,
                is_done: false,
                done_summary: String::new(),
                confirm_denied: None,
                output: SKIP_SCREEN_MOVED.into(),
                post_snapshot,
            });
            return;
        }

        let desc = call.action.short_description();
        bridge::set_status(PillStatusCode::Executing, &desc);
        bridge::append_log(&format!("[ACT] OpenAI 实时 · {desc}"));

        let before_sig = frames
            .latest()
            .map(|f| f.luma_sig.clone())
            .unwrap_or_default();

        let ax_snap = view.as_ref().and_then(|v| v.ax_snap.clone());
        let gate = confirm.with_luma_sig(view.as_ref().map(|v| v.luma_sig.clone()));
        let res = dispatch_live_action_raw(
            &frames,
            abort_exec.clone(),
            &call.action,
            speed,
            mode,
            ax_snap,
            gate,
        )
        .await;
        if abort_exec.load(Ordering::Acquire) {
            return;
        }

        if let Err(err) = &res {
            if err
                .chain()
                .any(|c| c.is::<crate::orchestrator::continuity::Attention>())
            {
                let msg = err.to_string();
                let _ = done_tx.send(ToolCompletion {
                    generation,
                    call_id: call.id,
                    is_done: false,
                    done_summary: String::new(),
                    confirm_denied: Some(msg.clone()),
                    output: format!("ERROR: {msg}"),
                    post_snapshot: None,
                });
                return;
            }
        }

        if !before_sig.is_empty() && !matches!(call.action, AgentAction::Wait { .. }) {
            let _ = frames.wait_for_settle(&before_sig, 25, 45, 220).await;
        }
        if abort_exec.load(Ordering::Acquire) {
            return;
        }
        let post_snapshot =
            capture_live_desktop_snapshot(&frames, &live_ax, rtt_ms, enable_ax).await;
        let output = match res {
            Ok(msg) => msg,
            Err(err) => {
                bridge::append_log(&format!("[WARN] OpenAI 实时动作失败: {err}"));
                format!(
                    "ERROR: {err}. Inspect the updated desktop frame and AX_TREE to self-correct."
                )
            }
        };

        let _ = done_tx.send(ToolCompletion {
            generation,
            call_id: call.id,
            is_done: false,
            done_summary: String::new(),
            confirm_denied: None,
            output,
            post_snapshot,
        });
    });

    RunningTool {
        call_id,
        abort,
        handle,
    }
}

enum AbortSource {
    /// Voice session: a fresh flag per tool, published so typed input can abort it.
    PerTool(Arc<parking_lot::Mutex<Arc<AtomicBool>>>),
    /// Typed goal: the task's stop token.
    Shared(Arc<AtomicBool>),
}

impl AbortSource {
    fn next(&self) -> Arc<AtomicBool> {
        match self {
            Self::PerTool(slot) => {
                let flag = Arc::new(AtomicBool::new(false));
                *slot.lock() = flag.clone();
                flag
            }
            Self::Shared(token) => token.clone(),
        }
    }
}

enum DoneOutcome {
    Stale,
    Continue,
    Finished(String),
    ConfirmDenied(String),
    BudgetExceeded,
}

/// Tool scheduling for one Realtime session. Keeps every call bound to the snapshot the model
/// saw, holds queued calls while the user is speaking, enforces per-turn step limits and
/// step-by-step confirmation, and never issues `response.create` while a response is still streaming.
struct RtDriver {
    transport: OpenAiRealtimeTransport,
    frames: FrameHub,
    live_ax: Arc<AxEngine>,
    speed: ActionSpeed,
    mode: OperatingMode,
    enable_ax: bool,
    done_tx: mpsc::UnboundedSender<ToolCompletion>,
    abort: AbortSource,
    confirm: LiveConfirmGate,
    actions_executed: usize,
    max_actions: usize,
    /// Last snapshot sent to the server: what the model currently sees.
    latest_snap: Arc<parking_lot::Mutex<Option<LiveSnapshot>>>,
    pending: VecDeque<BoundCall>,
    running: Option<RunningTool>,
    generation: u64,
    response_active: bool,
    deferred_trigger: bool,
    held: bool,
    calls_in_response: usize,
    post: Option<LiveSnapshot>,
}

impl RtDriver {
    fn exec_env(&self, view: Option<LiveSnapshot>, queued: bool) -> ToolExecEnv {
        ToolExecEnv {
            frames: self.frames.clone(),
            live_ax: self.live_ax.clone(),
            speed: self.speed,
            mode: self.mode,
            enable_ax: self.enable_ax,
            rtt_ms: self.transport.rtt_ms(),
            view,
            queued,
            confirm: self.confirm.clone(),
        }
    }

    fn set_confirm(&mut self, confirm: LiveConfirmGate) {
        self.confirm = confirm;
    }

    fn reset_turn_budget(&mut self) {
        self.actions_executed = 0;
    }

    /// Attempts to spawn `bound`. Returns `false` when the per-turn action
    /// budget has already been exhausted (leaving `bound` unexecuted).
    fn try_spawn(&mut self, bound: BoundCall) -> bool {
        let is_done = matches!(bound.call.action, AgentAction::Done { .. });
        if !is_done {
            if self.actions_executed >= self.max_actions {
                let _ = self.transport.send_tool_output(
                    bound.call.id,
                    "Max action limit reached.",
                    false,
                );
                return false;
            }
            self.actions_executed += 1;
        }
        let queued = self.calls_in_response > 0;
        self.calls_in_response += 1;
        let env = self.exec_env(bound.view, queued);
        let abort = self.abort.next();
        self.running = Some(spawn_tool_execution(
            self.generation,
            bound.call,
            env,
            self.done_tx.clone(),
            abort,
        ));
        true
    }

    /// A new model response starts now (the caller sends the trigger).
    fn begin_response(&mut self) {
        self.response_active = true;
        self.deferred_trigger = false;
        self.calls_in_response = 0;
    }

    fn push_snapshot(&self, snap: LiveSnapshot, trigger: bool) {
        let jpeg = snap.jpeg.clone();
        let ctx = snap.ax_text.clone();
        *self.latest_snap.lock() = Some(snap);
        let _ = self.transport.send_desktop_snapshot(jpeg, ctx, trigger);
    }

    /// Enqueues or immediately starts a tool call. Returns `true` when the
    /// per-turn action budget was exceeded and remaining work was cancelled.
    fn on_tool_call(&mut self, call: LiveToolCall) -> bool {
        let view = self.latest_snap.lock().clone();
        let bound = BoundCall { call, view };
        if self.running.is_none() && !self.held {
            if !self.try_spawn(bound) {
                self.cancel("Max action limit reached.");
                return true;
            }
        } else {
            self.pending.push_back(bound);
        }
        false
    }

    fn on_tool_done(&mut self, done: ToolCompletion) -> DoneOutcome {
        if done.generation != self.generation {
            return DoneOutcome::Stale;
        }
        self.running = None;
        if let Some(reason) = done.confirm_denied {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            return DoneOutcome::ConfirmDenied(reason);
        }
        if done.is_done {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            while let Some(extra) = self.pending.pop_front() {
                let _ = self.transport.send_tool_output(
                    extra.call.id,
                    "Skipped after completion.",
                    false,
                );
            }
            self.post = None;
            return DoneOutcome::Finished(done.done_summary);
        }
        if let Some(snap) = done.post_snapshot {
            self.post = Some(snap);
        }
        if self.held {
            // The user is speaking; the next response starts when they stop.
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            return DoneOutcome::Continue;
        }
        if let Some(next) = self.pending.pop_front() {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            if !self.try_spawn(next) {
                return DoneOutcome::BudgetExceeded;
            }
            return DoneOutcome::Continue;
        }
        if self.actions_executed >= self.max_actions {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            return DoneOutcome::BudgetExceeded;
        }
        // Batch finished: show the model the result, then ask for the next step.
        if let Some(snap) = self.post.take() {
            self.push_snapshot(snap, false);
        }
        if self.response_active {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, false);
            self.deferred_trigger = true;
        } else {
            let _ = self
                .transport
                .send_tool_output(done.call_id, done.output, true);
            self.begin_response();
        }
        DoneOutcome::Continue
    }

    /// Returns true when the session is idle (nothing running, queued or about to be triggered).
    fn on_response_done(&mut self, status: &str) -> bool {
        // A cancelled response may report after the next one was already requested; it must
        // not clear the active flag of the newer response.
        if status == "cancelled" {
            return false;
        }
        self.response_active = false;
        if self.deferred_trigger && self.running.is_none() && self.pending.is_empty() && !self.held
        {
            let _ = self.transport.trigger_response();
            self.begin_response();
            return false;
        }
        self.running.is_none() && self.pending.is_empty() && !self.deferred_trigger
    }

    fn cancel(&mut self, reason: &str) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(active) = self.running.take() {
            active.abort.store(true, Ordering::Release);
            active.handle.abort();
            let _ = self
                .transport
                .send_tool_output(active.call_id, reason, false);
        }
        while let Some(queued) = self.pending.pop_front() {
            let _ = self
                .transport
                .send_tool_output(queued.call.id, reason, false);
        }
        self.post = None;
        self.deferred_trigger = false;
        self.transport.cancel_response();
        self.response_active = false;
    }

    fn shutdown(&mut self) {
        if let Some(active) = self.running.take() {
            active.abort.store(true, Ordering::Release);
            active.handle.abort();
        }
    }

    /// The server refused a trigger because a response was still active: retry after it ends.
    fn on_error(&mut self, err: &str) {
        if err.contains("conversation_already_has_active_response") {
            self.response_active = true;
            self.deferred_trigger = true;
        }
    }
}

async fn run_persistent_voice_session(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
    mut cmd_rx: mpsc::UnboundedReceiver<LiveUserCmd>,
    alive: Arc<AtomicBool>,
    shared_abort: Arc<parking_lot::Mutex<Arc<AtomicBool>>>,
) {
    let _interaction = bridge::InteractionRate::request();

    bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 全双工");
    bridge::append_log(&format!(
        "[NET] 连接 OpenAI 全双工实时会话 · {} ({})",
        settings.openai_model, settings.openai_base_url
    ));

    let cfg = OpenAiRealtimeConfig {
        base_url: settings.openai_base_url.clone(),
        model: settings.openai_model.clone(),
        instructions: build_openai_realtime_prompt(
            settings.operating_mode,
            &settings.custom_instructions,
        ),
        tools: realtime_tools_schema(settings.operating_mode, settings.enable_ax_tree),
        enable_audio_input: true,
        auto_create_response: false,
        require_tool_call: settings.operating_mode == OperatingMode::Live,
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };

    let mut preconnect_audio: Vec<f32> = Vec::new();
    let mut preconnect_texts: Vec<String> = Vec::new();
    let connect_fut = openai_realtime::connect(&api_key, cfg);
    tokio::pin!(connect_fut);
    let mut session = loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => match cmd {
                Some(LiveUserCmd::Audio(samples)) => {
                    preconnect_audio.extend_from_slice(&samples);
                    if preconnect_audio.len() > PRECONNECT_AUDIO_SAMPLES {
                        let drop_n = preconnect_audio.len() - PRECONNECT_AUDIO_SAMPLES;
                        preconnect_audio.drain(..drop_n);
                    }
                }
                Some(LiveUserCmd::Text(text)) => preconnect_texts.push(text),
                Some(LiveUserCmd::Shutdown) | None => return,
            },
            res = &mut connect_fut => match res {
                Ok(s) => break s,
                Err(err) => {
                    if alive.load(Ordering::Acquire) {
                        let msg = format!("OpenAI 实时连接失败: {err}");
                        bridge::append_log(&format!("[ERR] {msg}"));
                        rt.on_openai_live_closed(Some(&msg));
                    }
                    return;
                }
            },
        }
    };

    if !alive.load(Ordering::Acquire) {
        session.transport.close();
        return;
    }

    let transport = session.transport.clone();
    bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
    bridge::append_log(&format!(
        "[AUDIO] OpenAI 全双工语音与桌面流就绪 · {} (RTT ~{}ms, 15-30fps)",
        settings.openai_model,
        transport.rtt_ms()
    ));

    let Some((more_audio, more_texts)) = drain_preconnect(&mut cmd_rx) else {
        transport.close();
        return;
    };
    preconnect_audio.extend_from_slice(&more_audio);
    if preconnect_audio.len() > PRECONNECT_AUDIO_SAMPLES {
        let drop_n = preconnect_audio.len() - PRECONNECT_AUDIO_SAMPLES;
        preconnect_audio.drain(..drop_n);
    }
    preconnect_texts.extend(more_texts);
    let early_audio = preconnect_audio;
    let early_texts = preconnect_texts;
    if !early_audio.is_empty() {
        let _ = transport.send_audio_f32_16k(&early_audio);
    }

    let base_ask_each = crate::safety::ask_each(&settings.custom_instructions);
    let max_actions = effective_step_budget(settings.max_steps_per_turn);
    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
    let mut driver = RtDriver {
        transport: transport.clone(),
        frames: rt.frames.clone(),
        live_ax: rt.live_ax.clone(),
        speed: settings.action_speed,
        mode: settings.operating_mode,
        enable_ax: settings.enable_ax_tree,
        done_tx: tool_done_tx,
        abort: AbortSource::PerTool(shared_abort),
        confirm: LiveConfirmGate::for_runtime_voice(
            Arc::clone(&rt),
            base_ask_each,
            settings.confirm_countdown_secs,
        ),
        actions_executed: 0,
        max_actions,
        latest_snap: Arc::new(parking_lot::Mutex::new(None)),
        pending: VecDeque::new(),
        running: None,
        generation: 1,
        response_active: false,
        deferred_trigger: false,
        held: false,
        calls_in_response: 0,
        post: None,
    };
    let mut pre_upload_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut pending_text = String::new();
    let mut disconnect_reason: Option<String> = None;
    if let Some(text) = early_texts.into_iter().last() {
        driver.set_confirm(LiveConfirmGate::for_runtime_voice(
            Arc::clone(&rt),
            base_ask_each || crate::safety::ask_each(&text),
            settings.confirm_countdown_secs,
        ));
        driver.reset_turn_budget();
        let _ = transport.send_user_text(&text, true);
        driver.begin_response();
    }

    while alive.load(Ordering::Acquire) {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some(LiveUserCmd::Audio(samples)) => {
                        let _ = transport.send_audio_f32_16k(&samples);
                    }
                    Some(LiveUserCmd::Text(text)) => {
                        driver.cancel("Interrupted by user message. Obey the latest user intent.");
                        driver.set_confirm(LiveConfirmGate::for_runtime_voice(
                            Arc::clone(&rt),
                            base_ask_each || crate::safety::ask_each(&text),
                            settings.confirm_countdown_secs,
                        ));
                        driver.reset_turn_budget();
                        bridge::show_answer("");
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Thinking, "理解并观察桌面");
                        bridge::append_log(&format!("[DONE] OpenAI 实时 · {text}"));

                        // Capture off the select! loop so audio and inbound events never stall.
                        let frames = rt.frames.clone();
                        let live_ax = rt.live_ax.clone();
                        let tx = transport.clone();
                        let snap_slot = driver.latest_snap.clone();
                        let enable_ax = settings.enable_ax_tree;
                        driver.begin_response();
                        pre_upload_task = Some(tokio::spawn(async move {
                            if let Some(snap) =
                                capture_live_desktop_snapshot(&frames, &live_ax, tx.rtt_ms(), enable_ax)
                                    .await
                            {
                                let jpeg = snap.jpeg.clone();
                                let ctx = snap.ax_text.clone();
                                *snap_slot.lock() = Some(snap);
                                let _ = tx.send_desktop_snapshot(jpeg, ctx, false);
                            }
                            let _ = tx.send_user_text(&text, true);
                        }));
                    }
                    Some(LiveUserCmd::Shutdown) | None => break,
                }
            }
            done = tool_done_rx.recv() => {
                let Some(done) = done else {
                    break;
                };
                match driver.on_tool_done(done) {
                    DoneOutcome::Stale => {}
                    DoneOutcome::ConfirmDenied(reason) => {
                        driver.cancel(&reason);
                        bridge::append_log(&format!("[SYS] OpenAI 实时 · {reason}"));
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                    }
                    DoneOutcome::BudgetExceeded => {
                        bridge::append_log(&format!(
                            "已达单次任务最大动作上限（{}），自动结束",
                            driver.max_actions
                        ));
                        driver.cancel("Max action limit reached.");
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                    }
                    DoneOutcome::Finished(summary) => {
                        driver.set_confirm(LiveConfirmGate::for_runtime_voice(
                            Arc::clone(&rt),
                            base_ask_each,
                            settings.confirm_countdown_secs,
                        ));
                        let reply = if summary.is_empty() {
                            pending_text.trim().to_owned()
                        } else {
                            summary
                        };
                        if !reply.is_empty() {
                            bridge::show_answer(&reply);
                            rt.speak_reply_if_enabled(&reply);
                        }
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                    }
                    DoneOutcome::Continue => {
                        if !driver.held {
                            bridge::set_status(PillStatusCode::Thinking, "核对桌面并继续");
                        }
                    }
                }
            }
            ev = session.events.recv() => {
                let Some(ev) = ev else {
                    disconnect_reason = Some("OpenAI 实时连接已断开".into());
                    break;
                };
                match ev {
                    OpenAiRealtimeEvent::SessionReady => {}
                    OpenAiRealtimeEvent::SpeechStarted => {
                        // Hold queued actions while the user speaks; the running one finishes.
                        // Nothing is cancelled on the speech signal alone, so noise costs a short
                        // pause instead of the whole task.
                        driver.held = true;
                        rt.stop_voice_reply();
                        bridge::show_answer("");
                        bridge::set_status(PillStatusCode::Listening, "正在聆听");

                        // Pre-capture & pre-upload while the user is still speaking so
                        // `SpeechStopped` can trigger `response.create` without capture delay.
                        let frames = rt.frames.clone();
                        let live_ax = rt.live_ax.clone();
                        let tx = transport.clone();
                        let snap_slot = driver.latest_snap.clone();
                        let enable_ax = settings.enable_ax_tree;
                        pre_upload_task = Some(tokio::spawn(async move {
                            if let Some(snap) =
                                capture_live_desktop_snapshot(&frames, &live_ax, tx.rtt_ms(), enable_ax)
                                    .await
                            {
                                let jpeg = snap.jpeg.clone();
                                let ctx = snap.ax_text.clone();
                                *snap_slot.lock() = Some(snap);
                                let _ = tx.send_desktop_snapshot(jpeg, ctx, false);
                            }
                        }));
                    }
                    OpenAiRealtimeEvent::SpeechStopped => {
                        driver.held = false;
                        driver.cancel("Paused while the user spoke. Re-plan with the user's latest words; if it was only noise, continue the task.");
                        driver.reset_turn_budget();
                        pending_text.clear();
                        bridge::set_status(PillStatusCode::Thinking, "理解并执行中");
                        driver.begin_response();
                        let pre_fresh = {
                            let guard = driver.latest_snap.lock();
                            match guard.as_ref() {
                                Some(pre) => !screen_moved(pre, &rt.frames),
                                None => false,
                            }
                        };
                        if pre_fresh && pre_upload_task.as_ref().is_none_or(|t| t.is_finished()) {
                            let _ = transport.trigger_response();
                        } else {
                            let prior = pre_upload_task.take();
                            let frames = rt.frames.clone();
                            let live_ax = rt.live_ax.clone();
                            let tx = transport.clone();
                            let snap_slot = driver.latest_snap.clone();
                            let enable_ax = settings.enable_ax_tree;
                            pre_upload_task = Some(tokio::spawn(async move {
                                if let Some(h) = prior {
                                    let _ = h.await;
                                }
                                let changed = snap_slot
                                    .lock()
                                    .as_ref()
                                    .is_none_or(|pre| screen_moved(pre, &frames));
                                if changed {
                                    if let Some(snap) = capture_live_desktop_snapshot(
                                        &frames,
                                        &live_ax,
                                        tx.rtt_ms(),
                                        enable_ax,
                                    )
                                    .await
                                    {
                                        let jpeg = snap.jpeg.clone();
                                        let ctx = snap.ax_text.clone();
                                        *snap_slot.lock() = Some(snap);
                                        let _ = tx.send_desktop_snapshot(jpeg, ctx, true);
                                        return;
                                    }
                                }
                                let _ = tx.trigger_response();
                            }));
                        }
                    }
                    OpenAiRealtimeEvent::InputTranscript { text, is_final } => {
                        if is_final {
                            if crate::safety::ask_each(&text) {
                                driver.set_confirm(LiveConfirmGate::for_runtime_voice(
                                    Arc::clone(&rt),
                                    true,
                                    settings.confirm_countdown_secs,
                                ));
                            }
                            bridge::append_log(&format!("[VOICE] {text}"));
                        }
                    }
                    OpenAiRealtimeEvent::TextDelta(delta) => {
                        pending_text.push_str(&delta);
                    }
                    OpenAiRealtimeEvent::ToolCallReady(call) => {
                        if driver.on_tool_call(call) {
                            bridge::append_log(&format!(
                                "已达单次任务最大动作上限（{}），自动结束",
                                driver.max_actions
                            ));
                            pending_text.clear();
                            bridge::set_status(
                                PillStatusCode::Listening,
                                "OpenAI 全双工 · 聆听中",
                            );
                        }
                    }
                    OpenAiRealtimeEvent::ResponseDone { status } => {
                        if driver.on_response_done(&status) && !driver.held {
                            let trimmed = pending_text.trim();
                            if !trimmed.is_empty() && status == "completed" {
                                bridge::show_answer(trimmed);
                                rt.speak_reply_if_enabled(trimmed);
                            }
                            pending_text.clear();
                            bridge::set_status(PillStatusCode::Listening, "OpenAI 全双工 · 聆听中");
                        }
                    }
                    OpenAiRealtimeEvent::Error(err) => {
                        driver.on_error(&err);
                        bridge::append_log(&format!("[WARN] OpenAI 实时 · {err}"));
                    }
                    OpenAiRealtimeEvent::Closed(reason) => {
                        disconnect_reason = Some(format!("OpenAI 实时连接已关闭: {reason}"));
                        break;
                    }
                }
            }
        }
    }

    if let Some(t) = pre_upload_task.take() {
        t.abort();
    }
    driver.shutdown();
    transport.close();

    if alive.load(Ordering::Acquire) {
        if let Some(reason) = disconnect_reason {
            bridge::append_log(&format!("[WARN] {reason}"));
            rt.on_openai_live_closed(Some(&reason));
        } else {
            rt.on_openai_live_closed(None);
        }
    }
}

/// Opens 100% online streaming transcription:
/// 1. Native WebRTC (`str0m` UDP Opus 48 kHz + `oai-events` DataChannel) — immune to TCP EOFs.
/// 2. Online WebSocket `gpt-live-transcribe` (if the current network blocks UDP 3478).
/// 3. Online WebSocket server-VAD turn transcription (custom proxies without `?intent=transcription`).
///
/// Never degrades to local/offline chunked fallback models.
async fn connect_ears(
    api_key: &SecretKey,
    settings: &Settings,
) -> Result<(OpenAiRealtimeSession, bool)> {
    // Priority 1: Native WebRTC UDP Opus + DataChannel (lowest latency, ~24 kbps, jitter-tolerant),
    // raced against online WebSocket (happy-eyeballs): if WebRTC is not ready within
    // `WEBRTC_HEAD_START`, the WS live transcription connect starts in parallel and whichever
    // becomes ready first wins. The losing WebRTC attempt is dropped and closes itself cleanly.
    // Skip WebRTC entirely while a recent UDP 3478 timeout flagged a UDP-restricted network.
    let opus = if openai_webrtc::is_udp_temporarily_skipped() {
        None
    } else {
        bridge::OpusStreamEncoder::new(24_000)
    };
    if let Some(mut opus) = opus {
        let rtc_fut = openai_webrtc::connect_transcription_webrtc(
            api_key,
            &settings.openai_base_url,
            DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
            move |frame_16k| opus.encode_16k_frame_20ms(frame_16k),
        );
        tokio::pin!(rtc_fut);
        let head_start = tokio::time::sleep(WEBRTC_HEAD_START);
        tokio::pin!(head_start);
        let mut rtc_failed = tokio::select! {
            biased;
            res = &mut rtc_fut => match res {
                Ok(s) => return Ok((s, true)),
                Err(err) => {
                    bridge::append_log(&format!(
                        "[WARN] WebRTC UDP 语音建链未通（{err}），自动切至线上 WebSocket 实时听写"
                    ));
                    true
                }
            },
            _ = &mut head_start => false,
        };
        if !rtc_failed {
            let ws_fut = openai_realtime::connect_live_transcription(
                api_key,
                &settings.openai_base_url,
                DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
            );
            tokio::pin!(ws_fut);
            let mut ws_failed = false;
            while !(rtc_failed && ws_failed) {
                tokio::select! {
                    res = &mut rtc_fut, if !rtc_failed => match res {
                        Ok(s) => return Ok((s, true)),
                        Err(err) => {
                            rtc_failed = true;
                            bridge::append_log(&format!(
                                "[WARN] WebRTC UDP 语音建链未通（{err}），等待线上 WebSocket"
                            ));
                        }
                    },
                    res = &mut ws_fut, if !ws_failed => match res {
                        Ok(s) => {
                            if !rtc_failed {
                                bridge::append_log(
                                    "[NET] WebSocket 先于 WebRTC 就绪，采用 WebSocket 实时听写",
                                );
                            }
                            return Ok((s, true));
                        }
                        Err(err) => {
                            ws_failed = true;
                            bridge::append_log(&format!(
                                "[WARN] 逐字实时听写（WebSocket）不可用（{err}）"
                            ));
                        }
                    },
                }
            }
            return connect_vad_ears(api_key, settings).await;
        }
    }

    // Priority 2: Online WebSocket continuous live transcription (`gpt-live-transcribe`).
    match openai_realtime::connect_live_transcription(
        api_key,
        &settings.openai_base_url,
        DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
    )
    .await
    {
        Ok(s) => return Ok((s, true)),
        Err(err) => bridge::append_log(&format!(
            "[WARN] 逐字实时听写不可用（{err}），改用线上分句转写"
        )),
    }
    connect_vad_ears(api_key, settings).await
}

/// Priority 3: Online WebSocket server-VAD transcription for compatible proxies.
async fn connect_vad_ears(
    api_key: &SecretKey,
    settings: &Settings,
) -> Result<(OpenAiRealtimeSession, bool)> {
    let cfg = OpenAiRealtimeConfig {
        base_url: settings.openai_base_url.clone(),
        model: STREAMING_EARS_MODEL.to_owned(),
        instructions: "Transcription only. Do not generate responses.".into(),
        tools: vec![],
        enable_audio_input: true,
        auto_create_response: false,
        require_tool_call: false,
        transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
    };
    Ok((openai_realtime::connect(api_key, cfg).await?, false))
}

/// Reconnect backoff schedule (ms) keeping voice 100% online without ever falling back locally.
fn online_reconnect_delay(attempt: u32) -> Duration {
    match attempt {
        0 => Duration::ZERO,
        1 => Duration::from_millis(150),
        2 => Duration::from_millis(500),
        3 => Duration::from_millis(1200),
        _ => Duration::from_millis(2000),
    }
}

/// Hold only a complete opening. After a long outage the last four seconds
/// alone can reverse the meaning of an instruction whose prefix was lost.
#[derive(Default)]
struct OpeningAudio {
    samples: Vec<f32>,
    overflow: bool,
}

impl OpeningAudio {
    fn push(&mut self, samples: &[f32]) {
        if samples.len() > PRECONNECT_AUDIO_SAMPLES - self.samples.len() {
            self.overflow = true;
            self.samples.clear();
        } else if !self.overflow {
            self.samples.extend_from_slice(samples);
        }
    }

    fn take(&mut self) -> Option<Vec<f32>> {
        let buffer = std::mem::take(self);
        (!buffer.overflow).then_some(buffer.samples)
    }
}

/// Buffer incoming mic audio while connecting and stop promptly on Shutdown.
async fn connect_ears_while_buffering(
    api_key: &SecretKey,
    settings: &Settings,
    cmd_rx: &mut mpsc::UnboundedReceiver<LiveUserCmd>,
    buffered_audio: &mut OpeningAudio,
) -> Option<Result<(OpenAiRealtimeSession, bool)>> {
    let connect_fut = connect_ears(api_key, settings);
    tokio::pin!(connect_fut);
    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => match cmd {
                Some(LiveUserCmd::Audio(samples)) => buffered_audio.push(&samples),
                Some(LiveUserCmd::Text(_)) => {}
                Some(LiveUserCmd::Shutdown) | None => return None,
            },
            res = &mut connect_fut => return Some(res),
        }
    }
}

/// Sleeps for `dur` while buffering incoming mic audio and exiting early on `Shutdown`.
async fn sleep_while_buffering(
    dur: Duration,
    cmd_rx: &mut mpsc::UnboundedReceiver<LiveUserCmd>,
    buffered_audio: &mut OpeningAudio,
) -> bool {
    if dur.is_zero() {
        return true;
    }
    let sleep = tokio::time::sleep(dur);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            cmd = cmd_rx.recv() => match cmd {
                Some(LiveUserCmd::Audio(samples)) => buffered_audio.push(&samples),
                Some(LiveUserCmd::Text(_)) => {}
                Some(LiveUserCmd::Shutdown) | None => return false,
            },
            _ = &mut sleep => return true,
        }
    }
}

async fn run_streaming_ears_session(
    rt: Arc<DoudiveRuntime>,
    api_key: SecretKey,
    settings: Settings,
    mut cmd_rx: mpsc::UnboundedReceiver<LiveUserCmd>,
    alive: Arc<AtomicBool>,
) {
    let _interaction = bridge::InteractionRate::request();
    let mut pending_audio = OpeningAudio::default();
    let mut reconnect_attempt: u32 = 0;

    'online: while alive.load(Ordering::Acquire) {
        // Fast path on initial turn: claim pre-warmed virgin WebRTC/WS standby session (~0ms!).
        let cached = if reconnect_attempt == 0 {
            let mut guard = rt.warm_ears_ws.lock().await;
            match guard.take() {
                Some(w)
                    if w.base_url == settings.openai_base_url
                        && w.last_used.elapsed() < WARM_SESSION_TTL
                        && w.session.is_alive() =>
                {
                    Some((w.session, w.live))
                }
                Some(stale) => {
                    stale.session.transport.close();
                    None
                }
                None => None,
            }
        } else {
            None
        };

        let (mut session, live, from_cache) = if let Some((s, is_live)) = cached {
            let warm_rt = rt.clone();
            let warm_key = api_key.clone();
            let warm_settings = settings.clone();
            tokio::spawn(async move {
                ensure_warm_responses_ws(&warm_rt, &warm_key, &warm_settings).await;
            });
            (s, is_live, true)
        } else {
            let delay = online_reconnect_delay(reconnect_attempt);
            if reconnect_attempt > 0 {
                bridge::set_status(PillStatusCode::Thinking, "语音重连中 · 急停请点停止");
                bridge::append_log(&format!(
                    "[NET] 线上语音第 {reconnect_attempt} 次自动重连（WebRTC 优先）…"
                ));
            } else {
                bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 线上语音");
            }
            if !sleep_while_buffering(delay, &mut cmd_rx, &mut pending_audio).await {
                break 'online;
            }
            if !alive.load(Ordering::Acquire) {
                break 'online;
            }
            let warm_rt = rt.clone();
            let warm_key = api_key.clone();
            let warm_settings = settings.clone();
            tokio::spawn(async move {
                ensure_warm_responses_ws(&warm_rt, &warm_key, &warm_settings).await;
            });
            match connect_ears_while_buffering(&api_key, &settings, &mut cmd_rx, &mut pending_audio)
                .await
            {
                Some(Ok((s, is_live))) => (s, is_live, false),
                Some(Err(err)) => {
                    reconnect_attempt = reconnect_attempt.saturating_add(1);
                    bridge::append_log(&format!(
                        "[WARN] 线上语音连接失败（{err}），继续自动重连（不降级本地模型）"
                    ));
                    continue 'online;
                }
                None => break 'online,
            }
        };

        if !alive.load(Ordering::Acquire) {
            session.transport.close();
            break 'online;
        }

        let transport = session.transport.clone();
        let proto_tag = if transport.is_webrtc() {
            "WebRTC UDP Opus"
        } else {
            "WebSocket"
        };
        bridge::set_status(
            PillStatusCode::Listening,
            if transport.is_webrtc() {
                "WebRTC 边说边做 · 聆听中"
            } else {
                "OpenAI 边说边做 · 聆听中"
            },
        );
        bridge::append_log(&format!(
            "[AUDIO] OpenAI 线上语音就绪（{}{proto_tag} · {}）→ {} · RTT ~{}ms",
            if from_cache { "预热秒连 · " } else { "" },
            if live {
                "逐字实时听写"
            } else {
                "分句转写"
            },
            settings.openai_model,
            transport.rtt_ms()
        ));

        let mut near_gate = NearFieldGate::new();
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                LiveUserCmd::Audio(samples) => pending_audio.push(&samples),
                LiveUserCmd::Text(_) => {}
                LiveUserCmd::Shutdown => {
                    transport.close();
                    break 'online;
                }
            }
        }
        if let Some(to_send) = pending_audio.take() {
            let filtered = if live {
                near_gate.filter_preconnect(&to_send)
            } else {
                to_send
            };
            // Push pre-connect speech in 400ms chunks (<=10 entries for 4s) so the 25-entry
            // drop-oldest queue never evicts the opening syllable on cold connect.
            for chunk in filtered.chunks(6400) {
                if !alive.load(Ordering::Acquire) {
                    transport.close();
                    break 'online;
                }
                let _ = transport.send_audio_f32_16k(chunk);
            }
        } else {
            bridge::append_log("[NET] 连接期间语音超过缓存上限，已丢弃不完整片段");
            bridge::set_status(PillStatusCode::Listening, "语音已连接 · 请重说刚才的指令");
        }

        // Live transcription streams words with punctuation while the user talks. Each finished
        // clause goes to the agent immediately; a trailing clause flushes after a short silence.
        let (lost, _) = tokio::sync::watch::channel(false);
        let mut clause = String::new();
        let mut last_delta = Instant::now();
        let mut connected_at = Instant::now();
        let mut user_stopped = false;

        while alive.load(Ordering::Acquire) {
            let task_active = rt.agent_inbox.lock().is_some();
            let flush_delay = clause_idle_flush_delay(task_active, clause.trim());
            let flush_at = tokio::time::Instant::from_std(last_delta + flush_delay);
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(LiveUserCmd::Audio(samples)) => {
                            if live {
                                let gated = near_gate.process(&samples);
                                if near_gate.should_transmit() {
                                    let _ = transport.send_audio_f32_16k(&gated);
                                }
                            } else {
                                let _ = transport.send_audio_f32_16k(&samples);
                            }
                        }
                        Some(LiveUserCmd::Text(_)) => {}
                        Some(LiveUserCmd::Shutdown) | None => {
                            user_stopped = true;
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(flush_at), if !clause.trim().is_empty() => {
                    let text = std::mem::take(&mut clause);
                    let trimmed = text.trim();
                    let active_now = rt.agent_inbox.lock().is_some();
                    if should_flush_idle_clause(trimmed, active_now) {
                        rt.deliver_streaming_clause(&alive, &lost, trimmed);
                    }
                }
                ev = session.events.recv() => {
                    let Some(ev) = ev else {
                        bridge::append_log("[WARN] 线上语音事件流结束，立即自动重连…");
                        break;
                    };
                    match ev {
                        OpenAiRealtimeEvent::SessionReady => {
                            connected_at = Instant::now();
                        }
                        OpenAiRealtimeEvent::SpeechStarted => {
                            rt.stop_voice_reply();
                            bridge::show_answer("");
                            bridge::set_status(PillStatusCode::Listening, "正在聆听");
                        }
                        OpenAiRealtimeEvent::InputTranscript { text, is_final } => {
                            if live && !is_final {
                                if clause.trim().is_empty() && text.chars().any(char::is_alphanumeric) {
                                    begin_flagship_input(&rt);
                                }
                                clause.push_str(&text);
                                last_delta = Instant::now();
                                while let Some(done) = take_clause(&mut clause) {
                                    rt.deliver_streaming_clause(&alive, &lost, &done);
                                }
                            } else if is_final && !live {
                                rt.deliver_streaming_clause(&alive, &lost, text.trim());
                            }
                        }
                        OpenAiRealtimeEvent::Error(err) => {
                            bridge::append_log(&format!("[WARN] OpenAI 语音 · {err}"));
                        }
                        OpenAiRealtimeEvent::Closed(reason) => {
                            if alive.load(Ordering::Acquire) {
                                bridge::append_log(&format!(
                                    "[WARN] OpenAI 线上语音断开（{reason}），立即自动重连…"
                                ));
                            }
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }

        // A dropped socket or a manual stop is not an utterance boundary.
        // Never turn an incomplete tail into a fresh task.
        if !user_stopped && alive.load(Ordering::Acquire) && lost.send(true).is_ok() {
            bridge::append_log("[NET] 语音中断，暂停由本次语音连接启动的操作");
        }
        transport.close();

        if user_stopped || !alive.load(Ordering::Acquire) {
            // Only replenish a healthy session. Stopping during a failed
            // reconnect must not immediately trigger another connection.
            rt.prewarm_openai_connections();
            break 'online;
        }
        // Reset backoff if the previous session stayed healthy for >15 seconds.
        if connected_at.elapsed() >= Duration::from_secs(15) {
            reconnect_attempt = 1;
        } else {
            reconnect_attempt = reconnect_attempt.saturating_add(1).max(1);
        }
    }
}

/// Collects what the user said or typed while the socket was connecting, so the first words
/// after pressing the mic are not lost. Returns `None` if a shutdown was requested.
fn drain_preconnect(
    cmd_rx: &mut mpsc::UnboundedReceiver<LiveUserCmd>,
) -> Option<(Vec<f32>, Vec<String>)> {
    let mut audio: Vec<f32> = Vec::new();
    let mut texts = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        match cmd {
            LiveUserCmd::Audio(samples) => audio.extend_from_slice(&samples),
            LiveUserCmd::Text(text) => texts.push(text),
            LiveUserCmd::Shutdown => return None,
        }
    }
    if audio.len() > PRECONNECT_AUDIO_SAMPLES {
        audio.drain(..audio.len() - PRECONNECT_AUDIO_SAMPLES);
    }
    Some((audio, texts))
}

/// Unregisters the agent inbox when the loop ends, including when the task is aborted.
struct InboxGuard<'a> {
    slot: &'a parking_lot::Mutex<Option<(u64, mpsc::UnboundedSender<String>)>>,
    id: u64,
}

impl Drop for InboxGuard<'_> {
    fn drop(&mut self) {
        let mut slot = self.slot.lock();
        if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
            *slot = None;
        }
    }
}

fn is_overlay_annotation(action: &AgentAction) -> bool {
    matches!(
        action,
        AgentAction::AnnotateCallout { .. }
            | AgentAction::AnnotateCircle { .. }
            | AgentAction::AnnotateBox { .. }
            | AgentAction::AnnotateArrow { .. }
            | AgentAction::AnnotateSpotlight { .. }
            | AgentAction::AnnotateNote { .. }
    )
}

fn format_step_tip(step_number: Option<u8>, tip: &str) -> String {
    const CIRCLED: [char; 9] = ['①', '②', '③', '④', '⑤', '⑥', '⑦', '⑧', '⑨'];
    let trimmed = tip.trim();
    match step_number {
        Some(n) if (1..=9).contains(&n) => {
            let badge = CIRCLED[(n - 1) as usize];
            if trimmed.starts_with(badge)
                || trimmed.starts_with(&format!("第{n}"))
                || trimmed.starts_with(&format!("第 {n}"))
            {
                trimmed.to_owned()
            } else {
                format!("{badge} {trimmed}")
            }
        }
        _ => trimmed.to_owned(),
    }
}

enum WalkthroughWaitOutcome {
    UserCompleted,
    UserSpoke(String),
    TimedOut,
    Aborted,
}

/// Pauses cleanly during an interactive step-by-step walkthrough until the user acts on the
/// arrow-indicated control (global click/key/app-switch dismisses `DDGuideView` OR screen pixels
/// move significantly), speaks a new instruction, or aborts.
async fn wait_for_walkthrough_step(
    exec: &Execution,
    epoch: u64,
    before_sig: &[u8],
    inbox: &mut mpsc::UnboundedReceiver<String>,
    inbox_open: &mut bool,
) -> WalkthroughWaitOutcome {
    let deadline = Instant::now() + WALKTHROUGH_STEP_TIMEOUT;
    let mut marker_armed = false;
    let arm_by = Instant::now() + Duration::from_millis(450);

    while Instant::now() < deadline {
        if exec.token.load(Ordering::Acquire) {
            bridge::overlay_clear();
            return WalkthroughWaitOutcome::Aborted;
        }
        let now_marker = bridge::visible_marker();
        if now_marker == epoch {
            marker_armed = true;
        } else if marker_armed || Instant::now() >= arm_by {
            // Marker dismissed by user click / key / scroll / app switch!
            if !before_sig.is_empty() {
                let _ = exec.frames.wait_for_settle(before_sig, 45, 95, 480).await;
            } else {
                tokio::time::sleep(Duration::from_millis(280)).await;
            }
            return WalkthroughWaitOutcome::UserCompleted;
        }
        if !before_sig.is_empty() {
            if let Some(latest) = exec.frames.latest() {
                let (g, t) = luma_change_metrics(before_sig, &latest.luma_sig);
                if is_significant_change(g, t) {
                    bridge::overlay_clear();
                    let _ = exec.frames.wait_for_settle(before_sig, 45, 95, 420).await;
                    return WalkthroughWaitOutcome::UserCompleted;
                }
            }
        }
        tokio::select! {
            biased;
            msg = inbox.recv(), if *inbox_open => {
                match msg {
                    Some(m) => return WalkthroughWaitOutcome::UserSpoke(m),
                    None => *inbox_open = false,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(80)) => {}
        }
    }
    WalkthroughWaitOutcome::TimedOut
}

/// Thin streaming executor for flagship OpenAI Responses models (`gpt-6.1-terra` etc.).
///
/// - Executes each tool call the moment it completes in the SSE stream.
/// - Gives the model new utterances before dispatching any more OS actions.
/// - Settles the screen between batched actions and drops stale pointer actions.
/// - Carries a short cross-task memory so follow-ups keep their context.
pub(crate) async fn run_openai_flagship_loop(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let _interaction = bridge::InteractionRate::request();
    let client = exec.ark.read().clone();
    let max_steps = effective_step_budget(settings.max_steps_per_turn);
    let custom_instructions = build_flagship_custom_instructions(&settings.custom_instructions);
    let opts = InferenceOptions {
        fast_tier: false,
        disable_thinking: false,
        require_tool_call: settings.operating_mode == OperatingMode::Live,
        strip_final_flag: true,
        adaptive_loading_wait: settings.operating_mode == OperatingMode::Live,
    };

    let loop_id = AGENT_LOOP_SEQ.fetch_add(1, Ordering::Relaxed);
    let (inbox_tx, mut inbox) = mpsc::unbounded_channel::<String>();
    *exec.agent_inbox.lock() = Some((loop_id, inbox_tx));
    let _guard = InboxGuard {
        slot: &exec.agent_inbox,
        id: loop_id,
    };

    bridge::overlay_clear();
    bridge::set_status(PillStatusCode::Thinking, "旗舰流式分析中");
    bridge::append_log(&format!(
        "[NET] 启动流式执行 · {} · 支持边说边做",
        settings.openai_model
    ));
    remember(exec, format!("用户：{goal}"));

    let mut current_goal = goal.to_owned();
    let mut prev_response_id: Option<String> = None;
    let mut pending_outputs: Vec<(String, String)> = Vec::new();
    let mut chain_steps: usize = 0;
    let mut action_history: Vec<String> = Vec::new();
    let mut recent_osc_keys: VecDeque<String> = VecDeque::with_capacity(6);
    let mut click_history = ClickHistory::default();
    let mut pending_zoom_crop: Option<(Vec<u8>, String)> = None;
    let mut empty_text_nudges: usize = 0;
    let mut retries: usize = 0;
    let mut user_updates: Vec<String> = Vec::new();
    let mut require_confirmation =
        crate::safety::ask_each(goal) || crate::safety::ask_each(&settings.custom_instructions);
    let mut inbox_open = true;
    let mut total_actions: usize = 0;
    let mut budget_exhausted = false;

    // Prefer persistent `wss://api.openai.com/v1/responses` (TCP_NODELAY, zero per-turn HTTP setup),
    // automatically degrading to HTTP `ResponsesClient` if a custom proxy does not support WS mode.
    let ws_api_key = exec.openai_key.read().0.clone();
    let mut ws_disabled = ws_api_key.is_empty();
    let mut standby = exec
        .warm_responses_ws
        .lock()
        .await
        .take()
        .filter(|w| !ws_disabled && w.fresh(&settings.openai_base_url));
    let mut ws_conn: Option<OpenAiResponsesWs> = None;
    let mut last_used_ws = false;
    let record_step = exec.openai_step_recorder();
    let mut previous_settle_ms = 0;

    for step in 1..=max_steps {
        let step_start = Instant::now();
        let had_socket = standby.is_some() || ws_conn.is_some();
        if exec.token.load(Ordering::Acquire) {
            remember_actions(exec, &action_history);
            anyhow::bail!("INTERRUPTED_BY_USER");
        }
        if chain_steps >= FLAGSHIP_KV_REBASE_STEPS {
            prev_response_id = None;
            pending_outputs.clear();
            chain_steps = 0;
        }

        // Overlap WebSocket connection/claim with desktop capture + AX read so cold or
        // in-flight handshakes never delay reading the current screen.
        let (connect_ms, snap, snapshot_ms) = if !ws_disabled && ws_conn.is_none() {
            let pending = standby.take();
            let ws_fut = async {
                let t0 = Instant::now();
                let res = match pending {
                    Some(warm) => warm.claim(&ws_api_key).await,
                    None => {
                        OpenAiResponsesWs::connect(&ws_api_key, &settings.openai_base_url).await
                    }
                };
                (res, t0.elapsed().as_millis() as i64)
            };
            let snap_fut = async {
                let t0 = Instant::now();
                let s = capture_live_desktop_snapshot(
                    &exec.frames,
                    &exec.live_ax,
                    250,
                    settings.enable_ax_tree,
                )
                .await;
                (s, t0.elapsed().as_millis() as i64)
            };
            let ((connection, conn_ms), (snap, snap_ms)) = tokio::join!(ws_fut, snap_fut);
            match connection {
                Ok(ws) => {
                    // A fresh WS connection does not carry prior connection-local `store: false` IDs.
                    if last_used_ws {
                        prev_response_id = None;
                        pending_outputs.clear();
                        chain_steps = 0;
                    }
                    ws_conn = Some(ws);
                }
                Err(err) => {
                    bridge::append_log(&format!(
                        "[WARN] Responses WS 不可用（{err}），回退 HTTP 流式"
                    ));
                    ws_disabled = true;
                    if last_used_ws {
                        prev_response_id = None;
                        pending_outputs.clear();
                        chain_steps = 0;
                    }
                }
            }
            (conn_ms, snap, snap_ms)
        } else {
            let wire_rtt_ms = ws_conn.as_ref().map(|w| w.connect_rtt_ms()).unwrap_or(250);
            let t0 = Instant::now();
            let snap = capture_live_desktop_snapshot(
                &exec.frames,
                &exec.live_ax,
                wire_rtt_ms,
                settings.enable_ax_tree,
            )
            .await;
            (0, snap, t0.elapsed().as_millis() as i64)
        };

        let mut parts: Vec<MultimodalPart> = Vec::with_capacity(5);
        // Always use high-detail vision so small buttons, dense settings, and phone-mirroring
        // icons remain sharp.
        let detail = "high";
        let has_manual_zoom = pending_zoom_crop.is_some();
        if let Some((crop_bytes, crop_note)) = pending_zoom_crop.take() {
            parts.push(MultimodalPart::ImageJpeg {
                bytes: crop_bytes,
                detail: "high".into(),
            });
            parts.push(MultimodalPart::Text(crop_note));
        }
        if let Some(s) = &snap {
            parts.push(MultimodalPart::ImageJpeg {
                bytes: (*s.jpeg).clone(),
                detail: detail.into(),
            });
            if !has_manual_zoom {
                if let Some((focus_bytes, focus_note)) = &s.focus_crop {
                    parts.push(MultimodalPart::ImageJpeg {
                        bytes: (**focus_bytes).clone(),
                        detail: "high".into(),
                    });
                    parts.push(MultimodalPart::Text(focus_note.clone()));
                }
            }
        }
        let oscillating = is_action_oscillating(&recent_osc_keys) || click_history.revisited();
        let effective_speed = effective_flagship_speed(
            settings.model_speed,
            snap.as_ref().is_some_and(|s| s.is_zero_ax_visual),
            snap.as_ref().is_some_and(|s| s.focus_crop.is_some()),
            has_manual_zoom,
            oscillating,
        );

        let mut prompt = String::new();
        if prev_response_id.is_none() {
            let memory = recall(exec);
            if !memory.is_empty() {
                prompt.push_str(&format!(
                    "[近期对话与操作记忆，供理解指代与上下文]\n{memory}\n"
                ));
            }
            prompt.push_str(&format!("用户指令（当前目标）：{current_goal}\n"));
            if !action_history.is_empty() {
                let recent: Vec<&str> = action_history
                    .iter()
                    .rev()
                    .take(6)
                    .rev()
                    .map(String::as_str)
                    .collect();
                prompt.push_str(&format!("[本任务最近已执行步骤] {}\n", recent.join(" → ")));
            }
        } else {
            prompt.push_str(&format!(
                "[第 {step} 步最新画面] 请依据最新画面和控件继续完成用户目标；未完全达成前勿调用 done。\n"
            ));
        }
        // Include speech that arrived during the handshake, capture or AX read
        // in this request. There must be no await between this drain and spawn.
        require_confirmation |= drain_flagship_updates(&mut inbox, &mut user_updates, |m| {
            remember(exec, format!("用户：{m}"));
        });

        if !user_updates.is_empty() {
            click_history.record(None);
            let joined = user_updates.join("；");
            // Keep `current_goal` up to date across KV rebases while preserving the newest
            // corrections and task switches at the tail instead of truncating them away.
            current_goal = merge_goal_tail(&current_goal, &joined, 280);
            prompt.push_str(&format!(
                "[用户刚刚说（按时间顺序，若为无关环境音则忽略）] {joined}\n"
            ));
            user_updates.clear();
        }
        if oscillating {
            prompt.push_str(
                "[自检提醒] 最近几步出现重复或往返操作。请先仔细核对最新特写画面与外框全局坐标刻度，确认输入框内容和正确按钮坐标后再操作，切勿重复点偏或反复退出重进。\n",
            );
        }
        if let Some(ax_text) = snap.as_ref().and_then(|s| s.ax_text.as_deref()) {
            prompt.push_str(ax_text);
        }
        parts.push(MultimodalPart::Text(prompt));

        let req = ResponsesTurnRequest {
            model: settings.openai_model.clone(),
            mode: settings.operating_mode,
            speed: effective_speed,
            custom_instructions: custom_instructions.clone(),
            context_tools: vec![],
            read_only: false,
            revision_only: false,
            review_viewport: false,
            allow_zoom: true,
            previous_response_id: prev_response_id.clone(),
            enable_session_cache: settings.enable_session_cache,
            tool_outputs: std::mem::take(&mut pending_outputs),
            parts,
            max_output_tokens: Some(1536),
        };

        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<StreamEvent>();
        // Dropping this step on stop or link loss also cancels the network request.
        let mut streams = tokio::task::JoinSet::new();
        let stream_task = if let Some(mut ws) = ws_conn.take() {
            last_used_ws = true;
            streams.spawn(async move {
                let res = ws.stream_turn(req, Some(ev_tx), opts).await;
                match res {
                    Ok(comp) => (Ok(comp), Some(ws)),
                    Err(err) => (Err(err), None),
                }
            })
        } else {
            last_used_ws = false;
            let stream_client = client.clone();
            streams.spawn(async move {
                let res = stream_client
                    .stream_with_options(req, Some(ev_tx), opts)
                    .await;
                (res, None)
            })
        };

        let mut first_tool_ms = -1;
        let mut first_dispatch_ms = -1;
        let mut step_outputs: Vec<(String, String)> = Vec::new();
        let mut finished_summary: Option<String> = None;
        let mut before_sig = snap
            .as_ref()
            .map(|s| s.luma_sig.clone())
            .unwrap_or_default();
        let mut executed: usize = 0;
        let mut settled_open_pixels = None;
        let mut refresh_after_wait = false;
        let mut skip_after_screen_moved = false;
        let mut loading_elapsed_ms = 0;
        let mut cleared_overlay_for_annotations = false;
        let ax_snap_for_step = snap.as_ref().and_then(|s| s.ax_snap.clone());
        let stream_type_allowed = crate::stream_typing::global_stream_typing_enabled()
            && settings.operating_mode == OperatingMode::Live
            && !require_confirmation
            && !crate::safety::ask_each(&current_goal);
        let turn_front_pid = bridge::frontmost_app_info().map(|(pid, _)| pid);
        let mut active_stream_typer: Option<crate::stream_typing::LiveStreamTyper> = None;
        let mut interrupted_prefix = false;

        loop {
            let ev = tokio::select! {
                biased;
                // Give queued corrections priority over a simultaneously ready tool.
                m = inbox.recv(), if inbox_open => {
                    match m {
                        Some(m) => {
                            require_confirmation |= crate::safety::ask_each(&m);
                            if let Some(typer) = active_stream_typer.take() {
                                if typer.abort_without_return().await {
                                    interrupted_prefix = true;
                                    executed += 1;
                                    total_actions += 1;
                                }
                            }
                            remember(exec, format!("用户：{m}"));
                            user_updates.push(m);
                        }
                        None => inbox_open = false,
                    }
                    continue;
                }
                ev = ev_rx.recv() => ev,
            };
            let Some(ev) = ev else {
                break;
            };
            if exec.token.load(Ordering::Acquire) {
                if let Some(typer) = active_stream_typer.take() {
                    let _ = typer.abort_without_return().await;
                }
                stream_task.abort();
                remember_actions(exec, &action_history);
                anyhow::bail!("INTERRUPTED_BY_USER");
            }
            let inv = match ev {
                StreamEvent::TypeTextDelta { call_id, delta } => {
                    if !refresh_after_wait
                        && !skip_after_screen_moved
                        && stream_type_allowed
                        && executed == 0
                        && step_outputs.is_empty()
                        && !newer_input(&inbox, &user_updates)
                    {
                        let typer = active_stream_typer.get_or_insert_with(|| {
                            crate::stream_typing::LiveStreamTyper::new(call_id.clone())
                        });
                        if typer.call_id() == call_id {
                            if let Some(first_chunk) = typer.feed_delta(&delta) {
                                if let Some(f) = exec.frames.latest() {
                                    before_sig = f.luma_sig.clone();
                                }
                                bridge::show_answer("");
                                bridge::overlay_clear();
                                bridge::set_status(PillStatusCode::Executing, "流式输入文本中…");
                                first_dispatch_ms = step_start.elapsed().as_millis() as i64;
                                typer.start_worker(
                                    first_chunk,
                                    crate::stream_typing::WorkerLaunch {
                                        abort_flag: exec.token.clone(),
                                        cfg: doudive_macos_sys::StreamTypeConfig {
                                            frontmost_pid: turn_front_pid,
                                            require_ax_focus: false,
                                        },
                                        pre_open: None,
                                        guard_hold: None,
                                    },
                                );
                            }
                        }
                    }
                    continue;
                }
                StreamEvent::ToolCallReady(inv) => {
                    if first_tool_ms < 0 {
                        first_tool_ms = step_start.elapsed().as_millis() as i64;
                    }
                    inv
                }
                StreamEvent::InvalidCall(call_id, issue) => {
                    if let Some(typer) = active_stream_typer.take() {
                        if typer.abort_without_return().await {
                            executed += 1;
                        }
                    }
                    bridge::append_log(&format!("[WARN] 工具参数无效，已要求模型修正: {issue}"));
                    step_outputs.push((
                        call_id,
                        format!(
                            "ERROR: invalid tool arguments ({issue}). Fix the parameters and invoke a valid tool."
                        ),
                    ));
                    continue;
                }
                _ => continue,
            };
            if refresh_after_wait {
                // Never run a queued click, key, streamed type or done based on
                // the screen that was still loading. Keep the WS chain valid.
                step_outputs.push((
                    inv.call_id,
                    "Skipped after loading wait. Inspect the new screen first.".into(),
                ));
                continue;
            }
            if skip_after_screen_moved {
                // Screen already shifted mid-batch; skip remaining queued calls without
                // aborting the stream so the persistent WS connection and KV chain stay hot.
                step_outputs.push((inv.call_id, SKIP_SCREEN_MOVED.into()));
                continue;
            }
            // Skip stale tools without dropping the socket. Return an output
            // for every call so the next request can use the same chain.
            if newer_input(&inbox, &user_updates) {
                if let Some(typer) = active_stream_typer.take() {
                    if typer.abort_without_return().await {
                        interrupted_prefix = true;
                        executed += 1;
                        total_actions += 1;
                    }
                }
                step_outputs.push((inv.call_id, stale_tool_message(interrupted_prefix).into()));
                continue;
            }
            let matching_stream_typer = if active_stream_typer
                .as_ref()
                .is_some_and(|t| t.call_id() == inv.call_id)
            {
                active_stream_typer.take()
            } else {
                if let Some(stale) = active_stream_typer.take() {
                    if stale.abort_without_return().await {
                        executed += 1;
                    }
                }
                None
            };
            if let Some(typer) = matching_stream_typer {
                if let AgentAction::TypeText { content, submit } = &inv.action {
                    if let Err(err) = crate::live_runner::check_live_action_safety(&inv.action) {
                        let posted = typer.abort_without_return().await;
                        if posted {
                            executed += 1;
                        }
                        bridge::append_log(&format!("[WARN] 安全规则已拦截流式输入: {err}"));
                        let partial = if posted {
                            " A benign prefix was already typed before blocking (Return was NOT pressed)."
                        } else {
                            ""
                        };
                        step_outputs.push((
                            inv.call_id,
                            format!(
                                "ERROR: blocked by local safety policy ({err}).{partial} Inspect the updated screen."
                            ),
                        ));
                        continue;
                    }
                    if typer.is_started() {
                        if total_actions >= max_steps {
                            let _ = typer.abort_without_return().await;
                            budget_exhausted = true;
                            stream_task.abort();
                            break;
                        }
                        bridge::show_answer("");
                        bridge::overlay_clear();
                        let desc = action_history_label(&inv.action);
                        bridge::set_status(PillStatusCode::Executing, &desc);
                        bridge::append_log(&format!("[ACT] 第 {step} 步 · {desc} (流式)"));
                        match typer.finish(content, *submit).await {
                            crate::stream_typing::StreamFinish::Completed => {
                                click_history.record(None);
                                executed += 1;
                                total_actions += 1;
                                recent_osc_keys.push_back(action_oscillation_key(&inv.action));
                                while recent_osc_keys.len() > 6 {
                                    recent_osc_keys.pop_front();
                                }
                                action_history.push(desc);
                                step_outputs.push((
                                    inv.call_id,
                                    format!("Typed {} chars", content.chars().count()),
                                ));
                                continue;
                            }
                            crate::stream_typing::StreamFinish::NotStarted => {}
                            crate::stream_typing::StreamFinish::Failed { err, posted } => {
                                if posted {
                                    executed += 1;
                                    total_actions += 1;
                                }
                                if exec.token.load(Ordering::Acquire) {
                                    stream_task.abort();
                                    remember_actions(exec, &action_history);
                                    anyhow::bail!("INTERRUPTED_BY_USER");
                                }
                                bridge::append_log(&format!("[WARN] 流式输入失败: {err}"));
                                step_outputs.push((
                                    inv.call_id,
                                    format!(
                                        "ERROR: {err}. Inspect the updated screen and AX_TREE to self-correct."
                                    ),
                                ));
                                continue;
                            }
                        }
                    }
                } else if typer.abort_without_return().await {
                    executed += 1;
                }
            }
            if let AgentAction::Done { summary } = &inv.action {
                finished_summary = Some(summary.trim().to_owned());
                step_outputs.push((inv.call_id, "Task completed.".into()));
                continue;
            }
            if let AgentAction::ZoomRegion {
                x1,
                y1,
                x2,
                y2,
                reason,
            } = &inv.action
            {
                bridge::set_status(PillStatusCode::Thinking, "局部放大查看");
                let (x1, y1, x2, y2) = (*x1, *y1, *x2, *y2);
                let reason = reason.clone();
                if let Some(frame) = exec.frames.latest() {
                    if let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || {
                        encode_ruled_roi_crop_jpeg(&frame, x1, y1, x2, y2, 960, 1280, 82)
                    })
                    .await
                    {
                        pending_zoom_crop = Some((
                            bytes,
                            format!(
                                "[局部放大 ROI=({x1:.0},{y1:.0})-({x2:.0},{y2:.0}) {reason} · 外框刻度即为全局 0–1000 坐标]"
                            ),
                        ));
                        step_outputs
                            .push((inv.call_id, "Zoomed crop attached on next step.".into()));
                        continue;
                    }
                }
                step_outputs.push((inv.call_id, "ERROR: Unable to capture zoom crop.".into()));
                continue;
            }

            if let AgentAction::AnnotateCallout {
                x,
                y,
                target,
                tip,
                style,
                step_number,
                wait_for_user: true,
                ..
            } = &inv.action
            {
                if total_actions >= max_steps {
                    budget_exhausted = true;
                    stream_task.abort();
                    break;
                }
                total_actions += 1;
                bridge::show_answer("");
                bridge::overlay_clear();
                cleared_overlay_for_annotations = true;
                if let Some(frame) = exec.frames.latest() {
                    let geom = frame.geometry;
                    let (rect, (nx, ny)) =
                        callout_logical_rect(geom, *x, *y, target, ax_snap_for_step.as_deref());
                    let obstacles =
                        collect_callout_obstacles(geom, rect, ax_snap_for_step.as_deref());
                    let display_tip = format_step_tip(*step_number, tip);
                    let epoch = exec.next_guide_epoch();
                    bridge::overlay_point(
                        epoch,
                        rect,
                        callout_style_code(style),
                        &display_tip,
                        &obstacles,
                    );
                    let status = match step_number {
                        Some(n) => format!("第 {n} 步领航 · 请点击箭头所指位置"),
                        None => "分步领航 · 请按箭头提示操作".into(),
                    };
                    bridge::set_status(PillStatusCode::Guiding, &status);
                    let desc = action_history_label(&inv.action);
                    bridge::append_log(&format!("[ACT] 第 {step} 步 · {desc}"));
                    let target_lbl = if target.trim().is_empty() {
                        tip.as_str()
                    } else {
                        target.as_str()
                    };
                    remember(
                        exec,
                        format!("已用箭头标注「{target_lbl}」位于 ({nx:.0},{ny:.0})：{tip}"),
                    );
                    exec.speak_reply_if_enabled(tip);
                    action_history.push(desc);
                    let sig_before = frame.luma_sig.clone();
                    match wait_for_walkthrough_step(
                        exec,
                        epoch,
                        &sig_before,
                        &mut inbox,
                        &mut inbox_open,
                    )
                    .await
                    {
                        WalkthroughWaitOutcome::UserCompleted => {
                            step_outputs.push((
                                inv.call_id,
                                "User completed the guided step. Inspect the updated screen and call annotate_callout(..., wait_for_user=true) for the next step, or call done(summary) if the walkthrough is finished.".into(),
                            ));
                        }
                        WalkthroughWaitOutcome::UserSpoke(m) => {
                            require_confirmation |= crate::safety::ask_each(&m);
                            remember(exec, format!("用户：{m}"));
                            user_updates.push(m);
                            step_outputs.push((inv.call_id, SKIP_USER_SPOKE.into()));
                            continue;
                        }
                        WalkthroughWaitOutcome::TimedOut => {
                            step_outputs.push((
                                inv.call_id,
                                "Timed out waiting for user click on this step (25s). Briefly check in or call done(summary).".into(),
                            ));
                        }
                        WalkthroughWaitOutcome::Aborted => {
                            stream_task.abort();
                            remember_actions(exec, &action_history);
                            anyhow::bail!("INTERRUPTED_BY_USER");
                        }
                    }
                } else {
                    step_outputs.push((inv.call_id, "ERROR: No screen geometry available.".into()));
                }
                continue;
            }

            if executed > 0 && inv.action.is_mutating_os_action() && !before_sig.is_empty() {
                let _ = exec.frames.wait_for_settle(&before_sig, 20, 40, 180).await;
            }
            if newer_input(&inbox, &user_updates) {
                step_outputs.push((inv.call_id, SKIP_USER_SPOKE.into()));
                continue;
            }
            if executed > 0
                && is_pointer_action(&inv.action)
                && snap.as_ref().is_some_and(|s| screen_moved(s, &exec.frames))
            {
                skip_after_screen_moved = true;
                step_outputs.push((inv.call_id, SKIP_SCREEN_MOVED.into()));
                continue;
            }

            if total_actions >= max_steps {
                budget_exhausted = true;
                stream_task.abort();
                break;
            }
            if let Some((ms, view)) = loading_wait_ms(
                &inv,
                settings.operating_mode,
                executed == 0 && step_outputs.is_empty(),
            )
            .zip(snap.as_ref())
            {
                bridge::set_status(PillStatusCode::Thinking, "等待画面更新");
                bridge::append_log(&format!("[ACT] 第 {step} 步 · 观察加载（上限 {ms}ms）"));
                let elapsed = observe_loading(
                    &exec.frames,
                    &view.luma_sig,
                    view.is_zero_ax_visual,
                    ms,
                    &exec.token,
                )
                .await;
                if exec.token.load(Ordering::Acquire) {
                    stream_task.abort();
                    remember_actions(exec, &action_history);
                    anyhow::bail!("INTERRUPTED_BY_USER");
                }
                loading_elapsed_ms = elapsed as i64;
                action_history.push(format!("观察加载 {elapsed}ms（上限 {ms}ms）"));
                step_outputs.push((
                    inv.call_id,
                    format!("Observed for {elapsed}ms. Verify loading on the new screen."),
                ));
                total_actions += 1;
                refresh_after_wait = true;
                continue;
            }
            bridge::show_answer("");
            if is_overlay_annotation(&inv.action) && !cleared_overlay_for_annotations {
                bridge::overlay_clear();
                cleared_overlay_for_annotations = true;
            } else if inv.action.is_mutating_os_action() {
                bridge::overlay_clear();
            }
            let desc = action_history_label(&inv.action);
            let ask_each_now = require_confirmation
                || crate::safety::ask_each(&current_goal)
                || user_updates.iter().any(|u| crate::safety::ask_each(u));
            let visit = ClickHistory::visit(&inv.action, turn_front_pid, snap.as_ref());
            let repeated_click = visit
                .as_ref()
                .is_some_and(|v| click_history.needs_confirmation(v));
            let mut confirm_gate = LiveConfirmGate::for_execution(
                exec,
                ask_each_now || repeated_click,
                settings.confirm_countdown_secs,
            )
            .with_luma_sig(snap.as_ref().map(|s| s.luma_sig.clone()));
            confirm_gate.repeated_click = repeated_click;
            bridge::set_status(PillStatusCode::Executing, &desc);
            bridge::append_log(&format!("[ACT] 第 {step} 步 · {desc}"));
            if let Some(f) = exec.frames.latest() {
                before_sig = f.luma_sig.clone();
            }

            if inv.action.is_mutating_os_action() && first_dispatch_ms < 0 {
                first_dispatch_ms = step_start.elapsed().as_millis() as i64;
            }
            let res = dispatch_live_action_raw(
                &exec.frames,
                exec.token.clone(),
                &inv.action,
                settings.action_speed,
                settings.operating_mode,
                ax_snap_for_step.clone(),
                confirm_gate,
            )
            .await;
            if let Err(err) = &res {
                if err
                    .chain()
                    .any(|c| c.is::<crate::orchestrator::continuity::Attention>())
                {
                    stream_task.abort();
                    remember_actions(exec, &action_history);
                    return Err(res.unwrap_err());
                }
            }
            settled_open_pixels = if res.is_ok()
                && matches!(inv.action, AgentAction::OpenApp { .. })
                && settings.operating_mode == OperatingMode::Live
            {
                settled_open_frame(&exec.frames, &before_sig)
            } else {
                None
            };
            if exec.token.load(Ordering::Acquire) {
                stream_task.abort();
                remember_actions(exec, &action_history);
                anyhow::bail!("INTERRUPTED_BY_USER");
            }
            total_actions += 1;
            if inv.action.is_mutating_os_action() {
                if res.is_ok() {
                    click_history.record(visit);
                }
                executed += 1;
                recent_osc_keys.push_back(action_oscillation_key(&inv.action));
                while recent_osc_keys.len() > 6 {
                    recent_osc_keys.pop_front();
                }
            }
            match res {
                Ok(msg) => {
                    if let AgentAction::AnnotateCallout {
                        x, y, target, tip, ..
                    } = &inv.action
                    {
                        let (nx, ny) = exec
                            .frames
                            .latest()
                            .map(|f| {
                                callout_logical_rect(
                                    f.geometry,
                                    *x,
                                    *y,
                                    target,
                                    ax_snap_for_step.as_deref(),
                                )
                                .1
                            })
                            .unwrap_or((*x, *y));
                        let lbl = if target.trim().is_empty() {
                            tip.as_str()
                        } else {
                            target.as_str()
                        };
                        remember(
                            exec,
                            format!("已用箭头标注「{lbl}」位于 ({nx:.0},{ny:.0})：{tip}"),
                        );
                    }
                    action_history.push(desc);
                    step_outputs.push((inv.call_id, msg));
                }
                Err(err) => {
                    bridge::append_log(&format!("[WARN] 动作失败: {err}"));
                    step_outputs.push((
                        inv.call_id,
                        format!(
                            "ERROR: {err}. Inspect the updated screen and AX_TREE to self-correct."
                        ),
                    ));
                }
            }
        }

        if let Some(typer) = active_stream_typer.take() {
            if typer.abort_without_return().await {
                executed += 1;
                total_actions += 1;
            }
        }

        if budget_exhausted {
            break;
        }

        let comp = match streams.join_next().await.expect("one active response") {
            Ok((Ok(comp), returned_ws)) => {
                ws_conn = returned_ws;
                comp
            }
            failed => {
                let err = match failed {
                    Ok((Err(e), _)) => e,
                    Err(e) => anyhow::anyhow!("stream join failed: {e}"),
                    Ok((Ok(_), _)) => unreachable!(),
                };
                retries += 1;
                if retries > FLAGSHIP_STREAM_RETRIES {
                    remember_actions(exec, &action_history);
                    return Err(err);
                }
                if last_used_ws && retries >= 2 {
                    // Persistent WS failed twice; degrade cleanly to HTTP for remaining steps.
                    ws_disabled = true;
                }
                bridge::append_log(&format!("[WARN] 模型流中断（{err}），第 {retries} 次重连"));
                prev_response_id = None;
                pending_outputs.clear();
                chain_steps = 0;
                tokio::time::sleep(Duration::from_millis(350)).await;
                continue;
            }
        };
        retries = 0;
        // Times measured from step entry and transport times overlap. A
        // zoom / wait / done can have a tool timestamp but no OS dispatch.
        record_step(&[
            ("step", step as i64),
            ("standby_or_reused", had_socket as i64),
            ("ws", last_used_ws as i64),
            ("connect_ms", connect_ms),
            ("snapshot_ms", snapshot_ms),
            (
                "previous_settle_ms",
                std::mem::take(&mut previous_settle_ms),
            ),
            ("ttft_ms", comp.ttft_ms.round() as i64),
            ("first_tool_ms", first_tool_ms),
            ("first_dispatch_ms", first_dispatch_ms),
            ("stream_ms", comp.total_ms.round() as i64),
            ("input_tokens", comp.usage.input_tokens as i64),
            ("cached_tokens", comp.usage.cached_tokens as i64),
            (
                "speed_raised",
                (effective_speed != settings.model_speed) as i64,
            ),
            ("zoom", pending_zoom_crop.is_some() as i64),
            ("loading_ms", loading_elapsed_ms),
            ("calls", comp.tool_calls.len() as i64),
        ]);
        bridge::set_telemetry(&format!(
            "{} · 第 {step} 步 · 首包 {:.0}ms · 输入 {} 词元",
            settings.openai_model, comp.ttft_ms, comp.usage.input_tokens
        ));

        if let Some(summary) = finished_summary {
            let reply = if summary.is_empty() {
                comp.full_text.trim().to_owned()
            } else {
                summary
            };
            // Check whether the user already spoke more instructions while this step was finishing.
            let pending_user_clause = if user_updates.is_empty() {
                let mut slot = exec.agent_inbox.lock();
                match inbox.try_recv() {
                    Ok(m) => Some(m),
                    Err(_) => {
                        if slot.as_ref().is_some_and(|(id, _)| *id == loop_id) {
                            *slot = None;
                        }
                        None
                    }
                }
            } else {
                None
            };
            if let Some(m) = pending_user_clause {
                remember(exec, format!("用户：{m}"));
                user_updates.push(m);
            }
            if user_updates.is_empty() {
                if !reply.is_empty() {
                    bridge::show_answer(&reply);
                    exec.speak_reply_if_enabled(&reply);
                    let one_line = reply.replace('\n', " ");
                    bridge::append_log(&format!("[DONE] 回答 · {}", clip(&one_line, 120)));
                    // Keep memory summary compact so long prose answers never turn future
                    // turns into a chat-only pattern.
                    remember(exec, format!("Doudive：{}", clip(&one_line, 80)));
                } else if !action_history.is_empty() {
                    bridge::append_log(&format!(
                        "[DONE] 任务完成 · 共执行 {} 步操作",
                        action_history.len()
                    ));
                }
                remember_actions(exec, &action_history);
                if let Some(ws) = ws_conn.take() {
                    let mut warm = exec.warm_responses_ws.lock().await;
                    *warm = Some(WarmResponsesWs::ready(settings.openai_base_url.clone(), ws));
                }
                return Ok(());
            }
            // User already appended new instructions: skip showing the stale `done` reply and
            // start a clean turn with the new words.
            prev_response_id = None;
            pending_outputs.clear();
            chain_steps = 0;
            bridge::set_status(PillStatusCode::Thinking, "按最新指令继续");
            continue;
        }

        if step_outputs.is_empty() {
            let txt = comp.full_text.trim();
            // Even with `tool_choice: "required"`, handle an OpenAI-compatible proxy that
            // returns plain text without tool calls.
            if !txt.is_empty() && empty_text_nudges >= 1 && user_updates.is_empty() {
                bridge::show_answer(txt);
                exec.speak_reply_if_enabled(txt);
                remember(exec, format!("Doudive：{txt}"));
                remember_actions(exec, &action_history);
                if let Some(ws) = ws_conn.take() {
                    let mut warm = exec.warm_responses_ws.lock().await;
                    *warm = Some(WarmResponsesWs::ready(settings.openai_base_url.clone(), ws));
                }
                return Ok(());
            }
            empty_text_nudges += 1;
            prev_response_id = None;
            chain_steps = 0;
            continue;
        }

        empty_text_nudges = 0;
        if settings.enable_session_cache {
            prev_response_id = comp.response_id;
            pending_outputs = step_outputs;
            chain_steps += 1;
        } else {
            prev_response_id = None;
            pending_outputs.clear();
        }

        if executed > 0 && !before_sig.is_empty() {
            let settle_start = Instant::now();
            let is_canvas_or_mirror = ax_snap_for_step
                .as_ref()
                .is_none_or(|s| s.elements.len() <= 2)
                || bridge::frontmost_bundle_id().as_deref() == Some("com.apple.ScreenContinuity");
            if is_canvas_or_mirror {
                // Phone mirroring / remote streams need ~350-500ms for a tap + iOS transition
                // animation round-trip; exits early once pixels update and stay quiet for 110ms.
                let _ = exec.frames.wait_for_settle(&before_sig, 60, 110, 560).await;
            } else if !reuse_open_settle(&exec.frames, settled_open_pixels, is_canvas_or_mirror) {
                let _ = exec.frames.wait_for_settle(&before_sig, 20, 40, 180).await;
            }
            previous_settle_ms = settle_start.elapsed().as_millis() as i64;
        }
        bridge::set_status(PillStatusCode::Thinking, "观察桌面并继续");
    }

    bridge::append_log(&format!("已达单轮 {max_steps} 步上限，自动结束"));
    remember_actions(exec, &action_history);
    Ok(())
}

/// Runs a text-initiated desktop goal over a warm, reusable OpenAI Realtime session
/// (`gpt-realtime-2.1`) when the microphone is off, avoiding the 2–3s handshake on every prompt.
pub(crate) async fn run_openai_realtime_goal(
    exec: &Execution,
    goal: &str,
    settings: &Settings,
) -> Result<()> {
    let _interaction = bridge::InteractionRate::request();
    let (api_key, source) = resolve_openai_api_key(None);
    anyhow::ensure!(
        !api_key.is_empty(),
        "已选择 OpenAI Realtime 后端，但未找到 OPENAI_API_KEY。请在设置「模型与连接」或运行 `doudive set-openai-key <KEY>` 配置"
    );

    let reused = {
        let mut guard = exec.warm_openai_rt.lock().await;
        match guard.take() {
            Some(warm)
                if warm.model == settings.openai_model
                    && warm.base_url == settings.openai_base_url
                    && warm.mode == settings.operating_mode
                    && warm.last_used.elapsed() < WARM_SESSION_TTL =>
            {
                Some(warm.session)
            }
            Some(warm) => {
                warm.session.transport.close();
                None
            }
            None => None,
        }
    };

    let mut session = if let Some(existing) = reused {
        bridge::set_status(PillStatusCode::Thinking, "复用预热实时会话");
        existing
    } else {
        bridge::set_status(PillStatusCode::Thinking, "连接 OpenAI 全双工");
        bridge::append_log(&format!(
            "[NET] 启动 OpenAI 全双工桌面流 · {} ({})",
            settings.openai_model,
            source.label()
        ));
        let cfg = OpenAiRealtimeConfig {
            base_url: settings.openai_base_url.clone(),
            model: settings.openai_model.clone(),
            instructions: build_openai_realtime_prompt(
                settings.operating_mode,
                &settings.custom_instructions,
            ),
            tools: realtime_tools_schema(settings.operating_mode, settings.enable_ax_tree),
            enable_audio_input: false,
            auto_create_response: false,
            require_tool_call: settings.operating_mode == OperatingMode::Live,
            transcribe_model: DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
        };
        openai_realtime::connect(&api_key, cfg).await?
    };

    let ask_each =
        crate::safety::ask_each(&settings.custom_instructions) || crate::safety::ask_each(goal);
    let max_actions = effective_step_budget(settings.max_steps_per_turn);
    let transport = session.transport.clone();
    let (tool_done_tx, mut tool_done_rx) = mpsc::unbounded_channel::<ToolCompletion>();
    let mut driver = RtDriver {
        transport: transport.clone(),
        frames: exec.frames.clone(),
        live_ax: exec.live_ax.clone(),
        speed: settings.action_speed,
        mode: settings.operating_mode,
        enable_ax: settings.enable_ax_tree,
        done_tx: tool_done_tx,
        abort: AbortSource::Shared(exec.token.clone()),
        confirm: LiveConfirmGate::for_execution(exec, ask_each, settings.confirm_countdown_secs),
        actions_executed: 0,
        max_actions,
        latest_snap: Arc::new(parking_lot::Mutex::new(None)),
        pending: VecDeque::new(),
        running: None,
        generation: 1,
        response_active: false,
        deferred_trigger: false,
        held: false,
        calls_in_response: 0,
        post: None,
    };

    if let Some(snap) = capture_live_desktop_snapshot(
        &exec.frames,
        &exec.live_ax,
        transport.rtt_ms(),
        settings.enable_ax_tree,
    )
    .await
    {
        driver.push_snapshot(snap, false);
    }
    transport.send_user_text(goal, true)?;
    driver.begin_response();
    bridge::set_status(PillStatusCode::Thinking, "实时观看并执行");

    let mut text_buf = String::new();
    let mut idle_ticks = 0u32;
    let mut session_healthy = true;

    let run_result: Result<()> = loop {
        if exec.token.load(Ordering::Acquire) {
            driver.cancel("Interrupted by user.");
            break Err(anyhow::anyhow!("INTERRUPTED_BY_USER"));
        }
        tokio::select! {
            biased;
            done = tool_done_rx.recv() => {
                let Some(done) = done else {
                    session_healthy = false;
                    break Ok(());
                };
                idle_ticks = 0;
                match driver.on_tool_done(done) {
                    DoneOutcome::ConfirmDenied(reason) => {
                        driver.cancel(&reason);
                        session_healthy = false;
                        break Err(crate::orchestrator::continuity::Attention(reason).into());
                    }
                    DoneOutcome::BudgetExceeded => {
                        bridge::append_log(&format!(
                            "已达单次任务最大动作上限（{}），自动结束",
                            driver.max_actions
                        ));
                        driver.cancel("Max action limit reached.");
                        break Ok(());
                    }
                    DoneOutcome::Finished(summary) => {
                        let reply = if summary.is_empty() {
                            text_buf.trim().to_owned()
                        } else {
                            summary
                        };
                        if !reply.is_empty() {
                            bridge::show_answer(&reply);
                            exec.speak_reply_if_enabled(&reply);
                        }
                        break Ok(());
                    }
                    DoneOutcome::Continue => {
                        bridge::set_status(PillStatusCode::Thinking, "核对桌面并继续");
                    }
                    DoneOutcome::Stale => {}
                }
            }
            ev = tokio::time::timeout(Duration::from_millis(500), session.events.recv()) => {
                match ev {
                    Err(_) => {
                        if driver.running.is_none() {
                            idle_ticks += 1;
                            if idle_ticks >= 90 {
                                bridge::append_log("OpenAI 实时桌面流空闲超时，结束本次任务");
                                break Ok(());
                            }
                        }
                    }
                    Ok(None) => {
                        session_healthy = false;
                        break Ok(());
                    }
                    Ok(Some(OpenAiRealtimeEvent::SessionReady))
                    | Ok(Some(OpenAiRealtimeEvent::SpeechStarted))
                    | Ok(Some(OpenAiRealtimeEvent::SpeechStopped))
                    | Ok(Some(OpenAiRealtimeEvent::InputTranscript { .. })) => {}
                    Ok(Some(OpenAiRealtimeEvent::TextDelta(delta))) => {
                        idle_ticks = 0;
                        text_buf.push_str(&delta);
                    }
                    Ok(Some(OpenAiRealtimeEvent::ToolCallReady(call))) => {
                        idle_ticks = 0;
                        if driver.on_tool_call(call) {
                            bridge::append_log(&format!(
                                "已达单次任务最大动作上限（{}），自动结束",
                                driver.max_actions
                            ));
                            break Ok(());
                        }
                    }
                    Ok(Some(OpenAiRealtimeEvent::ResponseDone { status })) => {
                        if driver.on_response_done(&status) {
                            let trimmed = text_buf.trim();
                            if !trimmed.is_empty() && status == "completed" {
                                bridge::show_answer(trimmed);
                                exec.speak_reply_if_enabled(trimmed);
                            }
                            break Ok(());
                        }
                    }
                    Ok(Some(OpenAiRealtimeEvent::Error(err))) => {
                        session_healthy = false;
                        break Err(anyhow::anyhow!("OpenAI Realtime 错误: {err}"));
                    }
                    Ok(Some(OpenAiRealtimeEvent::Closed(reason))) => {
                        session_healthy = false;
                        break Err(anyhow::anyhow!("OpenAI Realtime 会话断开: {reason}"));
                    }
                }
            }
        }
    };

    driver.shutdown();

    // Keep healthy session warm for consecutive typed commands; drop immediately on errors.
    if session_healthy && run_result.is_ok() {
        let mut guard = exec.warm_openai_rt.lock().await;
        if let Some(old) = guard.replace(WarmOpenAiRealtime {
            model: settings.openai_model.clone(),
            base_url: settings.openai_base_url.clone(),
            mode: settings.operating_mode,
            session,
            last_used: Instant::now(),
        }) {
            old.session.transport.close();
        }
    } else {
        transport.close();
    }

    run_result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_test_frame(hub: &FrameHub, value: u8) {
        hub.push_bgra(
            160,
            100,
            640,
            Default::default(),
            vec![value; 160 * 100 * 4],
        );
    }

    #[tokio::test]
    async fn input_connects_once_before_submission_without_sending_a_turn() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let key = SecretKey::new("fixture");
        let pending =
            WarmResponsesWs::opening(&tokio::runtime::Handle::current(), key.clone(), url.clone());
        assert!(pending.fresh(&url));
        assert!(!pending.fresh("https://different.invalid/v1"));
        let (stream, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap()
            .unwrap();
        // Join the in-flight handshake, before the test server sends 101.
        let (socket, ws) =
            tokio::join!(tokio_tungstenite::accept_async(stream), pending.claim(&key));
        let mut server = socket.unwrap();
        use tokio::io::AsyncReadExt;
        let mut byte = [0u8; 1];
        let mut ready = WarmResponsesWs::ready(url.clone(), ws.unwrap());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), server.get_mut().read(&mut byte))
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), listener.accept())
                .await
                .is_err()
        );
        ready.last_used -= WARM_SESSION_TTL;
        assert!(!ready.fresh(&url));
    }

    #[tokio::test]
    async fn discarding_a_pending_input_cancels_its_handshake() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let pending = WarmResponsesWs::opening(
            &tokio::runtime::Handle::current(),
            SecretKey::new("fixture"),
            url,
        );
        let (mut stream, _) = listener.accept().await.unwrap();
        drop(pending);
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        assert!(!bytes.windows(15).any(|w| w == b"response.create"));
    }

    #[test]
    fn interrupted_streamed_input_never_claims_nothing_was_typed() {
        assert_eq!(stale_tool_message(false), SKIP_USER_SPOKE);
        let reply = stale_tool_message(true);
        assert!(reply.contains("prefix") && reply.contains("without pressing Return"));
        assert!(!reply.contains("Not executed"));
    }

    #[test]
    fn first_tool_yields_to_corrections_including_during_settle() {
        let (tx, mut inbox) = mpsc::unbounded_channel();
        let mut updates = Vec::new();
        assert!(!newer_input(&inbox, &updates));
        tx.send("等一下，选第二个".to_owned()).unwrap();
        assert!(newer_input(&inbox, &updates));
        assert!(!drain_flagship_updates(&mut inbox, &mut updates, |_| {}));
        assert!(newer_input(&inbox, &updates));
        assert_eq!(updates, ["等一下，选第二个"]);
        updates.clear();
        assert!(!newer_input(&inbox, &updates));
        tx.send("先不要提交".to_owned()).unwrap();
        assert!(newer_input(&inbox, &updates));
    }

    #[test]
    fn late_clauses_join_the_current_request_once_and_keep_confirmation() {
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let mut updates = vec!["a".repeat(300)];
        tx.send("补充要求".into()).unwrap();
        tx.send("请在每次操作前让我确认".into()).unwrap();
        let mut seen = Vec::new();
        assert!(drain_flagship_updates(&mut rx, &mut updates, |m| seen.push(m.to_owned())));
        assert_eq!(seen, ["补充要求", "请在每次操作前让我确认"]);
        assert_eq!(&updates[1..], seen.as_slice());
        updates.clear();
        assert!(!drain_flagship_updates(&mut rx, &mut updates, |_| panic!()));
    }

    #[test]
    fn loading_is_opt_in_and_never_shortens_an_ordinary_wait() {
        let mut inv = doudive_ark::ToolInvocation {
            call_id: "one".into(),
            name: "gui_wait".into(),
            arguments_raw: r#"{"ms":1200,"until_stable":true}"#.into(),
            action: AgentAction::Wait { ms: 1200 },
        };
        assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, true), Some(1200));
        assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, false), None);
        assert_eq!(loading_wait_ms(&inv, OperatingMode::DryRun, true), None);
        assert_eq!(loading_wait_ms(&inv, OperatingMode::Guide, true), None);
        for args in [
            r#"{"ms":1200}"#,
            r#"{"ms":1200,"until_stable":false}"#,
            r#"{"ms":1200,"until_stable":"true"}"#,
            r#"{"ms":500,"until_stable":true}"#,
            "invalid",
        ] {
            inv.arguments_raw = args.into();
            assert_eq!(loading_wait_ms(&inv, OperatingMode::Live, true), None);
        }
        assert_eq!(
            action_history_label(&AgentAction::Wait { ms: 5000 }),
            "等待 3000ms"
        );
    }

    #[tokio::test]
    async fn settled_open_only_applies_to_same_desktop_pixels() {
        let hub = FrameHub::new();
        put_test_frame(&hub, 0);
        let before = hub.latest().unwrap().luma_sig.clone();
        put_test_frame(&hub, 64);
        assert!(settled_open_frame(&hub, &before).is_none());
        tokio::time::sleep(Duration::from_millis(75)).await;
        let seq = settled_open_frame(&hub, &before);
        assert!(seq.is_some());
        assert!(settled_open_frame(&hub, &hub.latest().unwrap().luma_sig).is_none());
        assert!(!reuse_open_settle(&hub, None, false));
        assert!(!reuse_open_settle(&hub, seq, true));
        assert!(reuse_open_settle(&hub, seq, false));
        hub.confirm_unchanged();
        assert!(reuse_open_settle(&hub, seq, false));
        put_test_frame(&hub, 120);
        assert!(!reuse_open_settle(&hub, seq, false));
        hub.clear();
        assert!(!reuse_open_settle(&hub, seq, false));
    }

    #[tokio::test]
    async fn loading_refresh_requires_a_stable_transition() {
        let hub = FrameHub::new();
        let abort = AtomicBool::new(false);
        put_test_frame(&hub, 0);
        let before = hub.latest().unwrap().luma_sig.clone();
        put_test_frame(&hub, 255);
        let (elapsed, ()) =
            tokio::join!(observe_loading(&hub, &before, false, 1500, &abort), async {
                tokio::time::sleep(Duration::from_millis(65)).await;
                put_test_frame(&hub, 96);
            });
        assert!((220..1500).contains(&elapsed), "observed {elapsed}ms");
        let mirrored = observe_loading(&hub, &before, true, 1500, &abort).await;
        assert!((220..1500).contains(&mirrored));
    }

    #[tokio::test]
    async fn a_caret_is_not_a_page_transition() {
        let hub = FrameHub::new();
        let abort = AtomicBool::new(false);
        put_test_frame(&hub, 0);
        let before = hub.latest().unwrap().luma_sig.clone();
        let mut blink = vec![0; 160 * 100 * 4];
        blink[..8 * 4].fill(255);
        hub.push_bgra(160, 100, 640, Default::default(), blink);
        let (g, t) = luma_change_metrics(&before, &hub.latest().unwrap().luma_sig);
        assert!(is_significant_change(g, t) && g < MIN_TRANSITION_RATIO);
        assert!(observe_loading(&hub, &before, false, 240, &abort).await >= 240);
        assert_eq!(settled_open_frame(&hub, &before), None);
    }

    #[tokio::test]
    async fn loading_keeps_deadline_when_unchanged_or_capture_lost() {
        let hub = FrameHub::new();
        let abort = AtomicBool::new(false);
        put_test_frame(&hub, 0);
        let before = hub.latest().unwrap().luma_sig.clone();
        assert!(observe_loading(&hub, &before, false, 230, &abort).await >= 230);
        put_test_frame(&hub, 255);
        let (elapsed, ()) =
            tokio::join!(observe_loading(&hub, &before, false, 240, &abort), async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                hub.clear();
            });
        assert!(elapsed >= 240);
    }

    #[tokio::test]
    async fn observe_loading_exits_promptly_on_abort() {
        let hub = FrameHub::new();
        put_test_frame(&hub, 0);
        let before = hub.latest().unwrap().luma_sig.clone();
        let abort = Arc::new(AtomicBool::new(false));
        let trip = Arc::clone(&abort);
        let (elapsed, ()) = tokio::join!(
            observe_loading(&hub, &before, false, 2000, &abort),
            async move {
                tokio::time::sleep(Duration::from_millis(35)).await;
                trip.store(true, Ordering::Release);
            }
        );
        assert!(
            elapsed < 250,
            "observe_loading took {elapsed}ms after abort"
        );
    }

    #[test]
    fn waveform_from_samples_bounds_and_scales_cleanly() {
        assert_eq!(waveform_from_samples(&[]), [0.0; 16]);
        let loud = vec![1.0f32; 320];
        let bars = waveform_from_samples(&loud);
        assert!(bars.iter().all(|&b| (b - 1.0).abs() < 1e-6));
    }

    #[test]
    fn prompts_enforce_tool_execution_and_continuous_completion() {
        let rt_prompt = build_openai_realtime_prompt(OperatingMode::Live, "");
        assert!(rt_prompt.contains("行动优先"));
        assert!(rt_prompt.contains("AX_TREE"));
        assert!(rt_prompt.contains("gui_zoom"));

        let flag_prompt = build_flagship_custom_instructions("保持简洁");
        assert!(flag_prompt.contains("桌面执行器核心原则"));
        assert!(flag_prompt.contains("持续自主推进"));
        assert!(!flag_prompt.contains("submit=true"));
        assert!(flag_prompt.contains("until_stable=true"));
        assert!(flag_prompt.contains("用户刚刚说"));
        assert!(flag_prompt.contains("保持简洁"));
        assert!(flag_prompt.contains("Doudive"));
        assert!(flag_prompt.contains("严禁透露任何底层模型名称"));
        assert!(flag_prompt.contains("annotate_callout"));
        assert!(rt_prompt.contains("Doudive"));
        assert!(rt_prompt.contains("用户鼠标位置"));
    }

    #[test]
    fn mouse_context_formats_coordinates_and_smallest_hovered_control() {
        let geom = doudive_vision::DisplayGeometry {
            display_id: 1,
            origin_x: 0.0,
            origin_y: 0.0,
            logical_width: 1000.0,
            logical_height: 1000.0,
            scale_factor: 2.0,
        };
        let snap = AxSnapshot {
            incomplete: false,
            app_name: "Test".into(),
            app_pid: 42,
            elements: vec![
                doudive_macos_sys::ReadableElement {
                    id: "e1".into(),
                    role: "AXGroup".into(),
                    title: "面板".into(),
                    value: String::new(),
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                    cx: 200,
                    cy: 200,
                    x1: 50,
                    y1: 50,
                    x2: 400,
                    y2: 400,
                },
                doudive_macos_sys::ReadableElement {
                    id: "e2".into(),
                    role: "AXButton".into(),
                    title: "导出 PDF".into(),
                    value: String::new(),
                    focused: false,
                    enabled: true,
                    occluded: false,
                    checked: None,
                    cx: 200,
                    cy: 200,
                    x1: 160,
                    y1: 180,
                    x2: 240,
                    y2: 220,
                },
            ],
            web: None,
            document: None,
            elapsed_ms: 1.0,
        };
        let hit = format_mouse_context(geom, Some((200.0, 200.0)), Some(&snap)).unwrap();
        assert!(hit.contains("(200,200)"));
        assert!(hit.contains("e2 AXButton 「导出 PDF」"));

        let miss = format_mouse_context(geom, Some((900.0, 900.0)), Some(&snap)).unwrap();
        assert_eq!(miss, "[用户鼠标位置: (900,900)]");
        assert!(format_mouse_context(geom, Some((-10.0, 50.0)), Some(&snap)).is_none());

        assert_eq!(format_step_tip(Some(1), "点这里"), "① 点这里");
        assert_eq!(format_step_tip(Some(2), "② 已带编号"), "② 已带编号");
        assert_eq!(format_step_tip(None, "搜索入口"), "搜索入口");
    }

    #[test]
    fn a_one_character_stub_waits_but_a_stop_does_not() {
        let mut buf = "打。".to_owned();
        assert_eq!(take_clause(&mut buf), None);
        assert_eq!(buf, "打。");
        buf.push_str("开日历。");
        assert_eq!(take_clause(&mut buf).as_deref(), Some("打。开日历"));
        let mut stop = "停！".to_owned();
        assert!(is_streaming_stop(&take_clause(&mut stop).unwrap()));
        let mut question = "停止？".to_owned();
        assert!(!is_streaming_stop(&take_clause(&mut question).unwrap()));
    }

    #[test]
    fn clipped_speech_never_becomes_an_instruction_after_a_long_outage() {
        let mut a = OpeningAudio::default();
        a.push(&vec![0.4; PRECONNECT_AUDIO_SAMPLES]);
        assert_eq!(a.take().unwrap().len(), PRECONNECT_AUDIO_SAMPLES);
        a.push(&[0.4; 320]);
        for _ in 0..500 {
            a.push(&[0.2; 320]);
        }
        assert!(a.take().is_none());
        a.push(&[0.5; 320]);
        assert_eq!(a.take().unwrap(), [0.5; 320]);
    }

    #[tokio::test]
    async fn stopping_during_reconnect_always_wins_over_buffered_audio() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send(LiveUserCmd::Audio(vec![0.2; 320])).unwrap();
        tx.send(LiveUserCmd::Shutdown).unwrap();
        let mut a = OpeningAudio::default();
        assert!(!sleep_while_buffering(Duration::from_secs(1), &mut rx, &mut a).await);
    }

    #[test]
    fn clauses_flush_at_punctuation_and_keep_the_tail() {
        let mut buf = String::from("打开浏览器，找到");
        assert_eq!(take_clause(&mut buf).as_deref(), Some("打开浏览器"));
        assert_eq!(buf, "找到");
        assert_eq!(take_clause(&mut buf), None);
        buf.push_str("2048的游戏界面。然后");
        assert_eq!(take_clause(&mut buf).as_deref(), Some("找到2048的游戏界面"));
        assert_eq!(buf, "然后");
        let mut only_punct = String::from("，");
        assert_eq!(take_clause(&mut only_punct), None);
        assert!(only_punct.is_empty());

        // Tiny comma stubs stay buffered instead of launching empty turns.
        let mut stub = String::from("帮我，");
        assert_eq!(take_clause(&mut stub), None);
        stub.push_str("打开日历，");
        assert_eq!(take_clause(&mut stub).as_deref(), Some("帮我，打开日历"));

        // Explicit 1-char terminal command still flushes.
        let mut stop = String::from("停。");
        assert_eq!(take_clause(&mut stop).as_deref(), Some("停"));
    }

    #[test]
    fn near_field_gate_zeroes_quiet_ambient_and_passes_speech_with_preroll() {
        let mut gate = NearFieldGate::new();
        let ambient = vec![0.002f32; 320];
        let out_quiet = gate.process(&ambient);
        assert!(out_quiet.iter().all(|&s| s == 0.0));

        let loud = vec![0.08f32; 320];
        let out_speech = gate.process(&loud);
        // Includes buffered pre-roll + the speech frame itself.
        assert_eq!(out_speech.len(), 640);
        assert!(out_speech[320..].iter().all(|&s| (s - 0.08).abs() < 1e-6));

        // Hangover keeps trailing quiet pause intact.
        let out_pause = gate.process(&ambient);
        assert_eq!(out_pause, ambient);
    }

    #[test]
    fn preconnect_filter_preserves_speech_after_long_leading_silence() {
        let mut gate = NearFieldGate::new();
        // 2 seconds of silence + 0.5 seconds of clear speech: whole-buffer RMS would be diluted,
        // but 20ms frame gating must preserve the speech and its pre-roll without dropping it.
        let mut buf = vec![0.001f32; 16_000 * 2];
        buf.extend(std::iter::repeat_n(0.06f32, 8_000));
        let out = gate.filter_preconnect(&buf);
        assert!(!out.is_empty());
        assert!(out.iter().any(|&s| (s - 0.06).abs() < 1e-5));

        // Pure ambient silence produces nothing.
        let mut quiet_gate = NearFieldGate::new();
        let quiet = vec![0.001f32; 16_000];
        assert!(quiet_gate.filter_preconnect(&quiet).is_empty());
    }

    #[test]
    fn gate_pauses_uplink_after_silence_tail_and_resumes_with_preroll() {
        let mut gate = NearFieldGate::new();
        let speech = vec![0.06f32; 160];
        let quiet = vec![0.001f32; 160];
        assert_eq!(gate.process(&speech).len(), 160);
        assert!(gate.should_transmit());
        // Hangover (950ms) + silence tail (650ms) keep streaming so trailing words finalize.
        let mut streamed_ms = 0;
        while gate.should_transmit() {
            gate.process(&quiet);
            streamed_ms += 10;
            assert!(streamed_ms <= 2_000, "uplink never paused");
        }
        assert!(
            (1_550..=1_700).contains(&streamed_ms),
            "tail was {streamed_ms}ms"
        );
        // Long silence keeps the uplink paused.
        for _ in 0..300 {
            gate.process(&quiet);
            assert!(!gate.should_transmit());
        }
        // Speech resumes the uplink immediately and releases the 320ms pre-roll first.
        let resumed = gate.process(&speech);
        assert!(gate.should_transmit());
        assert_eq!(resumed.len(), GATE_PREROLL_SAMPLES + speech.len());
    }

    #[test]
    fn several_clauses_in_one_delta_flush_together() {
        let mut buf = String::from("打开浏览器，进入2048，开");
        assert_eq!(
            take_clause(&mut buf).as_deref(),
            Some("打开浏览器，进入2048")
        );
        assert_eq!(buf, "开");
    }

    #[test]
    fn same_screen_repeat_ignores_names_and_small_coordinate_drift() {
        let mut history = ClickHistory::default();
        let view = LiveSnapshot {
            seq: 5,
            luma_sig: vec![42; 160 * 100],
            jpeg: Arc::new(Vec::new()),
            ax_text: None,
            ax_snap: None,
            focus_crop: None,
            is_zero_ax_visual: false,
        };
        let mut labels = VecDeque::new();
        for (i, name) in ["应用选项", "筛选菜单", "更多选项", "应用列表选项"]
            .iter()
            .enumerate()
        {
            let action = AgentAction::Click {
                x: if i % 2 == 0 { 689. } else { 690. },
                y: 304.,
                target: name.to_string(),
            };
            labels.push_back(action_oscillation_key(&action));
            assert!(!is_action_oscillating(&labels));
            let visit = ClickHistory::visit(&action, Some(12), Some(&view)).unwrap();
            assert_eq!(history.needs_confirmation(&visit), i >= 2);
            history.record(Some(visit));
            assert_eq!(history.revisited(), i >= 1);
        }
        let click = AgentAction::Click {
            x: 689.,
            y: 304.,
            target: "菜单".into(),
        };
        let moved = LiveSnapshot {
            luma_sig: vec![210; 160 * 100],
            ..view.clone()
        };
        for (pid, v) in [(12, &moved), (13, &view)] {
            let v = ClickHistory::visit(&click, Some(pid), Some(v)).unwrap();
            assert!(!history.needs_confirmation(&v));
        }
        let key = AgentAction::KeyHold {
            keys: "w".into(),
            hold_ms: 150,
            description: "移动".into(),
        };
        assert!(ClickHistory::visit(&key, Some(12), Some(&view)).is_none());
        history.record(None);
        assert!(!history.revisited());
        assert!(!history
            .needs_confirmation(&ClickHistory::visit(&click, Some(12), Some(&view)).unwrap()));
    }

    #[test]
    fn returning_to_the_same_menu_needs_consent_on_third_visit() {
        let mut history = ClickHistory::default();
        for i in 0..4 {
            for (x, y, luma) in [(689., 304., 0), (665., 382., 80)] {
                let v = ClickVisit {
                    pid: 42,
                    x,
                    y,
                    luma: vec![luma; 160 * 100],
                };
                assert_eq!(history.needs_confirmation(&v), i >= 2);
                history.record(Some(v));
            }
        }
        assert_eq!(history.0.len(), 6);
    }

    #[test]
    fn adaptive_speed_and_oscillation_guard_behave_cleanly() {
        // Normal AX-grounded desktop keeps Fastest (effort "none")
        assert_eq!(
            effective_flagship_speed(ModelSpeed::Fastest, false, false, false, false),
            ModelSpeed::Fastest
        );
        // Zero-AX visual surfaces, focus crops, manual zooms, or oscillation upgrade to Default ("low")
        assert_eq!(
            effective_flagship_speed(ModelSpeed::Fastest, true, false, false, false),
            ModelSpeed::Default
        );
        assert_eq!(
            effective_flagship_speed(ModelSpeed::Fastest, false, true, false, false),
            ModelSpeed::Default
        );
        assert_eq!(
            effective_flagship_speed(ModelSpeed::Fastest, false, false, false, true),
            ModelSpeed::Default
        );
        // Deep mode is never downgraded
        assert_eq!(
            effective_flagship_speed(ModelSpeed::Deep, true, true, true, true),
            ModelSpeed::Deep
        );

        let mut hist = VecDeque::new();
        hist.push_back("click:搜索:14,6".to_owned());
        assert!(!is_action_oscillating(&hist));
        hist.push_back("click:取消:15,6".to_owned());
        assert!(!is_action_oscillating(&hist));
        hist.push_back("click:搜索:14,6".to_owned());
        assert!(!is_action_oscillating(&hist));
        hist.push_back("click:取消:15,6".to_owned());
        assert!(is_action_oscillating(&hist));

        let mut dup = VecDeque::new();
        dup.push_back("fill:搜索框:11,6".to_owned());
        dup.push_back("fill:搜索框:11,6".to_owned());
        assert!(is_action_oscillating(&dup));
    }

    #[test]
    fn action_history_and_oscillation_keys_never_leak_form_plaintext() {
        let secret = "DEMO-FIELD-12345-SECRET-VALUE";
        let fill = AgentAction::Fill {
            x: 240.0,
            y: 360.0,
            target: "收件邮箱".into(),
            content: secret.into(),
            replace: true,
        };
        let label = action_history_label(&fill);
        assert!(!label.contains("DEMO"), "label leaked plaintext: {label}");
        assert!(!label.contains("12345"), "label leaked plaintext: {label}");
        assert!(label.contains("填写"));
        assert!(label.contains("收件邮箱"));
        assert!(label.contains(&format!("{} 字", secret.chars().count())));

        let typed_a = AgentAction::TypeText {
            content: secret.into(),
            submit: true,
        };
        let typed_b = AgentAction::TypeText {
            content: "OTHER-SECRET-99999".into(),
            submit: true,
        };
        let type_label = action_history_label(&typed_a);
        assert!(!type_label.contains("DEMO"));
        let osc_a = action_oscillation_key(&typed_a);
        let osc_b = action_oscillation_key(&typed_b);
        assert!(!osc_a.contains("DEMO"));
        assert_eq!(osc_a, action_oscillation_key(&typed_a));
        assert_ne!(osc_a, osc_b);
    }

    #[test]
    fn realtime_tools_schema_hides_gui_form_when_ax_disabled() {
        let with_ax = realtime_tools_schema(OperatingMode::Live, true);
        let without_ax = realtime_tools_schema(OperatingMode::Live, false);
        assert!(with_ax.iter().any(|t| t["name"] == "gui_form"));
        assert!(!without_ax.iter().any(|t| t["name"] == "gui_form"));
    }

    #[tokio::test]
    async fn openai_realtime_spawn_tool_execution_enforces_confirm_gate_before_input() {
        let frames = FrameHub::new();
        frames.push_bgra(
            16,
            16,
            64,
            doudive_vision::DisplayGeometry::default(),
            vec![0u8; 16 * 64],
        );
        let live_ax = Arc::new(AxEngine::new());
        let (done_tx, mut done_rx) = mpsc::unbounded_channel();

        // Simulate "每步先问我" + user rejection on a Click call.
        let confirm_called = Arc::new(AtomicBool::new(false));
        let called_ref = Arc::clone(&confirm_called);
        let deny_gate = LiveConfirmGate::with_mock(
            true,
            Arc::new(move |_q, _d, _abort| {
                called_ref.store(true, Ordering::SeqCst);
                Box::pin(async {
                    Err(crate::orchestrator::continuity::Attention(
                        "未获确认，这一步没有执行".into(),
                    )
                    .into())
                })
            }),
        );
        let env = ToolExecEnv {
            frames,
            live_ax,
            speed: ActionSpeed::Fast,
            mode: OperatingMode::Live,
            enable_ax: false,
            rtt_ms: 40,
            view: None,
            queued: false,
            confirm: deny_gate,
        };
        let call = LiveToolCall {
            id: "rt-1".into(),
            name: "gui_click".into(),
            arguments_raw: "{}".into(),
            action: AgentAction::Click {
                x: 500.0,
                y: 500.0,
                target: "确认按钮".into(),
            },
        };
        let running = spawn_tool_execution(1, call, env, done_tx, Arc::new(AtomicBool::new(false)));
        let completion = tokio::time::timeout(Duration::from_secs(2), done_rx.recv())
            .await
            .expect("completion within timeout")
            .expect("completion item");
        let _ = running.handle.await;
        assert!(confirm_called.load(Ordering::SeqCst));
        assert_eq!(completion.call_id, "rt-1");
        assert!(
            completion.confirm_denied.is_some(),
            "denied confirmation must short-circuit before posting OS input"
        );
    }

    #[test]
    fn merge_goal_tail_preserves_newest_user_corrections() {
        let short = merge_goal_tail("打开微信", "给张三发消息", 280);
        assert_eq!(short, "打开微信；给张三发消息");

        // Long history past limit drops oldest clauses first and keeps newest correction intact.
        let mut goal = "最早的旧指令需要执行很长一段内容".to_owned();
        for i in 0..10 {
            goal = merge_goal_tail(&goal, &format!("中间步骤补充说明编号{i}"), 60);
        }
        goal = merge_goal_tail(&goal, "算了改成打开备忘录", 60);
        assert!(goal.chars().count() <= 60);
        assert!(
            goal.ends_with("算了改成打开备忘录"),
            "newest correction must survive truncation: {goal}"
        );
        assert!(!goal.contains("最早的旧指令"));

        // Single overlong update preserves its trailing characters.
        let huge = "旧；".to_owned() + &"前".repeat(40) + "最新重点";
        let kept = merge_goal_tail("更旧", &huge, 10);
        assert_eq!(kept.chars().count(), 10);
        assert!(kept.ends_with("最新重点"));
    }

    #[test]
    fn adaptive_clause_idle_flush_balances_cold_start_and_active_interrupts() {
        assert_eq!(
            clause_idle_flush_delay(false, "帮我打开"),
            CLAUSE_IDLE_FLUSH_IDLE
        );
        assert_eq!(
            clause_idle_flush_delay(true, "不对"),
            CLAUSE_IDLE_FLUSH_ACTIVE
        );
        assert_eq!(
            clause_idle_flush_delay(false, "停"),
            CLAUSE_IDLE_FLUSH_ACTIVE
        );

        // Idle cold-start drops 1-char ambient slips, keeps >=2-char commands and standalone stop.
        assert!(!should_flush_idle_clause("嗯", false));
        assert!(!should_flush_idle_clause("。。。", false));
        assert!(should_flush_idle_clause("停", false));
        assert!(should_flush_idle_clause("打开微信", false));

        // Active task accepts even 1-char steering commands promptly.
        assert!(should_flush_idle_clause("左", true));
        assert!(should_flush_idle_clause("停", true));
    }

    #[tokio::test]
    #[ignore = "live WebRTC audio transcription probe using /tmp/doudive_webrtc_probe.wav"]
    async fn live_webrtc_transcribes_real_speech_audio() {
        let wav = std::fs::read("/tmp/doudive_webrtc_probe.wav").expect("read wav");
        // Find "data" chunk in RIFF/WAVE LEF32@16000
        let pos = wav
            .windows(4)
            .position(|w| w == b"data")
            .expect("data chunk");
        let data_len = u32::from_le_bytes(wav[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let pcm_bytes = &wav[pos + 8..pos + 8 + data_len.min(wav.len() - pos - 8)];
        let samples: Vec<f32> = pcm_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        eprintln!("WAV_SAMPLES={}", samples.len());

        let key = SecretKey::new(
            std::env::var("OPENAI_API_KEY").expect("set OPENAI_API_KEY for live probe"),
        );
        assert!(!key.is_empty());
        let mut opus = bridge::OpusStreamEncoder::new(24_000).expect("opus encoder");
        let mut session = openai_webrtc::connect_transcription_webrtc(
            &key,
            "https://api.openai.com/v1",
            DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
            move |frame| opus.encode_16k_frame_20ms(frame),
        )
        .await
        .expect("webrtc connect");
        eprintln!("CONNECTED webrtc={}", session.transport.is_webrtc());

        // Stream at real-time 20ms pace + 1.5s trailing silence
        let mut full = samples;
        full.extend(std::iter::repeat_n(0.0f32, 16_000 * 2));
        let tx = session.transport.clone();
        let feeder = tokio::spawn(async move {
            for chunk in full.chunks(320) {
                let _ = tx.send_audio_f32_16k(chunk);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });

        let mut transcripts = String::new();
        let deadline = Instant::now() + Duration::from_secs(7);
        while Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(400), session.events.recv()).await {
                Ok(Some(ev)) => {
                    eprintln!("EV={ev:?}");
                    if let OpenAiRealtimeEvent::InputTranscript { text, .. } = ev {
                        transcripts.push_str(&text);
                    }
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }
        let _ = feeder.await;
        session.transport.close();
        eprintln!("FINAL_TRANSCRIPT={transcripts:?}");
        assert!(!transcripts.trim().is_empty(), "got empty transcript!");
    }
}
