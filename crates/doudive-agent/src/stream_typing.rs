//! Safe speculative streaming typing (`gui_type`) with a rolling safety
//! holdback window and a lazy blocking HID worker.
//!
//! Design invariants:
//! 1. **Zero leak of blocked/sensitive terms**: [`SafetyHoldback`] always retains
//!    at least [`HOLDBACK_CHARS`] (20) trailing characters before releasing any
//!    prefix to the HID worker. Every destructive command and sensitive keyword
//!    in `crate::safety` is strictly shorter than `HOLDBACK_CHARS` (verified by
//!    unit test), so zero characters of any blocked pattern can ever be posted
//!    before detection.
//! 2. **Short inputs (`<= 20` chars) stay 100% on the untouched atomic path**:
//!    the worker thread is lazily spawned only on the first non-empty release.
//! 3. **Terminal & iPhone Mirroring exclusion**: streaming never starts when the
//!    foreground bundle is a terminal emulator (`is_terminal_app`) or iPhone
//!    Mirroring (`com.apple.ScreenContinuity`).
//! 4. **Zero accidental Return**: `submit` is never sent until `ToolCallReady`
//!    completes, passes full-content safety verification, and matches the
//!    already-released prefix byte-for-byte. Dropping [`LiveStreamTyper`] closes
//!    the worker channel cleanly without pressing Return.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;

use anyhow::Result;
use doudive_bridge as bridge;
use doudive_macos_sys::{InputController, StreamOpenError, StreamTypeConfig};
use tokio::task::JoinHandle;

/// Global emergency kill switch for speculative streaming typing across all
/// runners (`DOUDIVE_STREAM_TYPE=0|false|off|no` disables everywhere).
pub(crate) const ENV_STREAM_TYPE: &str = "DOUDIVE_STREAM_TYPE";

/// Opt-in flag for enabling speculative streaming typing on the Volcengine Ark
/// main orchestrator (`DOUDIVE_ORCHESTRATOR_STREAM_TYPE=1|true|on|yes`).
/// Defaults to `false` until real-machine verification completes, keeping all
/// main-orchestrator pre-execution semantic guards untouched by default.
pub(crate) const ENV_ORCHESTRATOR_STREAM_TYPE: &str = "DOUDIVE_ORCHESTRATOR_STREAM_TYPE";

fn parse_env_flag(raw: Option<&str>, default: bool) -> bool {
    let Some(raw) = raw else {
        return default;
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => true,
        "0" | "false" | "no" | "off" => false,
        _ => default,
    }
}

pub(crate) fn global_stream_typing_enabled() -> bool {
    parse_env_flag(std::env::var(ENV_STREAM_TYPE).ok().as_deref(), true)
}

pub(crate) fn orchestrator_stream_typing_enabled() -> bool {
    global_stream_typing_enabled()
        && parse_env_flag(
            std::env::var(ENV_ORCHESTRATOR_STREAM_TYPE).ok().as_deref(),
            false,
        )
}

/// Minimum trailing character lookahead held back before flushing any prefix to
/// the HID worker. Must be `>= max(term.chars().count())` across every blocked
/// destructive/sensitive pattern in `crate::safety` (currently max is 17 chars:
/// `"verification code"`).
pub(crate) const HOLDBACK_CHARS: usize = 20;

const SCREEN_CONTINUITY_BUNDLE: &str = "com.apple.ScreenContinuity";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HoldbackStep {
    /// Still within the trailing safety window; nothing released yet.
    Buffered,
    /// Safe prefix ready to post incrementally.
    Flush(String),
    /// A blocked/sensitive pattern or NUL byte appeared in the accumulated text.
    /// Zero characters of that pattern have been released.
    Blocked,
}

/// Rolling lookahead buffer ensuring no prefix containing any character of a
/// blocked destructive or sensitive pattern is released before detection.
#[derive(Debug, Default)]
pub(crate) struct SafetyHoldback {
    buf: String,
    released_bytes: usize,
    blocked: bool,
}

impl SafetyHoldback {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn push(&mut self, delta: &str) -> HoldbackStep {
        if self.blocked {
            return HoldbackStep::Blocked;
        }
        if delta.is_empty() {
            return HoldbackStep::Buffered;
        }
        if delta.contains('\0') {
            self.blocked = true;
            return HoldbackStep::Blocked;
        }

        let old_len = self.buf.len();
        self.buf.push_str(delta);

        // Any newly completed blocked term of length <= HOLDBACK_CHARS must
        // start at most HOLDBACK_CHARS chars before `old_len`.
        let scan_start = byte_index_chars_back(&self.buf[..old_len], HOLDBACK_CHARS);
        if crate::safety::contains_blocked_stream_text(&self.buf[scan_start..]) {
            self.blocked = true;
            return HoldbackStep::Blocked;
        }

        let safe_end = byte_index_chars_back(&self.buf, HOLDBACK_CHARS);
        if safe_end > self.released_bytes {
            let chunk = self.buf[self.released_bytes..safe_end].to_owned();
            self.released_bytes = safe_end;
            HoldbackStep::Flush(chunk)
        } else {
            HoldbackStep::Buffered
        }
    }

    pub(crate) fn released(&self) -> &str {
        &self.buf[..self.released_bytes]
    }

    /// Returns the unposted suffix of `full` after verifying `full` starts with
    /// the exact prefix already released.
    pub(crate) fn remaining_after_released<'a>(&self, full: &'a str) -> Option<&'a str> {
        full.strip_prefix(self.released())
    }

    #[cfg(test)]
    pub(crate) fn is_blocked(&self) -> bool {
        self.blocked
    }
}

/// Returns the UTF-8 byte offset `n` characters before the end of `s` (or `0`
/// if `s` has `<= n` characters).
fn byte_index_chars_back(s: &str, n: usize) -> usize {
    if n == 0 {
        return s.len();
    }
    let mut count = 0usize;
    for (idx, _) in s.char_indices().rev() {
        count += 1;
        if count == n {
            return idx;
        }
    }
    0
}

/// Returns `true` if the foreground bundle must be excluded from speculative
/// streaming typing (terminals, iPhone Mirroring, and spreadsheet apps where
/// incremental chunking would split cells or drop tabs).
pub(crate) fn is_bundle_excluded(bundle: Option<&str>) -> bool {
    bundle == Some(SCREEN_CONTINUITY_BUNDLE)
        || doudive_macos_sys::is_terminal_app(bundle)
        || doudive_macos_sys::is_spreadsheet_app(bundle)
}

/// Outcome of finalizing a [`LiveStreamTyper`] when `ToolCallReady` arrives.
pub(crate) enum StreamFinish {
    /// Zero keystrokes were posted (e.g. text `<= 20` chars, excluded bundle, or
    /// preflight declined before posting). Caller should run the standard atomic
    /// typing path transparently.
    NotStarted,
    /// Streaming posted the full text (and optional Return) cleanly.
    Completed,
    /// Streaming failed or hit a hard safety block. When `posted == true`, at
    /// least one keystroke reached HID and caller must never replay the full
    /// text.
    Failed { err: anyhow::Error, posted: bool },
}

enum WorkerCmd {
    Push(String),
    Finish { remaining: String, submit: bool },
}

enum WorkerOutcome {
    Declined,
    HardBlock(anyhow::Error),
    Completed,
    Failed { err: anyhow::Error, posted: bool },
    Aborted { posted: bool },
}

struct WorkerHandle {
    tx: Option<Sender<WorkerCmd>>,
    cancel: Arc<AtomicBool>,
    join: JoinHandle<WorkerOutcome>,
    posted: Arc<AtomicBool>,
}

/// Parameters supplied once when the first safe prefix (`> HOLDBACK_CHARS`)
/// activates the blocking HID worker.
pub(crate) struct WorkerLaunch {
    pub(crate) abort_flag: Arc<AtomicBool>,
    pub(crate) cfg: StreamTypeConfig,
    pub(crate) pre_open: Option<Box<dyn FnOnce() -> Result<()> + Send>>,
    pub(crate) pre_submit: Option<Box<dyn Fn() -> Result<()> + Send>>,
    pub(crate) guard_hold: Option<Box<dyn Any + Send>>,
}

/// Coordinates streaming `TypeTextDelta` tokens for a single `gui_type` tool
/// call (`call_id`).
pub(crate) struct LiveStreamTyper {
    call_id: String,
    holdback: SafetyHoldback,
    disabled: bool,
    paused: bool,
    worker: Option<WorkerHandle>,
}

impl LiveStreamTyper {
    pub(crate) fn new(call_id: String) -> Self {
        Self {
            call_id,
            holdback: SafetyHoldback::new(),
            disabled: false,
            paused: false,
            worker: None,
        }
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.call_id
    }

    /// Returns `true` once the blocking worker has been spawned.
    pub(crate) fn is_started(&self) -> bool {
        self.worker.is_some()
    }

    /// Feeds an incremental `gui_type.content` delta. Returns `Ok(Some(chunk))`
    /// ONLY on the first release when the caller should run its async preflight
    /// and call [`Self::start_worker`]. Subsequent releases are pushed directly
    /// to the active worker without extra round-trips.
    pub(crate) fn feed_delta(&mut self, delta: &str) -> Option<String> {
        if self.disabled || self.paused {
            return None;
        }
        // Tab-delimited / form-navigation text must take the atomic path (spreadsheet TSV paste
        // or deterministic hardware-Tab keystrokes) rather than speculative streaming chunks.
        if self.worker.is_none() && delta.contains('\t') {
            self.disabled = true;
            return None;
        }
        match self.holdback.push(delta) {
            HoldbackStep::Buffered => None,
            HoldbackStep::Blocked => {
                // If worker hasn't started yet, disable streaming completely so
                // the standard atomic path handles it. If worker already posted
                // an earlier safe prefix, pause pushing further deltas until
                // `ToolCallReady` runs full-content safety checks.
                if self.worker.is_some() {
                    self.paused = true;
                } else {
                    self.disabled = true;
                }
                None
            }
            HoldbackStep::Flush(chunk) => {
                if let Some(worker) = &self.worker {
                    if let Some(tx) = &worker.tx {
                        if tx.send(WorkerCmd::Push(chunk)).is_err() {
                            self.paused = true;
                        }
                    }
                    None
                } else {
                    // Check cheap exclusions before asking the caller to launch
                    // the blocking worker.
                    let bundle = bridge::frontmost_bundle_id();
                    if is_bundle_excluded(bundle.as_deref()) {
                        self.disabled = true;
                        return None;
                    }
                    let own_pid = std::process::id() as i32;
                    if bridge::frontmost_app_info().is_some_and(|(p, _)| p == own_pid) {
                        self.disabled = true;
                        return None;
                    }
                    Some(chunk)
                }
            }
        }
    }

    /// Disables streaming before any worker is launched (e.g. caller's async
    /// permit/preflight declined).
    pub(crate) fn decline(&mut self) {
        if self.worker.is_none() {
            self.disabled = true;
        }
    }

    /// Spawns the lazy blocking HID worker and immediately queues `first_chunk`.
    pub(crate) fn start_worker(&mut self, first_chunk: String, launch: WorkerLaunch) {
        if self.disabled || self.worker.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();
        let posted = Arc::new(AtomicBool::new(false));
        let posted_worker = posted.clone();
        let _ = tx.send(WorkerCmd::Push(first_chunk));

        let join = tokio::task::spawn_blocking(move || {
            let _guards = launch.guard_hold;
            if cancel_worker.load(Ordering::Acquire) {
                return WorkerOutcome::Declined;
            }
            if let Some(pre) = launch.pre_open {
                if pre().is_err() {
                    return WorkerOutcome::Declined;
                }
            }
            if cancel_worker.load(Ordering::Acquire) {
                return WorkerOutcome::Declined;
            }
            let mut typer = match InputController::open_stream_typer(
                launch.abort_flag,
                cancel_worker.clone(),
                launch.cfg,
                Box::new(|| bridge::frontmost_app_info().map(|(pid, _)| pid)),
                Box::new(|| is_bundle_excluded(bridge::frontmost_bundle_id().as_deref())),
            ) {
                Ok(t) => t,
                Err(StreamOpenError::Declined(_)) => return WorkerOutcome::Declined,
                Err(StreamOpenError::HardBlock(err)) => return WorkerOutcome::HardBlock(err),
            };
            let _period_guard = (!cfg!(test)).then(|| bridge::PeriodSubstitutionGuard::enter("  "));
            let _ascii_ime_guard = (!cfg!(test)).then(bridge::AsciiLayoutGuard::enter);

            let mut pending_finish: Option<(String, bool)> = None;
            while !cancel_worker.load(Ordering::Acquire) {
                let Ok(cmd) = rx.recv() else {
                    break;
                };
                if cancel_worker.load(Ordering::Acquire) {
                    break;
                }
                let mut batch = match cmd {
                    WorkerCmd::Push(s) => s,
                    WorkerCmd::Finish { remaining, submit } => {
                        pending_finish = Some((remaining, submit));
                        String::new()
                    }
                };
                if pending_finish.is_none() {
                    while !cancel_worker.load(Ordering::Acquire) {
                        let Ok(next) = rx.try_recv() else {
                            break;
                        };
                        match next {
                            WorkerCmd::Push(more) => batch.push_str(&more),
                            WorkerCmd::Finish { remaining, submit } => {
                                pending_finish = Some((remaining, submit));
                                break;
                            }
                        }
                    }
                }
                if cancel_worker.load(Ordering::Acquire) {
                    break;
                }
                if !batch.is_empty() {
                    let res = typer.push_text(&batch);
                    if typer.posted_any() {
                        posted_worker.store(true, Ordering::Release);
                    }
                    if let Err(err) = res {
                        if cancel_worker.load(Ordering::Acquire) {
                            return WorkerOutcome::Aborted {
                                posted: typer.posted_any(),
                            };
                        }
                        return WorkerOutcome::Failed {
                            err,
                            posted: typer.posted_any(),
                        };
                    }
                }
                if let Some((remaining, submit)) = pending_finish.take() {
                    if cancel_worker.load(Ordering::Acquire) {
                        break;
                    }
                    if submit {
                        if let Some(gate) = launch.pre_submit.as_ref() {
                            if let Err(err) = gate() {
                                let any = typer.posted_any();
                                if any {
                                    posted_worker.store(true, Ordering::Release);
                                }
                                return WorkerOutcome::Failed { err, posted: any };
                            }
                        }
                    }
                    let res = typer.finish(&remaining, submit);
                    let any = typer.posted_any();
                    if any {
                        posted_worker.store(true, Ordering::Release);
                    }
                    return match res {
                        Ok(_) => WorkerOutcome::Completed,
                        Err(_) if cancel_worker.load(Ordering::Acquire) => {
                            WorkerOutcome::Aborted { posted: any }
                        }
                        Err(err) => WorkerOutcome::Failed { err, posted: any },
                    };
                }
            }

            let any = typer.posted_any();
            if any {
                posted_worker.store(true, Ordering::Release);
            }
            WorkerOutcome::Aborted { posted: any }
        });

        self.worker = Some(WorkerHandle {
            tx: Some(tx),
            cancel,
            join,
            posted,
        });
    }

    /// Finalizes streaming for `full_content` after the caller has completed
    /// full-content safety checks.
    pub(crate) async fn finish(mut self, full_content: &str, submit: bool) -> StreamFinish {
        let Some(mut worker) = self.worker.take() else {
            return StreamFinish::NotStarted;
        };

        let Some(remaining) = self.holdback.remaining_after_released(full_content) else {
            // Streamed JSON prefix diverged from parsed final arguments (e.g.
            // duplicate JSON key). Cancel immediately so already-queued chunks
            // are discarded, never press Return, and await the worker to learn
            // whether any keystroke actually reached HID.
            worker.cancel.store(true, Ordering::Release);
            worker.tx.take();
            let posted = match worker.join.await {
                Ok(WorkerOutcome::Declined) => return StreamFinish::NotStarted,
                Ok(WorkerOutcome::HardBlock(err)) => {
                    return StreamFinish::Failed { err, posted: false };
                }
                Ok(WorkerOutcome::Failed { posted, .. } | WorkerOutcome::Aborted { posted }) => {
                    posted
                }
                Ok(WorkerOutcome::Completed) => true,
                Err(_) => worker.posted.load(Ordering::Acquire),
            };
            if !posted {
                return StreamFinish::NotStarted;
            }
            return StreamFinish::Failed {
                err: anyhow::anyhow!("流式参数与最终参数不一致，已停止输入且未回车"),
                posted: true,
            };
        };

        if let Some(tx) = worker.tx.take() {
            let _ = tx.send(WorkerCmd::Finish {
                remaining: remaining.to_owned(),
                submit,
            });
        }

        match worker.join.await {
            Ok(WorkerOutcome::Declined) => StreamFinish::NotStarted,
            Ok(WorkerOutcome::HardBlock(err)) => StreamFinish::Failed { err, posted: false },
            Ok(WorkerOutcome::Completed) => StreamFinish::Completed,
            Ok(WorkerOutcome::Failed { err, posted }) => {
                if !posted {
                    StreamFinish::Failed { err, posted: false }
                } else {
                    StreamFinish::Failed { err, posted: true }
                }
            }
            Ok(WorkerOutcome::Aborted { posted }) => {
                if posted {
                    StreamFinish::Failed {
                        err: anyhow::anyhow!("流式输入途中已中止，未发送回车"),
                        posted: true,
                    }
                } else {
                    StreamFinish::NotStarted
                }
            }
            Err(join_err) => StreamFinish::Failed {
                err: anyhow::anyhow!("流式输入工作线程异常退出: {join_err}"),
                posted: worker.posted.load(Ordering::Acquire),
            },
        }
    }

    /// Explicitly cancels an active streaming session without pressing Return,
    /// waits for the blocking HID worker to exit cleanly so no queued chunks
    /// leak concurrently, and returns whether at least one keystroke reached HID.
    pub(crate) async fn abort_without_return(mut self) -> bool {
        let Some(mut worker) = self.worker.take() else {
            return false;
        };
        worker.cancel.store(true, Ordering::Release);
        worker.tx.take();
        match worker.join.await {
            Ok(WorkerOutcome::Declined | WorkerOutcome::HardBlock(_)) => false,
            Ok(WorkerOutcome::Completed) => true,
            Ok(WorkerOutcome::Failed { posted, .. } | WorkerOutcome::Aborted { posted }) => posted,
            Err(_) => worker.posted.load(Ordering::Acquire),
        }
    }
}

impl Drop for LiveStreamTyper {
    fn drop(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            worker.cancel.store(true, Ordering::Release);
            worker.tx.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holdback_window_covers_every_blocked_safety_term() {
        assert!(
            HOLDBACK_CHARS >= crate::safety::max_blocked_stream_term_chars(),
            "HOLDBACK_CHARS ({}) must be >= max blocked term length ({})",
            HOLDBACK_CHARS,
            crate::safety::max_blocked_stream_term_chars()
        );
    }

    #[test]
    fn short_inputs_never_flush_early() {
        let mut hb = SafetyHoldback::new();
        let text = "12345678901234567890"; // exactly 20 chars
        for ch in text.chars() {
            let mut s = [0u8; 4];
            assert_eq!(hb.push(ch.encode_utf8(&mut s)), HoldbackStep::Buffered);
        }
        assert_eq!(hb.released(), "");
        assert_eq!(hb.remaining_after_released(text), Some(text));
    }

    #[test]
    fn normal_multibyte_text_flushes_incrementally_and_reassembles_exactly() {
        let full =
            "你好世界🌍，这是一段用来测试流式输入和前瞻缓冲区的长文本内容！Hello Rust 2026 🚀";
        let mut hb = SafetyHoldback::new();
        let mut streamed = String::new();
        for ch in full.chars() {
            let mut buf = [0u8; 4];
            match hb.push(ch.encode_utf8(&mut buf)) {
                HoldbackStep::Buffered => {}
                HoldbackStep::Flush(chunk) => streamed.push_str(&chunk),
                HoldbackStep::Blocked => panic!("unexpected block on benign text"),
            }
        }
        assert!(!streamed.is_empty());
        assert_eq!(streamed, hb.released());
        let rem = hb
            .remaining_after_released(full)
            .expect("prefix must match");
        assert_eq!(rem.chars().count(), HOLDBACK_CHARS);
        assert_eq!(format!("{streamed}{rem}"), full);
    }

    #[test]
    fn zero_characters_of_any_blocked_pattern_ever_leak_on_single_char_stream() {
        let dangerous = [
            "rm -rf /",
            "RM -RF /",
            "mkfs",
            "dd if=",
            "{{vault:my_secret}}",
            "verification code",
            "VERIFICATION CODE",
            "one-time code",
            "password",
            "passcode",
            "api_key",
            "api key",
            "access_token",
            "secret key",
            "bearer ",
            ".ssh/",
            "密码",
            "验证码",
            "银行卡",
            "身份证号",
        ];
        for prefix in [
            "",
            "x",
            "prefix-12345 ",
            "一段超过二十个字符的正常前缀文本内容用来测试边界情况",
        ] {
            for pat in dangerous {
                let full = format!("{prefix}{pat} trailing suffix 1234567890");
                let mut hb = SafetyHoldback::new();
                let mut streamed = String::new();
                let mut saw_block = false;
                for ch in full.chars() {
                    let mut buf = [0u8; 4];
                    match hb.push(ch.encode_utf8(&mut buf)) {
                        HoldbackStep::Buffered => {}
                        HoldbackStep::Flush(chunk) => streamed.push_str(&chunk),
                        HoldbackStep::Blocked => {
                            saw_block = true;
                            break;
                        }
                    }
                }
                assert!(
                    saw_block,
                    "pattern `{pat}` after `{prefix}` must be blocked"
                );
                assert!(hb.is_blocked());
                assert!(
                    streamed.len() <= prefix.len(),
                    "leaked chars of `{pat}`! prefix=`{prefix}` streamed=`{streamed}`"
                );
                assert!(
                    prefix.starts_with(&streamed),
                    "streamed `{streamed}` is not a strict prefix of benign `{prefix}`"
                );
            }
        }
    }

    #[test]
    fn nul_byte_blocks_immediately_without_flushing() {
        let mut hb = SafetyHoldback::new();
        assert_eq!(
            hb.push("this is longer than twenty chars \0 bad"),
            HoldbackStep::Blocked
        );
        assert_eq!(hb.released(), "");
    }

    #[test]
    fn prefix_mismatch_returns_none() {
        let mut hb = SafetyHoldback::new();
        assert!(matches!(
            hb.push("abcdefghijklmnopqrstuvwxyz12345"),
            HoldbackStep::Flush(_)
        ));
        assert_eq!(hb.remaining_after_released("completely different"), None);
    }

    #[test]
    fn env_flag_parser_and_defaults_are_fail_closed_for_orchestrator() {
        assert!(parse_env_flag(None, true));
        assert!(!parse_env_flag(None, false));
        for truthy in ["1", "true", "TRUE", " yes ", "On"] {
            assert!(parse_env_flag(Some(truthy), false), "{truthy}");
        }
        for falsy in ["0", "false", "FALSE", " no ", "Off"] {
            assert!(!parse_env_flag(Some(falsy), true), "{falsy}");
        }
        assert!(parse_env_flag(Some("invalid"), true));
        assert!(!parse_env_flag(Some("invalid"), false));
    }

    #[test]
    fn terminals_spreadsheets_and_screen_continuity_are_excluded() {
        assert!(is_bundle_excluded(Some("com.apple.Terminal")));
        assert!(is_bundle_excluded(Some("com.googlecode.iterm2")));
        assert!(is_bundle_excluded(Some("com.apple.ScreenContinuity")));
        assert!(is_bundle_excluded(Some("com.apple.iWork.Numbers")));
        assert!(is_bundle_excluded(Some("com.microsoft.Excel")));
        assert!(is_bundle_excluded(Some("com.kingsoft.wpsoffice.mac")));
        assert!(is_bundle_excluded(Some("org.libreoffice.script")));
        assert!(!is_bundle_excluded(Some("com.apple.Notes")));
        assert!(!is_bundle_excluded(Some("com.apple.Safari")));
        assert!(!is_bundle_excluded(None));
    }

    #[test]
    fn tab_delimited_deltas_disable_speculative_streaming_before_worker_start() {
        let mut typer = LiveStreamTyper::new("call_tab_tsv".into());
        assert_eq!(typer.feed_delta("品名\t价格\t销量\t店铺\n"), None);
        assert_eq!(
            typer.feed_delta("飞天茅台53度500ml\t1699\t已售200万+\t贵州茅台京东自营旗舰店\n"),
            None
        );
        assert!(!typer.is_started());
    }

    #[tokio::test]
    async fn abort_without_return_cancels_and_joins_worker_cleanly() {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let mut typer = LiveStreamTyper::new("call_cancel_test".into());
        typer.start_worker(
            "queued benign prefix".into(),
            WorkerLaunch {
                abort_flag: Arc::new(AtomicBool::new(false)),
                cfg: StreamTypeConfig {
                    frontmost_pid: Some(12345),
                    require_ax_focus: false,
                },
                pre_open: Some(Box::new(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                    Ok(())
                })),
                pre_submit: None,
                guard_hold: None,
            },
        );
        // Wait until the worker has entered `pre_open` so we exercise in-flight cancellation.
        entered_rx.recv().unwrap();
        let abort_task = tokio::spawn(async move { typer.abort_without_return().await });
        // Give `abort_without_return` a moment to set `cancel = true` before releasing `pre_open`.
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        let _ = release_tx.send(());
        let posted = abort_task.await.unwrap();
        assert!(
            !posted,
            "cancelled worker must exit before opening HID typer or draining queued chunks"
        );
    }
}
