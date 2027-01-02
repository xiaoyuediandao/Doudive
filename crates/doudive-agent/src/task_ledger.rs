//! Session-scoped `TaskLedger` and unified local write authorization gate.
//!
//! Architectural invariants:
//! - Strictly separated from cross-task long-term user preferences (`memories.json`).
//! - Single source of truth for task phase, authorization, persistent in-place brief/checklist
//!   full snapshots (`session_gen`, `display_rev`, `list_rev`), pending questions (`ask_user`),
//!   and verified document/OS receipts.
//! - Every OS/file/clipboard/document mutation passes through `TaskLedger` atomically under ONE
//!   lock before start, after async waits/confirmations, and immediately before final OS/disk commit.
//! - Live delegation events and Terra model outputs are untrusted proposals; neither can
//!   directly mutate OS or file state or tick a verified checklist item without passing
//!   `TaskLedger` version, `scene_rev`, focus, send-hold, speech-freeze, and readback checks.

use anyhow::{bail, ensure, Result};
use doudive_ark::types::AgentAction;
use doudive_config::OperatingMode;
use doudive_documents::DocVersion;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_PAIRED_RECEIPTS: usize = 16;
pub const DEFAULT_FREEZE_MAX_AGE: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskPhase {
    Idle,
    Working(SanitizedStage),
    Paused { reason: String },
    AwaitingAnswer { question_id: u64, prompt: String },
    Answered { label: &'static str },
    Done { label: &'static str },
    Cancelled,
}

/// Closed set of UI status labels so transcripts, contact names, filenames, and coordinates
/// can never leak into the floating Pill Bar or accessibility labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SanitizedStage {
    Planning,
    OpeningApp,
    LocatingAttachment,
    InspectingDoc,
    EditingBody,
    VerifyingFormat,
    SavingRevision,
    Navigating,
    Observing,
    Watching,
    Executing,
    Guiding,
}

impl SanitizedStage {
    pub fn pill_label(self) -> &'static str {
        match self {
            Self::Planning => "Working · 处理指令",
            Self::OpeningApp => "Working · 打开应用",
            Self::LocatingAttachment => "Working · 查找附件",
            Self::InspectingDoc => "Working · 读取文档",
            Self::EditingBody => "Working · 修改正文",
            Self::VerifyingFormat => "Working · 核对格式",
            Self::SavingRevision => "Working · 保存修订稿",
            Self::Navigating => "Working · 页面导航",
            Self::Observing => "Working · 核对画面",
            Self::Watching => "Watching · 盯屏守候中",
            Self::Executing => "Working · 执行操作",
            Self::Guiding => "Guiding · 屏幕领航",
        }
    }
}

/// Capability tier enforced at BOTH schema construction (WS / HTTP / Realtime) and local dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnCapability {
    /// Only inspect the currently visible page; never open attachments, click, type, or edit files.
    ReadOnlyPage,
    /// Allowed to locate/open the specified attachment and call `gui_word_doc(inspect)` to list
    /// suggestions, but strictly forbidden from editing documents or sending messages.
    InspectOnly,
    /// Guiding / walkthrough mode: annotations + brief + ask_user + zoom only; zero OS mutations.
    GuideOnly,
    /// Authorized desktop/document execution (still governed by `send_authorized`, `ChecklistScope`,
    /// and `TaskLedger` write gates).
    ExecuteAuthorized,
}

impl TurnCapability {
    pub fn allows_os_mutation(self) -> bool {
        matches!(self, Self::InspectOnly | Self::ExecuteAuthorized)
    }

    pub fn allows_word_inspect(self) -> bool {
        matches!(self, Self::InspectOnly | Self::ExecuteAuthorized)
    }

    pub fn allows_word_edit(self) -> bool {
        matches!(self, Self::ExecuteAuthorized)
    }

    pub fn allows_streaming_type(self) -> bool {
        matches!(self, Self::ExecuteAuthorized)
    }

    pub fn allows_tool_name(self, name: &str) -> bool {
        match self {
            Self::ReadOnlyPage | Self::GuideOnly => {
                name.starts_with("annotate_")
                    || matches!(
                        name,
                        "record_intent"
                            | "screen_draw"
                            | "present_brief"
                            | "ask_user"
                            | "done"
                            | "gui_zoom"
                            | "gui_watch_screen"
                            | "set_overlay_theme"
                            | "clear_annotations"
                            | "gui_memory"
                    )
            }
            Self::InspectOnly => {
                name.starts_with("annotate_")
                    || matches!(
                        name,
                        "record_intent"
                            | "screen_draw"
                            | "present_brief"
                            | "ask_user"
                            | "done"
                            | "gui_zoom"
                            | "gui_wait"
                            | "gui_watch_screen"
                            | "gui_scroll"
                            | "gui_open_app"
                            | "gui_click"
                            | "gui_double_click"
                            | "gui_word_doc"
                            | "set_overlay_theme"
                            | "clear_annotations"
                            | "gui_memory"
                    )
            }
            Self::ExecuteAuthorized => true,
        }
    }
}

/// Focused input control classification derived from the latest AX snapshot so messaging apps
/// distinguish search fields (allowed to press Return) from message composers (blocked unless
/// `send_authorized`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusedInputKind {
    SearchBox,
    MessageBox,
    Other,
    #[default]
    Unknown,
}

/// Maps any raw hint or `AgentAction` onto a closed, leak-free Pill Bar status string.
pub fn sanitized_pill_label_for_hint(code: i32, raw_hint: &str) -> &'static str {
    use doudive_bridge::PillStatusCode::*;
    let stage = match code {
        1 => Listening,
        2 => Thinking,
        3 => Executing,
        4 => Guiding,
        5 => Confirming,
        _ => Idle,
    };
    doudive_bridge::sanitize_pill_status_text(stage, raw_hint)
}

pub fn classify_action_stage(
    action: &AgentAction,
    front_bundle: Option<&str>,
    goal: &str,
) -> SanitizedStage {
    match action {
        AgentAction::OpenApp { .. } | AgentAction::OpenUrl { .. } => SanitizedStage::OpeningApp,
        AgentAction::Scroll { .. } => SanitizedStage::Navigating,
        AgentAction::Wait { .. } | AgentAction::ZoomRegion { .. } => SanitizedStage::Observing,
        AgentAction::WatchScreen { .. } => SanitizedStage::Watching,
        AgentAction::RecordIntent { .. } => SanitizedStage::Planning,
        AgentAction::ScreenDraw { .. }
        | AgentAction::ScreenInk { .. }
        | AgentAction::ScreenCanvas { .. }
        | AgentAction::CameraStage { .. }
        | AgentAction::PointCursor { .. }
        | AgentAction::AnnotateCallout { .. }
        | AgentAction::AnnotateCircle { .. }
        | AgentAction::AnnotateBox { .. }
        | AgentAction::AnnotateArrow { .. }
        | AgentAction::AnnotateSpotlight { .. }
        | AgentAction::AnnotateNote { .. } => SanitizedStage::Guiding,
        AgentAction::WordDocInspect { .. } => SanitizedStage::InspectingDoc,
        AgentAction::WordDocEdit { edits_json, .. } => {
            if edits_json.contains("\"format\"")
                && !edits_json.contains("\"rewrite\"")
                && !edits_json.contains("\"replace")
            {
                SanitizedStage::VerifyingFormat
            } else {
                SanitizedStage::EditingBody
            }
        }
        AgentAction::Hotkey { keys, .. } => {
            let k = keys.to_ascii_lowercase().replace(' ', "");
            if k == "cmd+b" || k == "command+b" || k == "cmdb" {
                SanitizedStage::VerifyingFormat
            } else if k == "cmd+s" || k == "command+s" || k == "cmds" {
                SanitizedStage::SavingRevision
            } else {
                SanitizedStage::Executing
            }
        }
        _ => {
            if front_bundle == Some("com.tencent.xinWeChat")
                && (goal.contains("附件")
                    || goal.contains("Word")
                    || goal.contains("word")
                    || goal.contains("文档"))
            {
                SanitizedStage::LocatingAttachment
            } else if front_bundle == Some("com.microsoft.Word") {
                SanitizedStage::EditingBody
            } else {
                SanitizedStage::Executing
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Persistent In-Place Brief & Live Checklist (Full-Snapshot Rust Truth Model)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefStyle {
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    /// `"auto" | "light" | "dark"`
    #[serde(default = "default_auto")]
    pub theme: String,
    /// `"auto" | "left" | "right"`
    #[serde(default = "default_auto")]
    pub anchor: String,
}

fn default_font_scale() -> f32 {
    1.0
}

fn default_auto() -> String {
    "auto".to_owned()
}

impl Default for BriefStyle {
    fn default() -> Self {
        Self {
            font_scale: 1.0,
            theme: "auto".to_owned(),
            anchor: "auto".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BriefSection {
    pub heading: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistEditKind {
    Rewrite,
    FormatBold,
    FormatOther,
    SaveRevision,
    Send,
    #[default]
    Other,
}

impl ChecklistEditKind {
    pub fn from_str_hint(raw: Option<&str>, label: &str, detail: &str) -> Self {
        if let Some(k) = raw {
            match k.trim().to_ascii_lowercase().as_str() {
                "rewrite" | "replace" | "text" | "edit" => return Self::Rewrite,
                "format_bold" | "bold" => return Self::FormatBold,
                "format" | "format_other" | "style" => return Self::FormatOther,
                "save" | "save_revision" => return Self::SaveRevision,
                "send" => return Self::Send,
                _ => {}
            }
        }
        let combined = format!("{label} {detail}");
        if combined.contains("加粗") || combined.to_ascii_lowercase().contains("bold") {
            Self::FormatBold
        } else if combined.contains("改写")
            || combined.contains("润色")
            || combined.contains("优化")
            || combined.contains("开头")
            || combined.contains("落款")
            || combined.contains("替换")
        {
            Self::Rewrite
        } else if combined.contains("另存") || combined.contains("保存") {
            Self::SaveRevision
        } else if combined.contains("发送") {
            Self::Send
        } else if combined.contains("格式") || combined.contains("样式") {
            Self::FormatOther
        } else {
            Self::Other
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChecklistStatus {
    #[default]
    Proposed,
    Selected,
    InProgress,
    VerifiedInDraft,
    SavedRevision,
    SendConfirmed,
    Skipped,
    Cancelled,
    NeedsCheck,
}

impl ChecklistStatus {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Proposed => "○",
            Self::Selected => "○ 已选",
            Self::InProgress => "🔄 进行中",
            Self::VerifiedInDraft => "✅ 稿内已核对",
            Self::SavedRevision => "✅ 修订稿已保存",
            Self::SendConfirmed => "✅ 发送已确认",
            Self::Skipped => "⊘ 保持原样",
            Self::Cancelled => "⊘ 已取消",
            Self::NeedsCheck => "⚠ 待核对",
        }
    }

    pub fn is_verified_terminal(self) -> bool {
        matches!(
            self,
            Self::VerifiedInDraft | Self::SavedRevision | Self::SendConfirmed
        )
    }

    pub fn is_pending_work(self) -> bool {
        matches!(self, Self::Selected | Self::InProgress | Self::NeedsCheck)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistItem {
    pub id: String,
    pub number: u32,
    pub label: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub status: ChecklistStatus,
    #[serde(default)]
    pub doc_target: Option<String>,
    #[serde(default)]
    pub paragraph: Option<usize>,
    #[serde(default)]
    pub kind: ChecklistEditKind,
    #[serde(default)]
    pub verified_at_rev: Option<u64>,
    #[serde(default)]
    pub source_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefSource {
    // Never deserialize a model-supplied window identity.
    #[serde(skip)]
    pub(crate) anchor: Option<crate::brief_sources::Anchor>,
    pub id: String,
    pub number: u32,
    pub label: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub rect: Option<[f64; 4]>,
    #[serde(default)]
    pub paragraph: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    pub question_id: u64,
    pub task_id: u64,
    pub intent_rev: u64,
    pub list_rev: u64,
    pub kind: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedQuestion {
    pub question_id: u64,
    pub task_id: u64,
    pub kind: String,
    pub selected_option: Option<QuestionOption>,
    pub raw_reply: String,
    pub goal: String,
    pub summary_checkpoint: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BriefSnapshot {
    pub task_id: u64,
    pub session_gen: u64,
    pub display_rev: u64,
    pub brief_id: String,
    pub list_rev: u64,
    pub title: String,
    pub style: BriefStyle,
    pub sections: Vec<BriefSection>,
    pub checklist: Vec<ChecklistItem>,
    pub sources: Vec<BriefSource>,
    pub status_note: Option<String>,
    pub pending_question: Option<PendingQuestion>,
    pub ephemeral: bool,
    pub collapsed: bool,
    /// Explicitly true ONLY when the user or a new presentation intentionally opens/reopens the
    /// brief; background progress updates keep `reopen == false` so a locally collapsed panel
    /// never pops back open uninvited.
    #[serde(default)]
    pub reopen: bool,
    pub bound_bundle_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BriefProposal {
    pub title: String,
    pub sections: Vec<BriefSection>,
    pub checklist: Vec<ChecklistProposalItem>,
    pub sources: Vec<BriefSource>,
    pub status_note: Option<String>,
    pub font_scale: Option<f32>,
    pub theme: Option<String>,
    pub anchor: Option<String>,
    pub style_only: bool,
    pub bound_bundle_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChecklistProposalItem {
    pub id: Option<String>,
    pub number: Option<u32>,
    pub label: String,
    pub detail: String,
    pub doc_target: Option<String>,
    pub paragraph: Option<usize>,
    pub kind: Option<String>,
    pub source_ref: Option<String>,
}

/// Frozen per-item authorization bound at the exact moment the user selects a checklist item.
/// Never borrows operations across paragraphs/items and never silently migrates on brief updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedItemGrant {
    pub item_id: String,
    pub number: u32,
    pub doc_target: Option<String>,
    pub original_sha256: Option<[u8; 32]>,
    pub paragraph: Option<usize>,
    pub kind: ChecklistEditKind,
    pub allow_rewrite: bool,
    pub allow_bold: bool,
    pub allow_other_format: bool,
}

/// Active item-level editing boundary enforced inside `document.rs` / `document/scope.rs`.
#[derive(Debug, Clone, Default)]
pub struct ChecklistScope {
    pub list_rev: u64,
    pub grants: Vec<AuthorizedItemGrant>,
    pub selected_item_ids: Vec<String>,
    pub allowed_paragraphs: HashSet<usize>,
    pub forbidden_paragraphs: HashSet<usize>,
    pub allow_rewrite: bool,
    pub allow_bold: bool,
    pub cancelled_bold_paragraphs: HashSet<usize>,
    pub cancelled_all_bold: bool,
}

#[derive(Debug, Clone)]
pub struct ChecklistSelectionResult {
    pub list_rev: u64,
    pub selected_numbers: Vec<u32>,
    pub skipped_numbers: Vec<u32>,
    pub snapshot: BriefSnapshot,
    pub goal: String,
    pub checkpoint: String,
}

/// Pure-local display/status command resolved without calling the cloud model.
#[derive(Debug, Clone)]
pub enum LocalBriefCommand {
    StatusReport(BriefSnapshot),
    StyleUpdated(BriefSnapshot),
    ClearArrowsOnly,
    SourceUnavailable,
    CollapseBrief(BriefSnapshot),
    ReopenBrief(BriefSnapshot),
    HighlightSource {
        source: BriefSource,
        snapshot: BriefSnapshot,
    },
    HighlightChecklistItem {
        item: ChecklistItem,
        source: Option<BriefSource>,
        snapshot: BriefSnapshot,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStage {
    BeforeStart,
    AfterWait,
    BeforeCommit,
    FinalCommit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectStatus {
    Prepared,
    Dispatched { scene_rev: u64, note: String },
    Verified(String),
    Blocked(String),
    Failed(String),
    Unknown(String),
}

/// Single-use outbound send authorization bound to exact conversation/draft/attachment identity.
/// Any recipient switch, draft mutation, attachment change, confirmation rejection, or send-hold
/// immediately revokes this grant; once consumed by a dispatched send, it can never be reused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendGrant {
    pub granted_at_rev: u64,
    pub bound_window_sig: Option<u64>,
    pub bound_recipient_sig: Option<String>,
    pub bound_draft_digest: Option<u64>,
    pub bound_attachment_digest: Option<String>,
    pub consumed: bool,
    /// Set ONLY for native-audio voice turns when the user has turned OFF the "额外的安全检查"
    /// (`enable_system_one_probe`) toggle and has not spoken any send-hold veto: lets the
    /// multimodal model that directly heard the user's voice navigate to the requested chat,
    /// compose, and send without deadlocking on placeholder `"原声语音指令"` text rules.
    pub native_audio_unrestricted: bool,
}

#[derive(Debug, Clone)]
pub struct UtteranceAnchor {
    pub session_epoch: u64,
    pub audio_ms: u64,
    pub onset_at: Instant,
}

#[derive(Debug, Clone)]
pub struct FreezeLease {
    pub token: u64,
    pub anchor: Option<UtteranceAnchor>,
    pub acquired_at: Instant,
    owner: Option<std::sync::Arc<AtomicBool>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrectionState {
    Queued,
    SentToWs { corr_id: u64 },
    Applied { response_id: String },
    FallbackNextTurn,
}

#[derive(Debug, Clone)]
pub struct PendingCorrection {
    pub id: u64,
    pub intent_rev: u64,
    pub text: String,
    pub state: CorrectionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShareScopeMode {
    #[default]
    None,
    FullDisplay(u32),
    BoundWindow {
        pid: i32,
        window_id: u32,
    },
}

#[derive(Debug, Clone)]
pub struct AuthorizedShareScope {
    pub active: bool,
    pub mode: ShareScopeMode,
    pub share_epoch: u64,
    pub granted_at: Option<Instant>,
}

impl Default for AuthorizedShareScope {
    fn default() -> Self {
        Self {
            active: true,
            mode: ShareScopeMode::FullDisplay(0),
            share_epoch: 1,
            granted_at: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressKind {
    LiveVideoFrame,
    TerraKeyframe,
    ZoomCrop,
    AxContext,
    DocContext,
}

#[derive(Debug, Clone, Default)]
pub struct EgressSurface {
    pub front_pid: Option<i32>,
    pub front_bundle: Option<String>,
    pub window_id: Option<u32>,
    pub display_id: Option<u32>,
    pub screen_has_sensitive_window: bool,
    pub unknown_surface: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SceneIdentity {
    pub front_pid: Option<i32>,
    pub front_bundle: Option<String>,
    pub window_id: Option<u32>,
    pub window_sig: u64,
    pub ax_struct_sig: Option<u64>,
    pub recipient_sig: Option<String>,
    pub web_messaging: bool,
    pub focus_ambiguous: bool,
    pub focused_editable_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionProof {
    pub task_id: u64,
    pub intent_rev: u64,
    pub scene_rev: u64,
    pub share_epoch: u64,
    pub takeover_epoch: u64,
    pub done_label: &'static str,
}

#[derive(Debug, Clone)]
pub struct InflightSyscallToken {
    pub ticket: WriteTicket,
    pub scene_rev: u64,
}

#[derive(Debug, Clone)]
pub enum SyscallOutcome {
    Completed(String),
    DispatchedUncertain(String),
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct CachedDocInspection {
    pub doc_id: String,
    pub name: String,
    pub total_paragraphs: usize,
    pub paragraphs: Vec<(usize, String, Option<bool>)>,
}

#[derive(Debug, Clone)]
pub struct WriteTicket {
    pub task_id: u64,
    pub intent_rev: u64,
    pub scene_rev: u64,
    pub takeover_epoch: u64,
    // Remains connected to the ledger after FinalCommit. Never rearm a
    // retired controller even if a new task has the same goal or display.
    pub(crate) input_revoked: Arc<AtomicBool>,
    // A new grant must not revive an already prepared action.
    share_epoch: u64,
    // Bind permissions to the parsed action, never to a model-supplied tool name.
    required_capability: Option<TurnCapability>,
    blocked_by_goal: Option<&'static str>,
    safari_navigation: bool,
    pub expected_pid: Option<i32>,
    pub expected_window_id: Option<u32>,
    pub allow_app_switch: bool,
    pub require_known_target: bool,
    pub effect_id: String,
    pub target_family: String,
    pub doc_scope_key: Option<String>,
    pub is_send_action: bool,
    pub is_typing_action: bool,
    pub updates_content: bool,
    pub updates_selection: bool,
    pub opened_app: Option<String>,
    pub bound_ax_struct_sig: Option<u64>,
    pub bound_recipient_sig: Option<String>,
    pub bound_draft_digest: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteDecision {
    Proceed,
    ReuseVerified(String),
}

#[derive(Debug, Clone)]
pub struct BoundWordDoc {
    pub doc_id: String,
    pub display_name: String,
    pub source_path: PathBuf,
    pub original_version: DocVersion,
    pub working_copy: Option<PathBuf>,
    pub working_version: Option<DocVersion>,
    pub opened_working_sha256: Option<[u8; 32]>,
}

#[derive(Debug, Clone)]
pub struct PublishedDocReceipt {
    pub revision_path: PathBuf,
    pub working_version: DocVersion,
    pub changes: usize,
    pub summary: String,
    pub intent_rev: u64,
}

#[derive(Debug, Clone, Default)]
pub struct TaskRequirements {
    desktop: Option<crate::desktop_goal::Target>,
    safari_only: bool,
    safari_dispatched: bool,
    pub needs_word_rewrite: bool,
    pub needs_word_bold: bool,
    pub word_rewrite_verified: bool,
    pub word_bold_verified: bool,
    pub target_paragraphs: HashSet<usize>,
    pub verified_rewrite_paragraphs: HashSet<usize>,
    pub verified_bold_paragraphs: HashSet<usize>,
    pub word_revision_path: Option<PathBuf>,
    pub expected_site: Option<String>,
    pub site_verified: bool,
    pub expected_open_app: Option<String>,
    pub open_app_verified: bool,
    pub needs_send_delivery: bool,
    pub send_verified: bool,
    pub requires_execution_evidence: bool,
    pub verified_actions_at_rev: usize,
    pub done_observation_verified: bool,
}

#[derive(Debug, Clone)]
pub struct PairedReceipt {
    pub intent_rev: u64,
    pub action_desc: String,
    pub outcome: String,
}

#[derive(Debug, Clone)]
pub struct ResumedTaskSnapshot {
    pub task_id: u64,
    pub intent_rev: u64,
    pub goal: String,
    pub paused_reason: String,
    pub summary_checkpoint: String,
}

struct LedgerInner {
    input_revoked: Arc<AtomicBool>,
    session_gen: u64,
    display_rev: u64,
    next_brief_seq: u64,
    next_question_id: u64,
    task_id: u64,
    intent_rev: u64,
    scene_rev: u64,
    takeover_epoch: u64,
    speech_freeze_seq: u64,
    speech_freeze_leases: BTreeMap<u64, FreezeLease>,
    hard_stopped: bool,
    /// Only the next explicit mic session may share a fresh frame after Stop.
    reopened_live_epoch: Option<u64>,
    original_goal: String,
    goal: String,
    prohibitions: Vec<String>,
    user_utterances: Vec<String>,
    presentation: crate::presentation::Presentation,
    mode: OperatingMode,
    capability: TurnCapability,
    phase: Option<TaskPhase>,
    verified_completed: bool,
    front_pid: Option<i32>,
    front_bundle: Option<String>,
    front_window_id: Option<u32>,
    window_sig: u64,
    ax_struct_sig: Option<u64>,
    recipient_sig: Option<String>,
    web_messaging: bool,
    focus_ambiguous: bool,
    draft_digest: Option<u64>,
    attachment_digest: Option<String>,
    send_grant: Option<SendGrant>,
    /// Explicit user send-hold veto ("先别发"/"暂不发送"/"保留草稿") that persists across
    /// subsequent native-audio follow-ups until the user explicitly authorizes sending.
    send_hold_vetoed: bool,
    /// True ONLY when this task started as a native-audio utterance without local user text
    /// (preventing model-authored summaries from granting or reopening send on typed tasks).
    started_with_native_audio: bool,
    dirty_gen: u64,
    selection_gen: u64,
    saved_at_dirty_gen: Option<u64>,
    saved_dirty_by_scope: HashMap<String, u64>,
    bold_on_selection_gen: Option<u64>,
    failed_targets: HashMap<String, String>,
    /// Tracks `type:{pid}` targets whose only failure was `PostedText` readback uncertainty
    /// (`(scene_rev, verified_actions_at_rev)`) so masked password inputs do not deadlock `done()`
    /// once a subsequent verified action advances the screen/AX tree.
    uncertain_posted_type_state: HashMap<String, (u64, usize)>,
    frozen_typing_target: Option<String>,
    requirements: TaskRequirements,
    effects: HashMap<String, EffectStatus>,
    bound_docs: Vec<BoundWordDoc>,
    next_doc_seq: usize,
    preexisting_word_files: HashSet<PathBuf>,
    attachment_transfer_hint: Option<String>,
    doc_receipts: HashMap<String, PublishedDocReceipt>,
    inspect_cache: HashMap<String, CachedDocInspection>,
    paired_receipts: VecDeque<PairedReceipt>,
    correction_queue: VecDeque<PendingCorrection>,
    next_correction_id: u64,
    share_scope: AuthorizedShareScope,
    brief: Option<BriefSnapshot>,
    active_list_rev: Option<u64>,
    frozen_grants: Vec<AuthorizedItemGrant>,
    forbidden_paragraphs: HashSet<usize>,
    cancelled_bold_paragraphs: HashSet<usize>,
    cancelled_all_bold: bool,
    pending_question: Option<PendingQuestion>,
    selected_disambiguation: Option<String>,
    started_at: Option<Instant>,
}

impl LedgerInner {
    // Hardware takeover and speech have their own flags. A change of grant
    // or task must independently stop the next input in a committed sequence.
    fn retire_input(&mut self) {
        if Arc::strong_count(&self.input_revoked) > 1 {
            std::mem::take(&mut self.input_revoked).store(true, Ordering::Release);
        }
    }

    fn advance_intent(&mut self) {
        self.retire_input();
        self.intent_rev = self.intent_rev.saturating_add(1);
    }

    fn leave_working(&mut self, phase: TaskPhase) {
        self.retire_input();
        self.phase = Some(phase);
    }
}

impl Default for LedgerInner {
    fn default() -> Self {
        Self {
            session_gen: 1,
            display_rev: 0,
            next_brief_seq: 0,
            next_question_id: 0,
            task_id: 0,
            intent_rev: 0,
            scene_rev: 0,
            takeover_epoch: 0,
            speech_freeze_seq: 0,
            speech_freeze_leases: BTreeMap::new(),
            input_revoked: Arc::default(),
            hard_stopped: false,
            reopened_live_epoch: None,
            original_goal: String::new(),
            goal: String::new(),
            prohibitions: Vec::new(),
            user_utterances: Vec::new(),
            presentation: Default::default(),
            mode: OperatingMode::Live,
            capability: TurnCapability::ExecuteAuthorized,
            phase: None,
            verified_completed: false,
            front_pid: None,
            front_bundle: None,
            front_window_id: None,
            window_sig: 0,
            ax_struct_sig: None,
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            draft_digest: None,
            attachment_digest: None,
            send_grant: None,
            send_hold_vetoed: false,
            started_with_native_audio: false,
            dirty_gen: 0,
            selection_gen: 0,
            saved_at_dirty_gen: None,
            saved_dirty_by_scope: HashMap::new(),
            bold_on_selection_gen: None,
            failed_targets: HashMap::new(),
            uncertain_posted_type_state: HashMap::new(),
            frozen_typing_target: None,
            requirements: TaskRequirements::default(),
            effects: HashMap::new(),
            bound_docs: Vec::new(),
            next_doc_seq: 0,
            preexisting_word_files: HashSet::new(),
            attachment_transfer_hint: None,
            doc_receipts: HashMap::new(),
            inspect_cache: HashMap::new(),
            paired_receipts: VecDeque::new(),
            correction_queue: VecDeque::new(),
            next_correction_id: 0,
            share_scope: AuthorizedShareScope::default(),
            brief: None,
            active_list_rev: None,
            frozen_grants: Vec::new(),
            forbidden_paragraphs: HashSet::new(),
            cancelled_bold_paragraphs: HashSet::new(),
            cancelled_all_bold: false,
            pending_question: None,
            selected_disambiguation: None,
            started_at: None,
        }
    }
}

/// This callback contains only identifiers. No native title, model value,
/// keyboard shortcut or free-form text can authorize an operation.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BriefAction {
    session_gen: u64,
    task_id: u64,
    display_rev: u64,
    list_rev: u64,
    #[serde(default)]
    question_id: Option<u64>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    ids: Vec<String>,
}

pub(crate) enum BriefResponse {
    Answer(ResolvedQuestion),
    Source(Box<LocalBriefCommand>),
    Select(Box<ChecklistSelectionResult>),
}

pub struct TaskLedger {
    execution_changed: tokio::sync::watch::Sender<()>,
    next_task_id: AtomicU64,
    inner: Mutex<LedgerInner>,
}

impl Default for TaskLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskLedger {
    pub fn new() -> Self {
        Self {
            execution_changed: tokio::sync::watch::channel(()).0,
            next_task_id: AtomicU64::new(1),
            inner: Mutex::new(LedgerInner::default()),
        }
    }

    pub fn session_gen(&self) -> u64 {
        self.inner.lock().session_gen
    }

    /// Starts a brand-new user task, resetting per-task authorizations, receipts, and stops,
    /// while preserving `session_gen`, `display_rev`, and `next_brief_seq` within the session.
    /// Old task authorizations (`send_authorized`, `bound_docs`, `pending_question`) NEVER carry over.
    pub fn begin_task(&self, goal: &str) -> (u64, u64) {
        self.begin_task_with_mode(goal, OperatingMode::Live)
    }

    pub fn begin_task_with_mode(&self, goal: &str, mode: OperatingMode) -> (u64, u64) {
        self.reset_task(&mut self.inner.lock(), goal, mode)
    }

    /// A cancelled first poll cannot resurrect a stopped task or replace the
    /// next owner. Stop revokes the token before taking this same ledger lock.
    pub(crate) fn begin_execution(
        &self,
        goal: &str,
        mode: OperatingMode,
        token: &AtomicBool,
    ) -> Result<(u64, u64)> {
        let mut g = self.inner.lock();
        ensure!(!token.load(Ordering::Acquire), "INTERRUPTED_BY_USER");
        Ok(self.reset_task(&mut g, goal, mode))
    }

    fn reset_task(&self, g: &mut LedgerInner, goal: &str, mode: OperatingMode) -> (u64, u64) {
        let task_id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let session_gen = g.session_gen;
        let display_rev = g.display_rev;
        let next_brief_seq = g.next_brief_seq;
        let next_question_id = g.next_question_id;
        let prev_brief = g.brief.clone();
        let capability = derive_turn_capability(mode, goal);
        let reqs = if capability == TurnCapability::ExecuteAuthorized {
            derive_requirements(goal)
        } else {
            TaskRequirements::default()
        };
        let send_ok =
            capability == TurnCapability::ExecuteAuthorized && evaluate_send_authorization(goal);
        self.execution_changed.send_replace(());
        let share_scope = g.share_scope.clone();
        let takeover_epoch = g.takeover_epoch;
        let trimmed_goal = goal.trim().to_owned();
        let send_hold_vetoed = contains_send_hold(&trimmed_goal);
        let started_with_native_audio =
            trimmed_goal.starts_with("原声语音指令") || trimmed_goal.starts_with("原声回复");
        let prohibitions = extract_prohibitions(&trimmed_goal);
        // A correction can start between spawning the executor and its
        // first poll. Only keep speech belonging to that same execution.
        // InterruptController::reset permanently revokes the old token.
        let mut speech_freeze_leases = std::mem::take(&mut g.speech_freeze_leases);
        speech_freeze_leases.retain(|_, lease| {
            lease
                .owner
                .as_ref()
                .is_some_and(|v| !v.load(Ordering::Acquire))
        });
        g.retire_input();
        *g = LedgerInner {
            session_gen,
            display_rev,
            next_brief_seq,
            next_question_id,
            task_id,
            intent_rev: 1,
            scene_rev: 1,
            takeover_epoch,
            speech_freeze_seq: g.speech_freeze_seq.saturating_add(1),
            speech_freeze_leases,
            input_revoked: Arc::default(),
            hard_stopped: false,
            reopened_live_epoch: None,
            original_goal: trimmed_goal.clone(),
            goal: trimmed_goal.clone(),
            prohibitions,
            presentation: crate::presentation::Presentation::for_goal(&trimmed_goal),
            user_utterances: vec![trimmed_goal],
            mode,
            capability,
            phase: Some(TaskPhase::Working(SanitizedStage::Planning)),
            verified_completed: false,
            front_pid: None,
            front_bundle: None,
            front_window_id: None,
            window_sig: 0,
            ax_struct_sig: None,
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            draft_digest: None,
            attachment_digest: None,
            send_grant: send_ok.then_some(SendGrant {
                granted_at_rev: 1,
                bound_window_sig: None,
                bound_recipient_sig: None,
                bound_draft_digest: None,
                bound_attachment_digest: None,
                consumed: false,
                native_audio_unrestricted: false,
            }),
            send_hold_vetoed,
            started_with_native_audio,
            dirty_gen: 1,
            selection_gen: 1,
            saved_at_dirty_gen: None,
            saved_dirty_by_scope: HashMap::new(),
            bold_on_selection_gen: None,
            failed_targets: HashMap::new(),
            uncertain_posted_type_state: HashMap::new(),
            frozen_typing_target: None,
            requirements: reqs,
            effects: HashMap::new(),
            bound_docs: Vec::new(),
            next_doc_seq: 0,
            preexisting_word_files: HashSet::new(),
            attachment_transfer_hint: None,
            doc_receipts: HashMap::new(),
            inspect_cache: HashMap::new(),
            paired_receipts: VecDeque::with_capacity(MAX_PAIRED_RECEIPTS),
            correction_queue: VecDeque::new(),
            next_correction_id: 0,
            share_scope,
            brief: prev_brief,
            active_list_rev: None,
            frozen_grants: Vec::new(),
            forbidden_paragraphs: HashSet::new(),
            cancelled_bold_paragraphs: HashSet::new(),
            cancelled_all_bold: false,
            pending_question: None,
            selected_disambiguation: None,
            started_at: Some(Instant::now()),
        };
        (task_id, 1)
    }

    /// Atomically applies an in-flight user correction/amendment to the active task under ONE lock:
    /// bumps `intent_rev`, re-evaluates `send_grant` (latest utterance holds veto priority),
    /// updates requirements, checklist cancellations, AND embedded display commands, AND ONLY THEN
    /// leaves any independent speech leases intact.
    pub fn amend_intent(&self, merged_goal: &str, latest_utterance: &str) -> (u64, u64) {
        let mut g = self.inner.lock();
        if g.task_id == 0 {
            drop(g);
            return self.begin_task(merged_goal);
        }
        Self::apply_amend_locked(&mut g, merged_goal, latest_utterance);
        (g.task_id, g.intent_rev)
    }

    /// Atomically merges a live utterance onto the running task's goal, applies `amend_intent`,
    /// applies any embedded display effect (such as `"先别发，把简报收起来"`), and releases
    /// matching speech-freeze lease — all under ONE lock before the message is enqueued so NO stale
    /// write ticket can ever slip past unfreeze before `intent_rev` / `send_grant` updates.
    pub fn apply_live_amendment(
        &self,
        latest_utterance: &str,
        max_goal_chars: usize,
    ) -> (u64, u64, Option<BriefSnapshot>) {
        self.apply_live_amendment_with_seq(latest_utterance, max_goal_chars, None)
    }

    /// Same as `apply_live_amendment`, except when `freeze_seq` is provided, releases ONLY that
    /// lease token so an older speech utterance can NEVER unfreeze a newer overlapping speech onset!
    pub fn apply_live_amendment_with_seq(
        &self,
        latest_utterance: &str,
        max_goal_chars: usize,
        freeze_seq: Option<u64>,
    ) -> (u64, u64, Option<BriefSnapshot>) {
        let mut g = self.inner.lock();
        if g.task_id == 0 {
            drop(g);
            let (tid, rev) = self.begin_task(latest_utterance);
            return (tid, rev, None);
        }
        let merged = merge_goal_tail_internal(&g.goal, latest_utterance, max_goal_chars);
        let brief_changed = Self::apply_amend_locked(&mut g, &merged, latest_utterance);
        if let Some(tok) = freeze_seq {
            g.speech_freeze_leases.remove(&tok);
            self.execution_changed.send_replace(());
        }
        let snap = brief_changed.then(|| g.brief.clone()).flatten();
        (g.task_id, g.intent_rev, snap)
    }

    /// Applies compound safety/veto + display commands even when no active loop is running
    /// (e.g. `"先别发，把简报收起来"` typed or spoken while paused/idle), revoking send permission,
    /// bumping `intent_rev`, and updating brief visibility atomically.
    pub fn apply_idle_veto_and_display(
        &self,
        utterance: &str,
        freeze_seq: Option<u64>,
    ) -> Option<BriefSnapshot> {
        let trimmed = utterance.trim();
        let has_veto = contains_send_hold(trimmed) || utterance_has_cancellation(trimmed);
        let has_display = contains_display_directive(trimmed);
        if !has_veto || !has_display {
            return None;
        }
        let mut g = self.inner.lock();
        if g.task_id != 0 {
            let merged = merge_goal_tail_internal(&g.goal, trimmed, 280);
            Self::apply_amend_locked(&mut g, &merged, trimmed);
        } else {
            g.send_grant = None;
            Self::apply_embedded_display_effect_locked(&mut g, trimmed);
        }
        if let Some(tok) = freeze_seq {
            g.speech_freeze_leases.remove(&tok);
            self.execution_changed.send_replace(());
        }
        g.brief.clone()
    }

    fn apply_amend_locked(g: &mut LedgerInner, merged_goal: &str, latest_utterance: &str) -> bool {
        g.advance_intent();
        g.goal = merged_goal.trim().to_owned();
        if !latest_utterance.trim().is_empty() {
            g.user_utterances.push(latest_utterance.trim().to_owned());
            if g.user_utterances.len() > 32 {
                g.user_utterances.remove(0);
            }
        }
        for p in extract_prohibitions(latest_utterance) {
            if !g.prohibitions.contains(&p) {
                g.prohibitions.push(p);
            }
        }
        g.verified_completed = false;
        g.requirements.done_observation_verified = false;
        let latest = latest_utterance.trim();
        let proposed = derive_turn_capability(g.mode, latest);
        let explicit_launch = split_clauses(latest)
            .iter()
            .any(|c| clause_has_affirmative_open(c));
        let explicit_execution = explicit_launch || mentions_affirmative_execution_subset(latest);
        let replace_target = (explicit_launch
            || ["改成", "改为", "改点", "换成", "换到", "改打开", "instead "]
                .iter()
                .any(|kw| latest.contains(kw)))
            && !latest.contains("加粗")
            && !latest.contains("改写");
        let wanted = crate::presentation::Presentation::for_goal(latest);
        if wanted.request().is_some()
            || replace_target
            || explicit_execution
            || latest.contains("不用画")
            || latest.contains("只用文字")
        {
            g.presentation = wanted;
        }
        let before = g.capability;
        if !proposed.allows_os_mutation()
            || proposed == TurnCapability::InspectOnly
            || (explicit_execution && g.mode == OperatingMode::Live)
        {
            g.capability = proposed;
        }
        if g.capability != before || replace_target {
            g.send_grant = None;
            g.requirements = if g.capability == TurnCapability::ExecuteAuthorized {
                derive_requirements(latest)
            } else {
                TaskRequirements::default()
            };
            g.failed_targets.clear();
            g.uncertain_posted_type_state.clear();
        } else if g.capability == TurnCapability::ExecuteAuthorized {
            update_requirements_on_amend(&mut g.requirements, merged_goal, latest);
            if explicit_execution {
                g.requirements.verified_actions_at_rev = 0;
            }
        }
        // Re-evaluate send permission with latest utterance holding strict veto priority!
        let rev_now = g.intent_rev;
        if g.capability != TurnCapability::ExecuteAuthorized || contains_send_hold(latest_utterance)
        {
            g.send_grant = None;
            g.requirements.needs_send_delivery = false;
        } else if contains_explicit_send(latest_utterance) {
            g.send_grant = Some(SendGrant {
                granted_at_rev: rev_now,
                bound_window_sig: (g.window_sig != 0).then_some(g.window_sig),
                bound_recipient_sig: g.recipient_sig.clone(),
                bound_draft_digest: g.draft_digest,
                bound_attachment_digest: g.attachment_digest.clone(),
                consumed: false,
                native_audio_unrestricted: false,
            });
            g.requirements.needs_send_delivery = true;
            g.requirements.send_verified = false;
        } else if !evaluate_send_authorization(merged_goal) {
            g.send_grant = None;
            g.requirements.needs_send_delivery = false;
        }
        let c_changed = Self::apply_checklist_amendment_locked(g, latest_utterance);
        let d_changed = Self::apply_embedded_display_effect_locked(g, latest_utterance);
        c_changed || d_changed
    }

    fn apply_embedded_display_effect_locked(g: &mut LedgerInner, latest: &str) -> bool {
        let Some(brief) = g.brief.as_mut() else {
            return false;
        };
        let mut changed = false;
        if latest.contains("收起") || latest.contains("把这份收起来") || latest.contains("先收起来")
        {
            brief.collapsed = true;
            brief.reopen = false;
            changed = true;
        } else if latest.contains("重新打开简报")
            || latest.contains("展开简报")
            || latest.contains("打开刚才的回答")
        {
            brief.collapsed = false;
            brief.reopen = true;
            changed = true;
        }
        if let Some((font_delta, theme, anchor)) = parse_style_tokens(latest) {
            if let Some(d) = font_delta {
                brief.style.font_scale = (brief.style.font_scale + d).clamp(0.8, 1.6);
                changed = true;
            }
            if let Some(th) = theme {
                brief.style.theme = th.to_owned();
                changed = true;
            }
            if let Some(anc) = anchor {
                brief.style.anchor = anc.to_owned();
                changed = true;
            }
        }
        if changed {
            g.display_rev = g.display_rev.saturating_add(1);
            brief.display_rev = g.display_rev;
        }
        changed
    }

    fn apply_checklist_amendment_locked(g: &mut LedgerInner, latest: &str) -> bool {
        let Some(brief) = g.brief.as_mut() else {
            return false;
        };
        if brief.checklist.is_empty() {
            return false;
        }
        let mut changed = false;
        let cancel_bold = latest.contains("不要加粗")
            || latest.contains("不用加粗")
            || latest.contains("取消加粗")
            || latest.contains("不加粗")
            || latest.contains("去掉加粗");
        let cancel_rewrite = latest.contains("不要改写")
            || latest.contains("不用改写")
            || latest.contains("取消改写");
        let cancelled_ordinals = parse_cancelled_item_ordinals(latest);

        let mut cancelled_ids: Vec<String> = Vec::new();
        for item in &mut brief.checklist {
            let cancel_this = (cancel_bold && item.kind == ChecklistEditKind::FormatBold)
                || (cancel_rewrite && item.kind == ChecklistEditKind::Rewrite)
                || cancelled_ordinals.contains(&item.number);
            if cancel_this {
                cancelled_ids.push(item.id.clone());
                if item.kind == ChecklistEditKind::FormatBold {
                    if let Some(p) = item.paragraph {
                        g.cancelled_bold_paragraphs.insert(p);
                    } else {
                        g.cancelled_all_bold = true;
                    }
                    g.requirements.needs_word_bold = false;
                    g.requirements.word_bold_verified = false;
                } else if let Some(p) = item.paragraph {
                    g.forbidden_paragraphs.insert(p);
                }
                if item.kind == ChecklistEditKind::Rewrite {
                    g.requirements.needs_word_rewrite = false;
                    g.requirements.word_rewrite_verified = false;
                }
                if item.status != ChecklistStatus::Cancelled {
                    item.status = ChecklistStatus::Cancelled;
                    item.verified_at_rev = None;
                    changed = true;
                }
            }
        }
        if cancel_bold && g.cancelled_bold_paragraphs.is_empty() {
            g.cancelled_all_bold = true;
        }
        if !cancelled_ids.is_empty() || cancel_bold || cancel_rewrite {
            g.frozen_grants.retain(|gr| {
                let drop_by_id = cancelled_ids.contains(&gr.item_id);
                let drop_by_bold = cancel_bold && gr.kind == ChecklistEditKind::FormatBold;
                let drop_by_rew = cancel_rewrite && gr.kind == ChecklistEditKind::Rewrite;
                !(drop_by_id || drop_by_bold || drop_by_rew)
            });
            // Keep paragraphs still covered by another active grant out of forbidden_paragraphs.
            for gr in &g.frozen_grants {
                if let Some(p) = gr.paragraph {
                    g.forbidden_paragraphs.remove(&p);
                }
            }
            if g.active_list_rev.is_some() {
                g.requirements.needs_word_rewrite =
                    g.frozen_grants.iter().any(|gr| gr.allow_rewrite);
                g.requirements.needs_word_bold = g.frozen_grants.iter().any(|gr| gr.allow_bold);
            }
        }
        if changed {
            g.display_rev = g.display_rev.saturating_add(1);
            brief.display_rev = g.display_rev;
            brief.reopen = false;
        }
        changed
    }

    pub fn current_ids(&self) -> (u64, u64, u64) {
        let g = self.inner.lock();
        (g.task_id, g.intent_rev, g.scene_rev)
    }

    pub(crate) fn check_control_title(&self, label: &str) -> Result<()> {
        if let Some(reason) =
            crate::desktop_goal::blocked_control(&self.inner.lock().prohibitions, label)
        {
            bail!("GOAL_GUARD: {reason}");
        }
        Ok(())
    }

    pub(crate) fn desktop_target(&self) -> Option<crate::desktop_goal::Target> {
        self.inner.lock().requirements.desktop.clone()
    }

    /// Commit a single readback, never cache it for a later done call.
    pub(crate) fn finish_desktop(
        &self,
        proof: crate::desktop_goal::Readback,
        token: &AtomicBool,
    ) -> bool {
        let mut g = self.inner.lock();
        if token.load(Ordering::Acquire)
            || !g.share_scope.active
            || g.focus_ambiguous
            || !proof.matches(
                g.requirements.desktop.as_ref(),
                crate::desktop_goal::Window {
                    pid: g.front_pid,
                    id: g.front_window_id,
                },
                g.front_bundle.as_deref(),
                (g.task_id, g.intent_rev, g.scene_rev),
                g.share_scope.share_epoch,
                g.takeover_epoch,
            )
        {
            return false;
        }
        let Ok(label) = Self::check_completion(&g, Some(&proof)) else {
            return false;
        };
        g.verified_completed = true;
        g.leave_working(TaskPhase::Done { label });
        self.execution_changed.send_replace(());
        true
    }

    pub fn current_goal(&self) -> String {
        self.inner.lock().goal.clone()
    }

    /// Read the exact completed launch and its foreground receipt under
    /// one lock. A text answer alone can never acknowledge an activation.
    pub(crate) fn verified_launch_bundle(&self, goal: &str, after: u64) -> Option<String> {
        let g = self.inner.lock();
        if g.task_id > after
            && g.intent_rev == 1
            && g.goal == goal
            && g.verified_completed
            && !g.hard_stopped
            && matches!(g.phase, Some(TaskPhase::Done { .. }))
            && g.front_pid.is_some()
        {
            return g.front_bundle.clone();
        }
        None
    }

    pub fn current_capability(&self) -> TurnCapability {
        self.inner.lock().capability
    }

    pub(crate) fn presentation(&self) -> crate::presentation::Presentation {
        self.inner.lock().presentation
    }

    pub(crate) fn acknowledge_marker(&self, ids: (u64, u64, u64), action: &AgentAction) {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) == ids
            && matches!(g.phase, Some(TaskPhase::Working(_)))
            && g.speech_freeze_leases.is_empty()
        {
            g.presentation.mounted(action);
        }
    }

    pub(crate) fn acknowledge_canvas(
        &self,
        ids: (u64, u64, u64),
        marks: &[crate::presentation::MarkerStyle],
    ) {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) == ids
            && matches!(g.phase, Some(TaskPhase::Working(_)))
            && g.speech_freeze_leases.is_empty()
        {
            g.presentation.mounted_canvas(marks);
        }
    }

    pub(crate) fn point_request(&self) -> Option<(u64, Option<crate::pointing::ClickKind>)> {
        let g = self.inner.lock();
        let latest = g.user_utterances.last()?;
        crate::pointing::refers(latest)
            .then(|| (g.intent_rev, crate::pointing::direct_click(latest)))
    }

    pub(crate) fn cancel_pending_point(&self, ids: (u64, u64, u64)) {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) == ids
            && matches!(g.phase, Some(TaskPhase::Working(_)))
            && !g.capability.allows_os_mutation()
            && g.presentation.single_point(&g.goal)
        {
            g.leave_working(TaskPhase::Cancelled);
            g.send_grant = None;
            self.execution_changed.send_replace(());
        }
    }

    pub(crate) fn finish_native_point(
        &self,
        ids: (u64, u64, u64),
        share_epoch: u64,
        token: &AtomicBool,
    ) -> bool {
        let mut g = self.inner.lock();
        if token.load(Ordering::Acquire)
            || !g.share_scope.active
            || g.share_scope.share_epoch != share_epoch
            || (g.task_id, g.intent_rev, g.scene_rev) != ids
            || !g.presentation.single_point(&g.goal)
            || g.capability.allows_os_mutation()
            || !g.speech_freeze_leases.is_empty()
            || !matches!(g.phase, Some(TaskPhase::Working(_)))
        {
            return false;
        }
        let original = std::mem::take(&mut g.presentation);
        if Self::check_done_evidence_locked(&g).is_err() {
            g.presentation = original;
            return false;
        }
        g.leave_working(TaskPhase::Answered {
            label: "Done · 已标注",
        });
        true
    }

    pub(crate) fn acknowledge_walkthrough(&self, ids: (u64, u64, u64)) {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) == ids
            && matches!(g.phase, Some(TaskPhase::Working(_)))
            && g.speech_freeze_leases.is_empty()
        {
            g.presentation.walkthrough = false;
        }
    }

    /// A local citation is a preview of source material, never an answer,
    /// receipt or checklist. It has its own display revision and no authority.
    pub(crate) fn article_preview(
        &self,
        ids: (u64, u64, u64),
        epoch: u64,
        body: String,
    ) -> Option<BriefSnapshot> {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) != ids
            || !g.share_scope.active
            || g.share_scope.share_epoch != epoch
            || !matches!(g.phase, Some(TaskPhase::Working(_)))
            || !g.speech_freeze_leases.is_empty()
            || g.pending_question.is_some()
            || g.brief
                .as_ref()
                .is_some_and(|b| !b.checklist.is_empty() || b.collapsed || b.task_id == ids.0)
        {
            return None;
        }
        g.display_rev = g.display_rev.saturating_add(1);
        Some(BriefSnapshot {
            task_id: g.task_id,
            session_gen: g.session_gen,
            display_rev: g.display_rev,
            brief_id: format!("source_{}_{}", g.task_id, g.display_rev),
            list_rev: 0,
            title: "正在核对原文".into(),
            style: g
                .brief
                .as_ref()
                .map(|p| p.style.clone())
                .unwrap_or_default(),
            sections: vec![BriefSection {
                heading: "文章摘录".into(),
                body,
            }],
            checklist: Vec::new(),
            sources: Vec::new(),
            status_note: None,
            pending_question: None,
            ephemeral: true,
            collapsed: false,
            reopen: true,
            bound_bundle_id: g.front_bundle.clone(),
        })
    }

    pub(crate) fn acknowledge_brief(&self, ids: (u64, u64, u64), display_rev: u64) -> bool {
        let mut g = self.inner.lock();
        if (g.task_id, g.intent_rev, g.scene_rev) != ids
            || g.display_rev != display_rev
            || !matches!(g.phase, Some(TaskPhase::Working(_)))
            || !g.speech_freeze_leases.is_empty()
        {
            return false;
        }
        let Some(brief) = &g.brief else {
            return false;
        };
        if brief.display_rev != display_rev || brief.ephemeral {
            return false;
        }
        let has_items = !brief.checklist.is_empty();
        let has_content = has_items || brief.sections.iter().any(|s| !s.body.trim().is_empty());
        if has_items {
            g.presentation.checklist = false;
        }
        if has_content {
            g.presentation.brief = false;
        }
        has_content
    }

    pub fn set_capability(&self, cap: TurnCapability) {
        self.inner.lock().capability = cap;
    }

    pub fn is_send_authorized(&self) -> bool {
        self.inner
            .lock()
            .send_grant
            .as_ref()
            .is_some_and(|sg| !sg.consumed)
    }

    /// A completed browser navigation correction can borrow the current
    /// execution loop, never a typed task, an unresolved write or a question.
    /// This predicate does not grant input. The normal ticket is still needed.
    pub(crate) fn accepts_voice_navigation(&self) -> bool {
        let g = self.inner.lock();
        g.mode == OperatingMode::Live
            && g.started_with_native_audio
            && g.original_goal.starts_with("原声语音指令（")
            && g.capability == TurnCapability::ExecuteAuthorized
            && matches!(g.phase, Some(TaskPhase::Working(
                SanitizedStage::Planning | SanitizedStage::Observing | SanitizedStage::Navigating
            )))
            && !g.hard_stopped
            && !g.focus_ambiguous
            && !g.web_messaging
            && !g.send_hold_vetoed
            && g.prohibitions.is_empty()
            && g.pending_question.is_none()
            // begin_execution reserves generation one for the untouched task.
            && g.dirty_gen == 1
            && g.frozen_typing_target.is_none()
            && g.uncertain_posted_type_state.is_empty()
            && g.requirements.desktop.is_none()
            && !g.requirements.needs_send_delivery
            && !crate::page_read::fixed_view(&g.goal)
            && !crate::safety::ask_each(&g.goal)
    }

    fn veto_send(g: &mut LedgerInner) {
        g.send_hold_vetoed = true;
        g.send_grant = None;
        g.requirements.needs_send_delivery = false;
    }

    /// A preview can revoke a send for its own in-flight task. It can
    /// never grant permission, change the goal or submit any part of it.
    pub(crate) fn veto_spoken_send(&self, freeze: u64) {
        let mut g = self.inner.lock();
        if g.speech_freeze_leases.contains_key(&freeze) {
            Self::veto_send(&mut g);
        }
    }

    /// Publish a spoken correction and invalidate stale tickets before
    /// releasing its speech lease. A closed receiver changes no authority.
    pub(crate) fn publish_audio<E>(
        &self,
        hold: bool,
        publish: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), E> {
        let mut g = self.inner.lock();
        publish()?;
        if g.task_id != 0 {
            g.advance_intent();
            g.send_grant = None;
            if hold {
                Self::veto_send(&mut g);
            }
        }
        Ok(())
    }

    /// Configures outbound send authorization for native-audio turns (`gpt-6.3-astra` /
    /// `doubao-seed`) where no local text transcript exists and `goal` is a placeholder like
    /// `"原声语音指令（2500ms）"`.
    /// - When `require_extra_safety == false` (Settings → "额外的安全检查" is OFF) and no
    ///   send-hold veto is recorded, grants an unbound `native_audio_unrestricted` send grant so
    ///   the multimodal model that directly heard the user's voice can execute spoken send
    ///   commands immediately instead of deadlocking in `SEND_BLOCKED`.
    /// - When `require_extra_safety == true`, keeps outbound sends gated until explicitly confirmed.
    pub fn apply_native_audio_send_policy(&self, require_extra_safety: bool) {
        self.apply_audio_policy(require_extra_safety, false);
    }

    pub(crate) fn apply_audio_policy(&self, require_extra_safety: bool, hold: bool) {
        let mut g = self.inner.lock();
        if g.task_id == 0 || g.capability != TurnCapability::ExecuteAuthorized {
            return;
        }
        g.started_with_native_audio = true;
        if hold || contains_send_hold(&g.goal) {
            Self::veto_send(&mut g);
        }
        if require_extra_safety || g.send_hold_vetoed {
            if g.send_grant
                .as_ref()
                .is_some_and(|sg| sg.native_audio_unrestricted)
            {
                g.send_grant = None;
            }
            return;
        }
        if g.send_grant.is_none() {
            g.send_grant = Some(SendGrant {
                granted_at_rev: g.intent_rev,
                bound_window_sig: None,
                bound_recipient_sig: None,
                bound_draft_digest: None,
                bound_attachment_digest: None,
                consumed: false,
                native_audio_unrestricted: true,
            });
        }
    }

    /// Synchronizes an intent string extracted from native audio (e.g. via `record_intent` or
    /// `[意图]`):
    /// - Model summaries may ALWAYS tighten restrictions (`"暂不发送"`, `"不发送"`, `"别发"`,
    ///   `"先看看"`, `"保留草稿"`) -> immediately sets `send_hold_vetoed = true` and revokes
    ///   `send_grant`.
    /// - Model summaries can NEVER overturn an existing `send_hold_vetoed`, NEVER grant send on a
    ///   typed text task (`!started_with_native_audio`), and NEVER grant send on a neutral summary
    ///   lacking explicit send authorization. Only real user instructions (`begin_task` /
    ///   `apply_live_amendment`) may authorize or re-open send after a user hold!
    pub fn sync_extracted_intent(&self, intent: &str, require_extra_safety: bool) {
        let trimmed = intent.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut g = self.inner.lock();
        if g.task_id == 0 || g.capability != TurnCapability::ExecuteAuthorized {
            return;
        }
        if contains_send_hold(trimmed) {
            Self::veto_send(&mut g);
            return;
        }
        // Never allow a model-generated summary to clear a user veto or grant send on typed tasks.
        if g.send_hold_vetoed || !g.started_with_native_audio {
            return;
        }
        if contains_explicit_send(trimmed) && g.send_grant.is_none() {
            g.send_grant = Some(SendGrant {
                granted_at_rev: g.intent_rev,
                bound_window_sig: None,
                bound_recipient_sig: None,
                bound_draft_digest: None,
                bound_attachment_digest: None,
                consumed: false,
                native_audio_unrestricted: !require_extra_safety,
            });
        }
    }

    pub fn takeover_epoch(&self) -> u64 {
        self.inner.lock().takeover_epoch
    }

    /// Synchronizes `TaskLedger`'s baseline `takeover_epoch` with `HumanInterruptMonitor` when a
    /// fresh task execution starts (after `interrupt.reset()`), never advancing backwards.
    pub fn sync_takeover_epoch(&self, hw_epoch: u64) {
        let mut g = self.inner.lock();
        if hw_epoch > g.takeover_epoch {
            g.takeover_epoch = hw_epoch;
        }
    }

    /// Invoked whenever physical human mouse/keyboard takeover occurs (R1).
    /// Immediately invalidates all previously issued `WriteTicket`s and pauses the active task so
    /// no queued/post-confirm action can ever fire even after the 140ms cooldown expires!
    pub fn notify_human_takeover(&self, epoch: u64) -> u64 {
        let mut g = self.inner.lock();
        self.execution_changed.send_replace(());
        let next = epoch.max(g.takeover_epoch.saturating_add(1));
        g.takeover_epoch = next;
        g.verified_completed = false;
        if g.task_id != 0 && !g.hard_stopped && matches!(g.phase, Some(TaskPhase::Working(_))) {
            g.leave_working(TaskPhase::Paused {
                reason: "用户已接管键鼠输入，已暂停旧操作等待继续".into(),
            });
        }
        next
    }

    /// Invoked whenever a confirmation banner is rejected or timed out (R2):
    /// immediately revokes outbound `SendGrant` and bumps `intent_rev` so no stale/late action
    /// can ever execute after a denial.
    pub fn record_confirm_rejected(&self) {
        let mut g = self.inner.lock();
        g.send_grant = None;
        g.requirements.needs_send_delivery = false;
        g.advance_intent();
        g.verified_completed = false;
    }

    /// Updates observed draft/attachment digest (R2). If a `SendGrant` was already bound to an
    /// earlier draft or attachment, mutating it immediately invalidates the grant!
    pub fn update_send_draft_context(
        &self,
        draft_digest: Option<u64>,
        attachment_digest: Option<&str>,
    ) {
        let mut g = self.inner.lock();
        let draft_changed =
            draft_digest.is_some() && g.draft_digest.is_some() && g.draft_digest != draft_digest;
        let attach_changed = attachment_digest.is_some()
            && g.attachment_digest.is_some()
            && g.attachment_digest.as_deref() != attachment_digest;
        if let Some(d) = draft_digest {
            g.draft_digest = Some(d);
        }
        if let Some(a) = attachment_digest {
            g.attachment_digest = Some(a.to_owned());
        }
        let draft_now = g.draft_digest;
        let attach_now = g.attachment_digest.clone();
        let mut invalidate = false;
        if let Some(sg) = g.send_grant.as_mut() {
            if !sg.native_audio_unrestricted {
                if let (Some(bound), Some(now)) = (sg.bound_draft_digest, draft_now) {
                    if bound != now {
                        invalidate = true;
                    }
                } else if draft_changed {
                    invalidate = true;
                } else if sg.bound_draft_digest.is_none() {
                    sg.bound_draft_digest = draft_now;
                }
                if !invalidate {
                    if let (Some(bound), Some(now)) =
                        (sg.bound_attachment_digest.as_deref(), attach_now.as_deref())
                    {
                        if bound != now {
                            invalidate = true;
                        }
                    } else if attach_changed {
                        invalidate = true;
                    } else if sg.bound_attachment_digest.is_none() {
                        sg.bound_attachment_digest = attach_now;
                    }
                }
            }
        }
        if invalidate {
            g.send_grant = None;
        }
    }

    /// Acquires a multi-lease speech-freeze token on local acoustic speech onset (R6).
    /// Overlapping utterances each hold their own lease; releasing an older lease NEVER unfreezes
    /// a newer speech onset!
    pub fn acquire_speech_freeze(&self, anchor: Option<UtteranceAnchor>) -> u64 {
        self.freeze_input(anchor, None)
    }

    pub(crate) fn freeze_input(
        &self,
        anchor: Option<UtteranceAnchor>,
        owner: Option<std::sync::Arc<AtomicBool>>,
    ) -> u64 {
        let mut g = self.inner.lock();
        g.speech_freeze_seq = g.speech_freeze_seq.saturating_add(1);
        let tok = g.speech_freeze_seq;
        g.speech_freeze_leases.insert(
            tok,
            FreezeLease {
                token: tok,
                anchor,
                acquired_at: Instant::now(),
                owner,
            },
        );
        self.execution_changed.send_replace(());
        tok
    }

    // A long, continuously transcribed correction is not an abandoned
    // lease. Keep the original acoustic anchor for latency measurements.
    #[allow(dead_code)]
    pub(crate) fn speech_progress(&self, token: u64) {
        if let Some(lease) = self.inner.lock().speech_freeze_leases.get_mut(&token) {
            lease.acquired_at = Instant::now();
        }
    }

    pub(crate) fn release_input_impulse(&self, token: u64) -> bool {
        let mut g = self.inner.lock();
        // Never clear even a short transient around a send or an
        // unreconciled edit. Sustained or undecoded speech stays frozen.
        if g.send_grant.is_some()
            || g.frozen_typing_target.is_some()
            || g.speech_freeze_leases.remove(&token).is_none()
        {
            return false;
        }
        self.execution_changed.send_replace(());
        true
    }

    pub fn release_speech_freeze(&self, token: u64) {
        let mut g = self.inner.lock();
        if g.speech_freeze_leases.remove(&token).is_some() {
            self.execution_changed.send_replace(());
        }
    }

    pub(crate) fn watch_execution(&self) -> tokio::sync::watch::Receiver<()> {
        self.execution_changed.subscribe()
    }

    /// Register for notifications before inspecting state. A fast transcript cannot
    /// be missed, and the deadline works even if both network streams fall silent.
    pub(crate) async fn wait_for_execution(
        &self,
        task_id: u64,
        changes: &mut tokio::sync::watch::Receiver<()>,
    ) -> bool {
        loop {
            changes.borrow_and_update();
            let until = {
                let g = self.inner.lock();
                if g.task_id != task_id
                    || g.hard_stopped
                    || !matches!(g.phase, Some(TaskPhase::Working(_)))
                {
                    return false;
                }
                let Some(first) = g
                    .speech_freeze_leases
                    .values()
                    .min_by_key(|l| l.acquired_at)
                else {
                    return true;
                };
                first.acquired_at + DEFAULT_FREEZE_MAX_AGE
            };
            tokio::select! {
                _ = changes.changed() => {}
                _ = tokio::time::sleep_until(until.into()) => {
                    self.expire_stale_speech_freezes(DEFAULT_FREEZE_MAX_AGE);
                }
            }
        }
    }

    pub(crate) fn interrupt_unfinished_speech(&self, token: u64) {
        let mut g = self.inner.lock();
        if g.speech_freeze_leases.remove(&token).is_some() {
            Self::pause_unclear_speech(&mut g);
            self.execution_changed.send_replace(());
        }
    }

    fn pause_unclear_speech(g: &mut LedgerInner) {
        if !g.hard_stopped && matches!(g.phase, Some(TaskPhase::Working(_))) {
            g.leave_working(TaskPhase::Paused {
                reason: "没听清，已暂停。请重说指令，或说「继续」。".into(),
            });
            // The interrupted clause could have been a veto.
            g.send_grant = None;
            g.verified_completed = false;
        }
    }

    /// Expires speech-freeze leases older than `max_age` (R6). Instead of silently allowing stale
    /// writes to resume, transitions any active `Working` task into `Paused`!
    pub fn expire_stale_speech_freezes(&self, max_age: Duration) -> bool {
        let mut g = self.inner.lock();
        let now = Instant::now();
        let had_expired = g
            .speech_freeze_leases
            .values()
            .any(|l| now.saturating_duration_since(l.acquired_at) >= max_age);
        if !had_expired {
            return false;
        }
        g.speech_freeze_leases
            .retain(|_, l| now.saturating_duration_since(l.acquired_at) < max_age);
        Self::pause_unclear_speech(&mut g);
        self.execution_changed.send_replace(());
        true
    }

    /// Backwards-compatible wrapper around `acquire_speech_freeze(None)`.
    pub fn freeze_for_speech(&self) -> u64 {
        self.acquire_speech_freeze(None)
    }

    /// Releases the matching lease token (`release_speech_freeze`).
    pub fn unfreeze_for_speech_seq(&self, seq: u64) {
        self.release_speech_freeze(seq);
    }

    pub(crate) fn has_speech_lease(&self, token: u64) -> bool {
        self.inner.lock().speech_freeze_leases.contains_key(&token)
    }

    pub fn is_speech_frozen(&self) -> bool {
        !self.inner.lock().speech_freeze_leases.is_empty()
    }

    // -----------------------------------------------------------------------
    // R5: Ordered Live Correction Queue
    // -----------------------------------------------------------------------

    pub fn enqueue_correction(&self, text: &str, intent_rev: u64) -> u64 {
        let mut g = self.inner.lock();
        g.next_correction_id = g.next_correction_id.saturating_add(1);
        let id = g.next_correction_id;
        g.correction_queue.push_back(PendingCorrection {
            id,
            intent_rev,
            text: text.trim().to_owned(),
            state: CorrectionState::Queued,
        });
        while g.correction_queue.len() > 32 {
            g.correction_queue.pop_front();
        }
        id
    }

    pub fn next_unsent_correction(&self) -> Option<(u64, u64, String)> {
        let g = self.inner.lock();
        g.correction_queue
            .iter()
            .find(|c| c.state == CorrectionState::Queued)
            .map(|c| (c.id, c.intent_rev, c.text.clone()))
    }

    pub fn mark_correction_sent(&self, corr_id: u64) {
        let mut g = self.inner.lock();
        if let Some(c) = g.correction_queue.iter_mut().find(|c| c.id == corr_id) {
            c.state = CorrectionState::SentToWs { corr_id };
        }
    }

    /// Marks the specified correction (and any older queued/sent corrections superseded by it)
    /// as applied on `response_id`, returning its `intent_rev`.
    pub fn mark_correction_applied(&self, corr_id: u64, response_id: &str) -> Option<u64> {
        let mut g = self.inner.lock();
        let target_rev = g
            .correction_queue
            .iter()
            .find(|c| c.id == corr_id)
            .map(|c| c.intent_rev)?;
        for c in &mut g.correction_queue {
            if c.id <= corr_id
                && matches!(
                    c.state,
                    CorrectionState::Queued
                        | CorrectionState::SentToWs { .. }
                        | CorrectionState::FallbackNextTurn
                )
            {
                c.state = CorrectionState::Applied {
                    response_id: response_id.to_owned(),
                };
            }
        }
        Some(target_rev)
    }

    /// Marks any sent-but-unapplied corrections for next-turn prompt fallback (e.g. on WS drop,
    /// `steering_not_supported`, or `SteerFailed`).
    pub fn mark_all_sent_corrections_fallback(&self) {
        let mut g = self.inner.lock();
        for c in &mut g.correction_queue {
            if matches!(c.state, CorrectionState::SentToWs { .. }) {
                c.state = CorrectionState::FallbackNextTurn;
            }
        }
    }

    /// Consumes all unapplied corrections (`Queued` or `FallbackNextTurn`) ONCE for injection
    /// into the next request prompt so corrections are never lost AND never duplicated!
    pub fn take_unapplied_corrections_for_prompt(&self) -> Vec<(u64, String)> {
        let mut g = self.inner.lock();
        let mut out = Vec::new();
        for c in &mut g.correction_queue {
            if matches!(
                c.state,
                CorrectionState::Queued | CorrectionState::FallbackNextTurn
            ) {
                out.push((c.id, c.text.clone()));
                c.state = CorrectionState::Applied {
                    response_id: "prompt_injected".into(),
                };
            }
        }
        out
    }

    /// True if there is any unapplied correction whose `intent_rev > response_intent_rev`,
    /// preventing an intermediate steered response A from writing while newer correction B is queued!
    pub fn has_unapplied_newer_correction(&self, response_intent_rev: u64) -> bool {
        let g = self.inner.lock();
        g.correction_queue.iter().any(|c| {
            c.intent_rev > response_intent_rev
                && !matches!(c.state, CorrectionState::Applied { .. })
        })
    }

    pub fn has_any_unapplied_correction(&self) -> bool {
        let g = self.inner.lock();
        g.correction_queue
            .iter()
            .any(|c| !matches!(c.state, CorrectionState::Applied { .. }))
    }

    // -----------------------------------------------------------------------
    // R7: Unified Privacy & Screen-Share Egress Boundary
    // -----------------------------------------------------------------------

    pub fn grant_screen_share(&self, mode: ShareScopeMode) -> u64 {
        let mut g = self.inner.lock();
        g.retire_input();
        g.send_grant = None;
        g.share_scope.share_epoch = g.share_scope.share_epoch.saturating_add(1);
        g.share_scope.active = mode != ShareScopeMode::None;
        g.share_scope.mode = mode;
        g.share_scope.granted_at = Some(Instant::now());
        g.inspect_cache.clear();
        g.share_scope.share_epoch
    }

    pub fn revoke_screen_share(&self) -> u64 {
        let mut g = self.inner.lock();
        g.retire_input();
        g.share_scope.share_epoch = g.share_scope.share_epoch.saturating_add(1);
        g.share_scope.active = false;
        g.share_scope.mode = ShareScopeMode::None;
        g.inspect_cache.clear();
        g.send_grant = None;
        g.share_scope.share_epoch
    }

    pub fn share_epoch(&self) -> u64 {
        self.inner.lock().share_scope.share_epoch
    }

    pub fn is_screen_share_active(&self) -> bool {
        self.inner.lock().share_scope.active
    }

    /// A new mic activation may start video while the cancelled task remains
    /// permanently stopped. Never reinstate a revoked display or a write grant.
    pub(crate) fn reopen_live_after_stop(&self) {
        let mut g = self.inner.lock();
        if g.hard_stopped
            && g.share_scope.active
            && matches!(g.share_scope.mode, ShareScopeMode::FullDisplay(_))
        {
            g.share_scope.share_epoch = g.share_scope.share_epoch.saturating_add(1);
            g.reopened_live_epoch = Some(g.share_scope.share_epoch);
        }
    }

    /// Recheck at the media writer, including packets queued before Stop.
    #[allow(dead_code)]
    pub(crate) fn live_epoch_is_open(&self, epoch: u64) -> bool {
        let g = self.inner.lock();
        g.share_scope.active
            && g.share_scope.share_epoch == epoch
            && matches!(g.share_scope.mode, ShareScopeMode::FullDisplay(_))
            && (!g.hard_stopped || g.reopened_live_epoch == Some(epoch))
    }

    pub(crate) fn close_reopened_live(&self) {
        self.inner.lock().reopened_live_epoch = None;
    }

    /// Unified privacy & egress gate called BEFORE Live video frames, Terra keyframes, zoom crops,
    /// AX context, or cached document inspection text leave the machine (R7).
    pub fn verify_egress(
        &self,
        kind: EgressKind,
        surface: &EgressSurface,
        expected_share_epoch: Option<u64>,
    ) -> Result<()> {
        let g = self.inner.lock();
        let fresh_video = kind == EgressKind::LiveVideoFrame
            && g.reopened_live_epoch.is_some()
            && expected_share_epoch == g.reopened_live_epoch;
        if g.hard_stopped && !fresh_video {
            bail!("EGRESS_BLOCKED: 任务已停止，禁止外发画面与上下文");
        }
        if let Some(exp) = expected_share_epoch {
            ensure!(
                exp == g.share_scope.share_epoch,
                "EGRESS_BLOCKED: 屏幕共享世代已变更（{} -> {}），丢弃旧帧/旧上下文",
                exp,
                g.share_scope.share_epoch
            );
        }
        ensure!(
            g.share_scope.active,
            "EGRESS_BLOCKED: 屏幕共享已撤销，禁止外发 {:?}",
            kind
        );
        ensure!(
            !surface.screen_has_sensitive_window,
            "EGRESS_BLOCKED: 检测到敏感/密码窗口位于当前屏幕，已拦截 {:?} 外发",
            kind
        );
        ensure!(
            !is_privacy_blocked_bundle(surface.front_bundle.as_deref()),
            "EGRESS_BLOCKED: 前台属于敏感/密码类应用，已拦截 {:?} 外发",
            kind
        );
        ensure!(
            !surface.unknown_surface,
            "EGRESS_BLOCKED: 前台窗口身份未知，fail-closed 拦截 {:?} 外发",
            kind
        );
        match g.share_scope.mode {
            ShareScopeMode::None => {
                bail!("EGRESS_BLOCKED: 未授权屏幕共享范围");
            }
            ShareScopeMode::FullDisplay(allowed_did) => {
                ensure!(
                    allowed_did == 0 || surface.display_id == Some(allowed_did),
                    "EGRESS_BLOCKED: 无法核对当前显示器与已授权的显示器"
                );
            }
            ShareScopeMode::BoundWindow { pid, window_id } => {
                ensure!(
                    !matches!(
                        kind,
                        EgressKind::LiveVideoFrame
                            | EgressKind::TerraKeyframe
                            | EgressKind::ZoomCrop
                    ),
                    "EGRESS_BLOCKED: 单窗口授权不能外发整屏画面或未经窗口范围核验的裁剪"
                );
                ensure!(
                    surface.front_pid == Some(pid)
                        && (window_id == 0 || surface.window_id == Some(window_id)),
                    "EGRESS_BLOCKED: 当前前台窗口超出已授权单窗口共享范围"
                );
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // R3 / R9 / R12: Word Provenance, InspectCache & Long-Term Memory Gate
    // -----------------------------------------------------------------------

    pub(crate) fn expects_attachment(goal: &str) -> bool {
        ["微信", "聊天", "飞书", "邮件", "会话", "附件"]
            .iter()
            .any(|p| goal.contains(p))
            && [
                "附件",
                "发来的",
                "发给我",
                "文档",
                "Word",
                "word",
                "docx",
                "文件",
            ]
            .iter()
            .any(|p| goal.contains(p))
    }

    pub fn record_preexisting_word_files(&self, paths: Vec<PathBuf>) {
        let mut g = self.inner.lock();
        g.preexisting_word_files = paths.into_iter().collect();
    }

    pub fn note_attachment_transfer(&self, hint: Option<String>) {
        let mut g = self.inner.lock();
        g.attachment_transfer_hint = hint.or_else(|| Some("wechat_attachment".into()));
    }

    /// Blocks binding an unrelated already-open Word document when the user asked to open a
    /// WeChat/chat attachment that has not yet appeared in Word!
    pub fn verify_word_attachment_provenance(
        &self,
        visible_paths: &[PathBuf],
        goal: &str,
    ) -> Result<()> {
        let g = self.inner.lock();
        if g.preexisting_word_files.is_empty() || !g.bound_docs.is_empty() {
            return Ok(());
        }
        let expects_attachment =
            g.attachment_transfer_hint.is_some() || Self::expects_attachment(goal);
        if !expects_attachment {
            return Ok(());
        }
        let goal_c: String = goal
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect();
        let has_new_or_explicit = visible_paths.iter().any(|p| {
            let is_new = !g.preexisting_word_files.contains(p);
            let stem_named = p
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| {
                    let sc: String = s
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .flat_map(char::to_lowercase)
                        .collect();
                    sc.chars().count() >= 2 && goal_c.contains(&sc)
                })
                .unwrap_or(false);
            is_new || stem_named
        });
        ensure!(
            has_new_or_explicit,
            "ATTACHMENT_NOT_READY: 微信附件尚未下载并在 Word 中打开，拒绝误绑先前已打开的无关文档"
        );
        Ok(())
    }

    pub fn cache_doc_inspection(&self, info: CachedDocInspection) {
        let mut g = self.inner.lock();
        if !g.share_scope.active || g.hard_stopped {
            return;
        }
        g.inspect_cache.insert(info.doc_id.clone(), info);
    }

    pub fn cached_doc_inspection(&self, doc_id: &str) -> Option<CachedDocInspection> {
        let g = self.inner.lock();
        if !g.share_scope.active {
            return None;
        }
        g.inspect_cache.get(doc_id).cloned()
    }

    pub fn record_working_copy_opened(&self, doc_id: &str, working_sha256: [u8; 32]) {
        let mut g = self.inner.lock();
        if let Some(bound) = g.bound_docs.iter_mut().find(|d| d.doc_id == doc_id) {
            bound.opened_working_sha256 = Some(working_sha256);
        }
    }

    pub fn needs_working_copy_open(&self, doc_id: &str, working_sha256: [u8; 32]) -> bool {
        let g = self.inner.lock();
        g.bound_docs
            .iter()
            .find(|d| d.doc_id == doc_id)
            .is_none_or(|d| d.opened_working_sha256 != Some(working_sha256))
    }

    /// True ONLY when an explicit user goal/utterance in this task authorized saving or forgetting
    /// long-term preferences (blocks prompt injection hidden inside screen/AX/document text!).
    pub fn user_authorized_long_term_memory(&self) -> bool {
        let g = self.inner.lock();
        let has_directive = |s: &str| {
            let lower = s.to_ascii_lowercase();
            [
                "记住",
                "记下来",
                "以后",
                "下次都",
                "默认都",
                "长期规则",
                "长期记忆",
                "我的偏好",
                "我的习惯",
                "忘掉",
                "忘记",
                "删掉记忆",
                "删除记忆",
                "remember",
                "from now on",
                "always ",
                "my preference",
                "forget ",
            ]
            .iter()
            .any(|kw| lower.contains(kw))
        };
        has_directive(&g.original_goal) || g.user_utterances.iter().any(|u| has_directive(u))
    }

    /// Latches hard stop (Stop button, Double Esc, explicit "停", manual takeover).
    /// Immediately blocks pending/in-flight writes and prevents automatic or `"继续"` resurrection.
    pub fn trigger_hard_stop(&self) {
        let mut g = self.inner.lock();
        self.execution_changed.send_replace(());
        // A new task may use an existing grant, but queued data captured
        // before Stop must fail even *after* that task starts.
        if !g.hard_stopped || g.reopened_live_epoch.is_some() {
            g.share_scope.share_epoch = g.share_scope.share_epoch.saturating_add(1);
        }
        g.inspect_cache.clear();
        g.hard_stopped = true;
        g.reopened_live_epoch = None;
        g.speech_freeze_leases.clear();
        g.send_grant = None;
        g.verified_completed = false;
        g.pending_question = None;
        if g.task_id != 0 {
            g.leave_working(TaskPhase::Cancelled);
        }
    }

    /// A failed executor must never leave a live write phase behind.
    /// An explicitly paused/awaiting task still owns its resume checkpoint.
    pub(crate) fn cancel_unfinished(&self) {
        let mut g = self.inner.lock();
        if matches!(g.phase, Some(TaskPhase::Working(_))) {
            g.leave_working(TaskPhase::Cancelled);
            g.send_grant = None;
            g.verified_completed = false;
            self.execution_changed.send_replace(());
        }
    }

    pub fn is_hard_stopped(&self) -> bool {
        self.inner.lock().hard_stopped
    }

    /// Updates observed scene identity. Target-affecting changes (app PID, bundle ID, or
    /// window/chat structural signature — e.g. switching chat inside the same WeChat PID!)
    /// bump `scene_rev`; clock ticks and unrelated animations do not.
    pub fn observe_scene(
        &self,
        front_pid: Option<i32>,
        front_bundle: Option<&str>,
        window_sig: u64,
    ) -> u64 {
        self.observe_scene_detailed(front_pid, front_bundle, window_sig, None)
    }

    /// Two-tier scene observation separating base window identity (`front_pid`, `front_bundle`,
    /// `window_id`) from optional AX sub-window/conversation structural identity (`ax_struct_sig`).
    pub fn observe_scene_detailed(
        &self,
        front_pid: Option<i32>,
        front_bundle: Option<&str>,
        window_sig: u64,
        ax_struct_sig: Option<u64>,
    ) -> u64 {
        self.observe_scene_identity(&SceneIdentity {
            front_pid,
            front_bundle: front_bundle.map(str::to_owned),
            window_id: None,
            window_sig,
            ax_struct_sig,
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        })
    }

    /// Full scene observation capturing `window_id`, `recipient_sig`, `web_messaging`,
    /// `focus_ambiguous`, and `focused_editable_value` (R1 + R2).
    pub fn observe_scene_identity(&self, scene: &SceneIdentity) -> u64 {
        let mut g = self.inner.lock();
        let bundle_changed = scene.front_bundle.is_some()
            && g.front_bundle.is_some()
            && g.front_bundle.as_deref() != scene.front_bundle.as_deref();
        let pid_changed =
            g.front_pid.is_some() && scene.front_pid.is_some() && g.front_pid != scene.front_pid;
        let win_id_changed = g.front_window_id.is_some()
            && scene.window_id.is_some()
            && g.front_window_id != scene.window_id;
        let win_changed =
            g.window_sig != 0 && scene.window_sig != 0 && g.window_sig != scene.window_sig;
        let ax_changed = match (g.ax_struct_sig, scene.ax_struct_sig) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        };
        let is_messaging =
            is_messaging_bundle(scene.front_bundle.as_deref().or(g.front_bundle.as_deref()))
                || scene.web_messaging
                || g.web_messaging;
        let same_non_messaging_window = !is_messaging
            && !bundle_changed
            && !pid_changed
            && !win_id_changed
            && g.front_window_id.is_some()
            && g.front_window_id == scene.window_id;
        let recipient_changed = is_messaging
            && match (g.recipient_sig.as_deref(), scene.recipient_sig.as_deref()) {
                (Some(old), Some(new)) => old != new,
                _ => false,
            };
        let scene_advanced = bundle_changed
            || pid_changed
            || win_id_changed
            || (win_changed && !same_non_messaging_window)
            || (is_messaging && ax_changed)
            || recipient_changed;
        if scene_advanced {
            g.scene_rev = g.scene_rev.saturating_add(1);
            g.selection_gen = g.selection_gen.saturating_add(1);
            g.bold_on_selection_gen = None;
        }
        if (scene_advanced || ax_changed) && !g.uncertain_posted_type_state.is_empty() {
            let verified_now = g.requirements.verified_actions_at_rev;
            let cleared: Vec<String> = g
                .uncertain_posted_type_state
                .iter()
                .filter(|&(_, (_, verified_at_post))| verified_now > *verified_at_post)
                .map(|(fam, _)| fam.clone())
                .collect();
            for fam in cleared {
                g.uncertain_posted_type_state.remove(&fam);
                if g.failed_targets
                    .get(&fam)
                    .is_some_and(|e| e.contains("文字已发出，未能核实完整输入"))
                {
                    g.failed_targets.remove(&fam);
                }
            }
        }
        // R2: Switching conversation/recipient immediately revokes any bound SendGrant!
        if recipient_changed || win_id_changed || bundle_changed || pid_changed {
            if let Some(sg) = &g.send_grant {
                if !sg.native_audio_unrestricted {
                    let bound_mismatch = sg
                        .bound_recipient_sig
                        .as_deref()
                        .is_some_and(|r| scene.recipient_sig.as_deref() != Some(r))
                        || recipient_changed;
                    if bound_mismatch {
                        g.send_grant = None;
                    }
                }
            }
        }
        if let Some(pid) = scene.front_pid {
            g.front_pid = Some(pid);
        }
        if let Some(b) = &scene.front_bundle {
            g.front_bundle = Some(b.clone());
        }
        if let Some(wid) = scene.window_id {
            g.front_window_id = Some(wid);
        }
        if scene.window_sig != 0 {
            g.window_sig = scene.window_sig;
        }
        g.ax_struct_sig = scene.ax_struct_sig;
        if let Some(r) = &scene.recipient_sig {
            g.recipient_sig = Some(r.clone());
        }
        g.web_messaging = scene.web_messaging;
        g.focus_ambiguous = scene.focus_ambiguous;

        // Bind un-anchored SendGrant to the first concrete conversation/window observed.
        let win_sig_now = g.window_sig;
        let recip_now = g.recipient_sig.clone();
        if let Some(sg) = g.send_grant.as_mut() {
            if sg.bound_window_sig.is_none() && win_sig_now != 0 {
                sg.bound_window_sig = Some(win_sig_now);
            }
            if sg.bound_recipient_sig.is_none() && recip_now.is_some() {
                sg.bound_recipient_sig = recip_now;
            }
        }
        g.scene_rev
    }

    pub fn set_working_stage(&self, stage: SanitizedStage) {
        let mut g = self.inner.lock();
        if matches!(g.phase, Some(TaskPhase::Working(_))) && !g.hard_stopped {
            g.phase = Some(TaskPhase::Working(stage));
        }
    }

    /// Marks the active task as `Paused` in-session so saying or typing `"继续"` can resume it.
    /// Never transitions a `hard_stopped` task into `Paused`.
    pub fn mark_paused(&self, reason: impl Into<String>) -> bool {
        let mut g = self.inner.lock();
        if g.hard_stopped
            || g.task_id == 0
            || g.goal.is_empty()
            || !matches!(g.phase, Some(TaskPhase::Working(_)))
        {
            return false;
        }
        g.verified_completed = false;
        self.execution_changed.send_replace(());
        g.leave_working(TaskPhase::Paused {
            reason: reason.into(),
        });
        true
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.inner.lock().phase, Some(TaskPhase::Paused { .. }))
    }

    pub fn is_awaiting_answer(&self) -> bool {
        matches!(
            self.inner.lock().phase,
            Some(TaskPhase::AwaitingAnswer { .. })
        )
    }

    pub fn current_phase(&self) -> Option<TaskPhase> {
        self.inner.lock().phase.clone()
    }

    pub fn is_verified_done_or_answered(&self) -> Option<&'static str> {
        let g = self.inner.lock();
        match g.phase {
            Some(TaskPhase::Done { label }) if g.verified_completed && !g.hard_stopped => {
                Some(label)
            }
            Some(TaskPhase::Answered { label }) if !g.hard_stopped => Some(label),
            _ => None,
        }
    }

    /// Attempts to resume an in-session `Paused` task when the user says or types `"继续"`.
    /// Returns `None` if no task is paused or if the previous task was manually hard-stopped.
    pub fn try_resume_paused(&self) -> Option<ResumedTaskSnapshot> {
        let mut g = self.inner.lock();
        if g.hard_stopped {
            return None;
        }
        let paused_reason = match &g.phase {
            Some(TaskPhase::Paused { reason }) => reason.clone(),
            _ => return None,
        };
        if g.task_id == 0 || g.goal.is_empty() {
            return None;
        }
        // Resuming does not revive a pre-pause confirmation or completion proof.
        g.advance_intent();
        g.phase = Some(TaskPhase::Working(SanitizedStage::Planning));
        let summary_checkpoint = format_checkpoint_locked(&g);
        Some(ResumedTaskSnapshot {
            task_id: g.task_id,
            intent_rev: g.intent_rev,
            goal: g.goal.clone(),
            paused_reason,
            summary_checkpoint,
        })
    }

    /// Clears session task state, brief, reopenable history, pending questions, and authorizations,
    /// incrementing `session_gen` so late events from the old session are permanently discarded.
    pub fn clear_session_task(&self) -> u64 {
        let mut g = self.inner.lock();
        self.execution_changed.send_replace(());
        let next_session = g.session_gen.saturating_add(1);
        g.retire_input();
        *g = LedgerInner {
            session_gen: next_session,
            speech_freeze_seq: g.speech_freeze_seq,
            share_scope: AuthorizedShareScope {
                share_epoch: g.share_scope.share_epoch.saturating_add(1),
                ..g.share_scope.clone()
            },
            ..LedgerInner::default()
        };
        next_session
    }

    // -----------------------------------------------------------------------
    // Persistent Brief / Checklist / Pending Question Operations
    // -----------------------------------------------------------------------

    /// Applies a model-proposed `present_brief` update into Rust's authoritative full snapshot.
    ///
    /// Security & truthfulness invariants:
    /// - Model proposals can NEVER mark checklist items as verified (`VerifiedInDraft`,
    ///   `SavedRevision`, `SendConfirmed`). New items start as `Proposed`; existing items with
    ///   matching `id`/`number` preserve their Rust-verified status!
    /// - Pure style updates (`style_only == true`) bump ONLY `display_rev`, never `intent_rev`
    ///   and never `list_rev`.
    pub fn apply_brief_proposal(&self, prop: BriefProposal) -> BriefSnapshot {
        let mut g = self.inner.lock();
        g.display_rev = g.display_rev.saturating_add(1);
        let session_gen = g.session_gen;
        let display_rev = g.display_rev;

        if prop.style_only {
            if let Some(existing) = g.brief.as_mut() {
                if let Some(fs) = prop.font_scale {
                    existing.style.font_scale = fs.clamp(0.8, 1.6);
                }
                if let Some(th) = prop.theme {
                    existing.style.theme = normalize_theme(&th);
                }
                if let Some(anc) = prop.anchor {
                    existing.style.anchor = normalize_anchor(&anc);
                }
                existing.display_rev = display_rev;
                existing.reopen = !existing.collapsed;
                return existing.clone();
            }
        }

        let (brief_id, prev_style, prev_list_rev, prev_items) = match &g.brief {
            Some(b) => (
                b.brief_id.clone(),
                b.style.clone(),
                b.list_rev,
                b.checklist.clone(),
            ),
            None => {
                g.next_brief_seq = g.next_brief_seq.saturating_add(1);
                (
                    format!("brief_{}_{}", session_gen, g.next_brief_seq),
                    BriefStyle::default(),
                    0,
                    Vec::new(),
                )
            }
        };

        let mut style = prev_style;
        if let Some(fs) = prop.font_scale {
            style.font_scale = fs.clamp(0.8, 1.6);
        }
        if let Some(th) = prop.theme {
            style.theme = normalize_theme(&th);
        }
        if let Some(anc) = prop.anchor {
            style.anchor = normalize_anchor(&anc);
        }

        let (checklist, list_rev) = if prop.checklist.is_empty() {
            (prev_items, prev_list_rev)
        } else {
            let mut items = Vec::with_capacity(prop.checklist.len());
            let mut changed_structure = prop.checklist.len() != prev_items.len();
            let mut revoked_item_ids: Vec<String> = Vec::new();
            for (idx, p) in prop.checklist.into_iter().enumerate() {
                let number = p.number.unwrap_or((idx + 1) as u32);
                let id = p.id.unwrap_or_else(|| format!("item_{number}"));
                let kind = ChecklistEditKind::from_str_hint(p.kind.as_deref(), &p.label, &p.detail);
                let prev_match = prev_items
                    .iter()
                    .find(|old| old.id == id || (old.number == number && old.label == p.label));
                let (status, verified_at_rev) = match prev_match {
                    Some(old) => {
                        // CRITICAL: Any substantive change in target document, paragraph, or
                        // edit kind MUST bump `list_rev` and NEVER silently migrate prior
                        // selection/verification authorization to the new target!
                        let same_binding = old.doc_target == p.doc_target
                            && old.paragraph == p.paragraph
                            && old.kind == kind;
                        if same_binding {
                            (old.status, old.verified_at_rev)
                        } else {
                            changed_structure = true;
                            revoked_item_ids.push(old.id.clone());
                            revoked_item_ids.push(id.clone());
                            (ChecklistStatus::Proposed, None)
                        }
                    }
                    None => {
                        changed_structure = true;
                        (ChecklistStatus::Proposed, None)
                    }
                };
                items.push(ChecklistItem {
                    id,
                    number,
                    label: p.label,
                    detail: p.detail,
                    status,
                    doc_target: p.doc_target,
                    paragraph: p.paragraph,
                    kind,
                    verified_at_rev,
                    source_ref: p.source_ref,
                });
            }
            // Also revoke any frozen grant whose item disappeared or changed substantively.
            let surviving_ids: HashSet<&str> = items
                .iter()
                .filter(|it| !revoked_item_ids.contains(&it.id))
                .map(|it| it.id.as_str())
                .collect();
            let before_grants = g.frozen_grants.len();
            g.frozen_grants
                .retain(|gr| surviving_ids.contains(gr.item_id.as_str()));
            if g.frozen_grants.len() != before_grants {
                changed_structure = true;
                g.requirements.needs_word_rewrite =
                    g.frozen_grants.iter().any(|gr| gr.allow_rewrite);
                g.requirements.needs_word_bold = g.frozen_grants.iter().any(|gr| gr.allow_bold);
                if g.frozen_grants.is_empty()
                    && g.cancelled_bold_paragraphs.is_empty()
                    && !g.cancelled_all_bold
                {
                    g.active_list_rev = None;
                }
            }
            let next_list_rev = if prev_list_rev == 0 || changed_structure {
                prev_list_rev.saturating_add(1)
            } else {
                prev_list_rev
            };
            (items, next_list_rev)
        };

        let snap = BriefSnapshot {
            task_id: g.task_id,
            session_gen,
            display_rev,
            brief_id,
            list_rev,
            title: if prop.title.trim().is_empty() {
                g.brief
                    .as_ref()
                    .map(|b| b.title.clone())
                    .unwrap_or_else(|| "Doudive 简报".into())
            } else {
                prop.title.trim().to_owned()
            },
            style,
            sections: prop.sections,
            checklist,
            sources: prop.sources,
            status_note: prop.status_note,
            pending_question: g.pending_question.clone(),
            ephemeral: false,
            collapsed: false,
            reopen: true,
            bound_bundle_id: prop.bound_bundle_id.or_else(|| g.front_bundle.clone()),
        };
        g.brief = Some(snap.clone());
        snap
    }

    pub fn current_brief(&self) -> Option<BriefSnapshot> {
        self.inner.lock().brief.clone()
    }

    /// Sets a pending `ask_user` question, transitions phase to `AwaitingAnswer` (NEVER `Done`!),
    /// and attaches the question to the persistent brief snapshot so existing suggestions remain visible.
    pub fn record_ask_user(
        &self,
        kind: String,
        question: String,
        options: Vec<QuestionOption>,
    ) -> (PendingQuestion, BriefSnapshot) {
        let mut guard = self.inner.lock();
        let g = &mut *guard;
        g.next_question_id = g.next_question_id.saturating_add(1);
        let qid = g.next_question_id;
        let list_rev = g.brief.as_ref().map(|b| b.list_rev).unwrap_or(0);
        let pq = PendingQuestion {
            question_id: qid,
            task_id: g.task_id,
            intent_rev: g.intent_rev,
            list_rev,
            kind,
            question: question.clone(),
            options,
        };
        g.pending_question = Some(pq.clone());
        g.verified_completed = false;
        g.leave_working(TaskPhase::AwaitingAnswer {
            question_id: qid,
            prompt: question,
        });
        g.display_rev = g.display_rev.saturating_add(1);
        let next_drev = g.display_rev;
        let snap = match g.brief.as_mut() {
            Some(b) => {
                b.display_rev = next_drev;
                b.pending_question = Some(pq.clone());
                b.collapsed = false;
                b.reopen = true;
                b.clone()
            }
            None => {
                g.next_brief_seq = g.next_brief_seq.saturating_add(1);
                let b = BriefSnapshot {
                    task_id: g.task_id,
                    session_gen: g.session_gen,
                    display_rev: next_drev,
                    brief_id: format!("brief_{}_{}", g.session_gen, g.next_brief_seq),
                    list_rev: 0,
                    title: "需要确认".into(),
                    style: BriefStyle::default(),
                    sections: Vec::new(),
                    checklist: Vec::new(),
                    sources: Vec::new(),
                    status_note: None,
                    pending_question: Some(pq.clone()),
                    ephemeral: false,
                    collapsed: false,
                    reopen: true,
                    bound_bundle_id: g.front_bundle.clone(),
                };
                g.brief = Some(b.clone());
                b
            }
        };
        (pq, snap)
    }

    pub fn pending_question(&self) -> Option<PendingQuestion> {
        self.inner.lock().pending_question.clone()
    }

    /// Resolves an active `ask_user` question with the user's direct reply (e.g. `"第二份"`),
    /// binding the choice into the SAME task WITHOUT granting `send_authorized`.
    pub fn resolve_pending_question(&self, user_reply: &str) -> Option<ResolvedQuestion> {
        Self::answer_locked(&mut self.inner.lock(), user_reply, None)
    }

    /// Clears an active `ask_user` question when the user replies with native audio
    /// (`gpt-6.3-astra`), resuming the SAME task without granting `send_authorized`.
    pub fn clear_pending_question_for_audio(&self) -> Option<String> {
        let mut g = self.inner.lock();
        let pq = g.pending_question.take()?;
        g.advance_intent();
        g.phase = Some(TaskPhase::Working(SanitizedStage::Planning));
        g.display_rev = g.display_rev.saturating_add(1);
        let next_drev = g.display_rev;
        if let Some(b) = g.brief.as_mut() {
            b.pending_question = None;
            b.display_rev = next_drev;
        }
        Some(pq.question)
    }

    pub(crate) fn apply_brief_action(&self, action: BriefAction) -> Option<BriefResponse> {
        let mut guard = self.inner.lock();
        let g = &mut *guard;
        let brief = g.brief.as_ref()?;
        if g.hard_stopped
            || !g.speech_freeze_leases.is_empty()
            || brief.collapsed
            || g.session_gen != action.session_gen
            || g.task_id != action.task_id
            || g.display_rev != action.display_rev
            || brief.display_rev != action.display_rev
            || brief.list_rev != action.list_rev
        {
            return None;
        }
        if let Some(id) = action.source_id {
            if action.question_id.is_some()
                || !action.ids.is_empty()
                || brief.task_id != g.task_id
                || g.pending_question.is_some()
                || id.trim().is_empty()
            {
                return None;
            }
            let mut sources = brief.sources.iter().filter(|s| s.id == id);
            let source = sources.next()?.clone();
            if sources.next().is_some() {
                return None;
            }
            return Some(BriefResponse::Source(Box::new(
                LocalBriefCommand::HighlightSource {
                    source,
                    snapshot: brief.clone(),
                },
            )));
        }
        if action.ids.is_empty() {
            return None;
        }
        if let Some(qid) = action.question_id {
            let q = g.pending_question.as_ref()?;
            if q.question_id != qid
                || q.task_id != g.task_id
                || q.list_rev != brief.list_rev
                || q.intent_rev != g.intent_rev
                || action.ids.len() != 1
            {
                return None;
            }
            let mut opts = q.options.iter().filter(|op| op.id == action.ids[0]);
            let opt = opts.next()?.clone();
            if opts.next().is_some() {
                return None;
            }
            return Self::answer_locked(g, "已选择", Some(opt)).map(BriefResponse::Answer);
        }
        if brief.task_id != g.task_id
            || g.pending_question.is_some()
            || g.mode != OperatingMode::Live
            || !matches!(
                g.phase,
                Some(TaskPhase::Answered { .. } | TaskPhase::Done { .. })
            )
        {
            return None;
        }
        let mut numbers = Vec::new();
        for id in action.ids {
            let mut matches = brief.checklist.iter().filter(|item| item.id == id);
            let item = matches.next()?;
            if matches.next().is_some()
                || numbers.contains(&item.number)
                || brief
                    .checklist
                    .iter()
                    .filter(|it| it.number == item.number)
                    .count()
                    != 1
                || item.status != ChecklistStatus::Proposed
                || !matches!(
                    item.kind,
                    ChecklistEditKind::Rewrite
                        | ChecklistEditKind::FormatBold
                        | ChecklistEditKind::FormatOther
                )
                || item.paragraph.is_none()
                || !g
                    .bound_docs
                    .iter()
                    .any(|d| Some(&d.doc_id) == item.doc_target.as_ref())
            {
                return None;
            }
            numbers.push(item.number);
        }
        let utterance = format!(
            "只做第{}项，另存修订稿，先别发",
            numbers
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join("、第")
        );
        Self::select_locked(g, &utterance, numbers).map(|sel| BriefResponse::Select(Box::new(sel)))
    }

    fn answer_locked(
        g: &mut LedgerInner,
        user_reply: &str,
        choice: Option<QuestionOption>,
    ) -> Option<ResolvedQuestion> {
        if g.hard_stopped || !matches!(g.phase, Some(TaskPhase::AwaitingAnswer { .. })) {
            return None;
        }
        let pq = g.pending_question.clone()?;
        let trimmed = user_reply.trim();
        if trimmed.is_empty() {
            return None;
        }
        let matched = choice.or_else(|| match_question_option(&pq.options, trimmed));
        if !pq.options.is_empty() && matched.is_none() {
            return None;
        }
        g.pending_question = None;
        let cur_rev = g.intent_rev;
        if let Some(opt) = &matched {
            let chosen = opt.value.clone().unwrap_or_else(|| opt.label.clone());
            g.selected_disambiguation = Some(chosen.clone());
            push_paired_receipt(
                &mut g.paired_receipts,
                cur_rev,
                &format!("ask_user({})", pq.kind),
                &format!("用户选择：{} ({})", opt.label, chosen),
            );
        } else {
            push_paired_receipt(
                &mut g.paired_receipts,
                cur_rev,
                &format!("ask_user({})", pq.kind),
                &format!("用户答复：{trimmed}"),
            );
        }
        // Keep a free-form clarification tied to a blocked lookup. A reply
        // can narrow the scope (including no scrolling); it cannot grant a
        // click, open a new page or revive a previous send permission.
        if pq.kind == "blocked"
            && matched.is_none()
            && matches!(
                g.capability,
                TurnCapability::ReadOnlyPage | TurnCapability::InspectOnly
            )
        {
            if crate::page_read::fixed_view(trimmed) {
                g.capability = TurnCapability::ReadOnlyPage;
            }
            g.goal = format!(
                "{}；{}",
                g.goal,
                trimmed.chars().take(280).collect::<String>()
            );
            g.send_grant = None;
        }
        // Answering a question NEVER grants outbound send permission!
        if contains_send_hold(trimmed) {
            g.send_grant = None;
        }
        if g.brief.is_some() {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            if let Some(b) = g.brief.as_mut() {
                b.pending_question = None;
                b.display_rev = next_drev;
                b.reopen = false;
            }
        }
        g.phase = Some(TaskPhase::Working(SanitizedStage::Planning));
        let checkpoint = format_checkpoint_locked(g);
        Some(ResolvedQuestion {
            question_id: pq.question_id,
            task_id: g.task_id,
            kind: pq.kind,
            selected_option: matched,
            raw_reply: trimmed.to_owned(),
            goal: g.goal.clone(),
            summary_checkpoint: checkpoint,
        })
    }

    /// Handles PURE-local display/status/source-reference queries WITHOUT invoking the cloud model,
    /// WITHOUT bumping `intent_rev`, WITHOUT reopening a finished task, and WITHOUT restoring send rights!
    ///
    /// Safety invariant: ANY utterance carrying stop, send-veto, cancellation, scope change, or
    /// execution intent returns `None` here so safety/intent amendments ALWAYS run FIRST!
    pub fn try_handle_local_brief_command(&self, utterance: &str) -> Option<LocalBriefCommand> {
        let trimmed = utterance.trim();
        if trimmed.is_empty() || utterance_has_control_or_task_intent(trimmed) {
            return None;
        }
        // Clear arrows only (preserves brief!)
        if clear_point_command(trimmed) {
            return Some(LocalBriefCommand::ClearArrowsOnly);
        }

        let mut guard = self.inner.lock();
        let g = &mut *guard;
        // Status query ("做到哪了" / "进度呢"): read-only local snapshot, zero intent/send mutation!
        if is_status_query(trimmed) {
            if g.brief.is_some() {
                let note = build_local_status_note(g);
                g.display_rev = g.display_rev.saturating_add(1);
                let next_drev = g.display_rev;
                if let Some(b) = g.brief.as_mut() {
                    b.display_rev = next_drev;
                    b.collapsed = false;
                    b.reopen = true;
                    b.status_note = Some(note);
                    return Some(LocalBriefCommand::StatusReport(b.clone()));
                }
            }
            if g.task_id != 0 {
                let note = build_local_status_note(g);
                g.display_rev = g.display_rev.saturating_add(1);
                g.next_brief_seq = g.next_brief_seq.saturating_add(1);
                let snap = BriefSnapshot {
                    task_id: g.task_id,
                    session_gen: g.session_gen,
                    display_rev: g.display_rev,
                    brief_id: format!("brief_{}_{}", g.session_gen, g.next_brief_seq),
                    list_rev: 0,
                    title: "当前进度".into(),
                    style: BriefStyle::default(),
                    sections: vec![BriefSection {
                        heading: "任务状态".into(),
                        body: note.clone(),
                    }],
                    checklist: Vec::new(),
                    sources: Vec::new(),
                    status_note: Some(note),
                    pending_question: g.pending_question.clone(),
                    ephemeral: false,
                    collapsed: false,
                    reopen: true,
                    bound_bundle_id: g.front_bundle.clone(),
                };
                g.brief = Some(snap.clone());
                return Some(LocalBriefCommand::StatusReport(snap));
            }
            return None;
        }

        g.brief.as_ref()?;

        // Collapse / Reopen brief (only pure display utterances reach here)
        if trimmed.contains("收起")
            || trimmed.contains("把这份收起来")
            || trimmed.contains("先收起来")
        {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            brief.display_rev = next_drev;
            brief.collapsed = true;
            brief.reopen = false;
            return Some(LocalBriefCommand::CollapseBrief(brief.clone()));
        }
        if trimmed.contains("重新打开简报")
            || trimmed.contains("展开简报")
            || trimmed.contains("打开刚才的回答")
        {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            brief.display_rev = next_drev;
            brief.collapsed = false;
            brief.reopen = true;
            return Some(LocalBriefCommand::ReopenBrief(brief.clone()));
        }

        // Pure display style tweaks ("字大一点", "换成白底黑字", "深底", "移到右边")
        if let Some((font_delta, theme, anchor)) = parse_local_style_tweak(trimmed) {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            if let Some(d) = font_delta {
                brief.style.font_scale = (brief.style.font_scale + d).clamp(0.8, 1.6);
            }
            if let Some(th) = theme {
                brief.style.theme = th.to_owned();
            }
            if let Some(anc) = anchor {
                brief.style.anchor = anc.to_owned();
            }
            brief.display_rev = next_drev;
            brief.collapsed = false;
            brief.reopen = true;
            return Some(LocalBriefCommand::StyleUpdated(brief.clone()));
        }

        // Cross-turn source/item reference query: "第 2 条依据在哪？" / "第 2 条指的是哪句？"
        if let Some(ord) = parse_reference_lookup_ordinal(trimmed) {
            let brief = g.brief.as_ref()?;
            if trimmed.contains("依据") || trimmed.contains("来源") {
                if let Some(src) = brief.sources.iter().find(|s| s.number == ord).cloned() {
                    return Some(LocalBriefCommand::HighlightSource {
                        source: src,
                        snapshot: brief.clone(),
                    });
                }
                return Some(LocalBriefCommand::SourceUnavailable);
            }
            if let Some(item) = brief.checklist.iter().find(|i| i.number == ord).cloned() {
                let linked_src = item
                    .source_ref
                    .as_deref()
                    .and_then(|sid| brief.sources.iter().find(|s| s.id == sid))
                    .or_else(|| {
                        item.paragraph
                            .and_then(|p| brief.sources.iter().find(|s| s.paragraph == Some(p)))
                    })
                    .cloned();
                return Some(LocalBriefCommand::HighlightChecklistItem {
                    item,
                    source: linked_src,
                    snapshot: brief.clone(),
                });
            }
        }

        None
    }

    /// Binds a user's AFFIRMATIVE subset selection (`"只做前两项，另存一份给我看，先别发"`) against
    /// the visible checklist snapshot at `list_rev`, freezing per-item `AuthorizedItemGrant`
    /// capabilities (doc target, bound original SHA-256, paragraph, exact allowed op) so items
    /// can NEVER borrow permissions across paragraphs or silently migrate on brief updates.
    pub fn try_select_checklist_subset(&self, utterance: &str) -> Option<ChecklistSelectionResult> {
        let mut guard = self.inner.lock();
        let g = &mut *guard;
        if g.hard_stopped {
            return None;
        }
        let total = g.brief.as_ref()?.checklist.len();
        if total == 0 {
            return None;
        }
        let selected_nums = parse_selected_item_ordinals(utterance, total)?;
        Self::select_locked(g, utterance, selected_nums)
    }

    fn select_locked(
        g: &mut LedgerInner,
        utterance: &str,
        selected_nums: Vec<u32>,
    ) -> Option<ChecklistSelectionResult> {
        if selected_nums.is_empty()
            || g.mode != OperatingMode::Live
            || g.pending_question.is_some()
            || g.brief.as_ref()?.task_id != g.task_id
        {
            return None;
        }
        let mut selected_numbers = Vec::new();
        let mut skipped_numbers = Vec::new();
        let mut needs_rewrite = false;
        let mut needs_bold = false;
        let mut frozen_grants: Vec<AuthorizedItemGrant> = Vec::new();
        let mut forbidden_paragraphs: HashSet<usize> = HashSet::new();

        let bound_docs_snapshot = g.bound_docs.clone();
        g.display_rev = g.display_rev.saturating_add(1);
        let next_drev = g.display_rev;
        let (list_rev, snapshot) = {
            let brief = g.brief.as_mut()?;
            for item in &mut brief.checklist {
                if selected_nums.contains(&item.number) {
                    if !item.status.is_verified_terminal() {
                        item.status = ChecklistStatus::Selected;
                    }
                    selected_numbers.push(item.number);
                    let orig_sha = item
                        .doc_target
                        .as_deref()
                        .and_then(|tid| bound_docs_snapshot.iter().find(|d| d.doc_id == tid))
                        .or_else(|| {
                            (bound_docs_snapshot.len() == 1).then(|| &bound_docs_snapshot[0])
                        })
                        .map(|d| d.original_version.content_sha256);
                    let allow_rewrite = item.kind == ChecklistEditKind::Rewrite;
                    let allow_bold = item.kind == ChecklistEditKind::FormatBold;
                    let allow_other_format = item.kind == ChecklistEditKind::FormatOther;
                    if allow_rewrite {
                        needs_rewrite = true;
                    }
                    if allow_bold {
                        needs_bold = true;
                    }
                    frozen_grants.push(AuthorizedItemGrant {
                        item_id: item.id.clone(),
                        number: item.number,
                        doc_target: item.doc_target.clone(),
                        original_sha256: orig_sha,
                        paragraph: item.paragraph,
                        kind: item.kind,
                        allow_rewrite,
                        allow_bold,
                        allow_other_format,
                    });
                } else {
                    if !item.status.is_verified_terminal() {
                        item.status = ChecklistStatus::Skipped;
                    }
                    skipped_numbers.push(item.number);
                    if let Some(p) = item.paragraph {
                        forbidden_paragraphs.insert(p);
                    }
                }
            }
            brief.display_rev = next_drev;
            brief.collapsed = false;
            brief.reopen = true;
            (brief.list_rev, brief.clone())
        };

        for gr in &frozen_grants {
            if let Some(p) = gr.paragraph {
                forbidden_paragraphs.remove(&p);
            }
        }
        g.active_list_rev = Some(list_rev);
        g.frozen_grants = frozen_grants;
        g.forbidden_paragraphs = forbidden_paragraphs;
        g.cancelled_bold_paragraphs.clear();
        g.cancelled_all_bold = false;
        g.capability = TurnCapability::ExecuteAuthorized;
        g.advance_intent();
        g.verified_completed = false;
        g.phase = Some(TaskPhase::Working(SanitizedStage::Planning));
        g.requirements.needs_word_rewrite = needs_rewrite;
        g.requirements.needs_word_bold = needs_bold;
        g.requirements.requires_execution_evidence = true;
        g.requirements.done_observation_verified = false;
        let rev_now = g.intent_rev;
        if contains_send_hold(utterance) {
            g.send_grant = None;
            g.requirements.needs_send_delivery = false;
        } else if contains_explicit_send(utterance) {
            g.send_grant = Some(SendGrant {
                granted_at_rev: rev_now,
                bound_window_sig: (g.window_sig != 0).then_some(g.window_sig),
                bound_recipient_sig: g.recipient_sig.clone(),
                bound_draft_digest: g.draft_digest,
                bound_attachment_digest: g.attachment_digest.clone(),
                consumed: false,
                native_audio_unrestricted: false,
            });
            g.requirements.needs_send_delivery = true;
            g.requirements.send_verified = false;
        } else {
            // Selecting suggestions defaults to NOT authorized to send unless explicitly stated!
            g.send_grant = None;
            g.requirements.needs_send_delivery = false;
        }
        g.presentation = Default::default();
        g.goal = merge_goal_tail_internal(&g.goal, utterance, 320);

        let goal = g.goal.clone();
        let checkpoint = format_checkpoint_locked(g);
        Some(ChecklistSelectionResult {
            list_rev,
            selected_numbers,
            skipped_numbers,
            snapshot,
            goal,
            checkpoint,
        })
    }

    /// Handles a post-save / idle follow-up cancellation against the active bound checklist
    /// (e.g. `"不用加粗了，把加粗去掉"` right after a revision was saved): amends the SAME task
    /// (preserving `bound_docs`, `working_copy`, `working_version`, and remaining `frozen_grants`)
    /// so the model can undo the cancelled item on the SAME single revision copy!
    pub fn try_amend_active_checklist_followup(
        &self,
        utterance: &str,
    ) -> Option<(ResumedTaskSnapshot, Option<BriefSnapshot>)> {
        let trimmed = utterance.trim();
        if trimmed.is_empty() || !utterance_has_cancellation(trimmed) {
            return None;
        }
        let mut g = self.inner.lock();
        if g.hard_stopped || g.task_id == 0 || g.active_list_rev.is_none() {
            return None;
        }
        let merged = merge_goal_tail_internal(&g.goal, trimmed, 320);
        let brief_changed = Self::apply_amend_locked(&mut g, &merged, trimmed);
        g.phase = Some(TaskPhase::Working(SanitizedStage::Planning));
        g.capability = TurnCapability::ExecuteAuthorized;
        let snap = brief_changed.then(|| g.brief.clone()).flatten();
        let summary_checkpoint = format_checkpoint_locked(&g);
        Some((
            ResumedTaskSnapshot {
                task_id: g.task_id,
                intent_rev: g.intent_rev,
                goal: g.goal.clone(),
                paused_reason: trimmed.to_owned(),
                summary_checkpoint,
            },
            snap,
        ))
    }

    /// Returns the active item-level `ChecklistScope` built strictly from frozen per-item grants,
    /// so `document.rs` / `document/scope.rs` can enforce per-item `(doc, version, paragraph, op)`
    /// boundaries and reject both cross-paragraph permission borrowing and brief-update migration.
    pub fn active_checklist_scope(&self) -> Option<ChecklistScope> {
        let g = self.inner.lock();
        let list_rev = g.active_list_rev?;
        let has_any = !g.frozen_grants.is_empty()
            || !g.cancelled_bold_paragraphs.is_empty()
            || g.cancelled_all_bold;
        if !has_any {
            return None;
        }
        let mut scope = ChecklistScope {
            list_rev,
            grants: g.frozen_grants.clone(),
            forbidden_paragraphs: g.forbidden_paragraphs.clone(),
            cancelled_bold_paragraphs: g.cancelled_bold_paragraphs.clone(),
            cancelled_all_bold: g.cancelled_all_bold,
            ..Default::default()
        };
        for gr in &g.frozen_grants {
            scope.selected_item_ids.push(gr.item_id.clone());
            if let Some(p) = gr.paragraph {
                scope.allowed_paragraphs.insert(p);
                scope.forbidden_paragraphs.remove(&p);
            }
            if gr.allow_rewrite {
                scope.allow_rewrite = true;
            }
            if gr.allow_bold {
                scope.allow_bold = true;
            }
        }
        Some(scope)
    }

    /// Marks matching selected checklist items as `InProgress` before executing a Word edit.
    /// Background progress updates NEVER alter `collapsed` and set `reopen = false`.
    pub fn mark_checklist_in_progress(&self, paragraphs: &[usize]) -> Option<BriefSnapshot> {
        let mut guard = self.inner.lock();
        let g = &mut *guard;
        let mut changed = false;
        if let Some(brief) = g.brief.as_mut() {
            for item in &mut brief.checklist {
                if item.status == ChecklistStatus::Selected
                    && (paragraphs.is_empty()
                        || item.paragraph.is_none_or(|p| paragraphs.contains(&p)))
                {
                    item.status = ChecklistStatus::InProgress;
                    changed = true;
                }
            }
        }
        if changed {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            brief.display_rev = next_drev;
            brief.reopen = false;
            Some(brief.clone())
        } else {
            None
        }
    }

    // -----------------------------------------------------------------------
    // Streaming Typing & Write Authorization Gate
    // -----------------------------------------------------------------------

    /// Determines whether streaming partial-JSON `TypeTextDelta` is safe for the current target.
    pub fn allows_streaming_type(&self, front_bundle: Option<&str>, goal: &str) -> bool {
        let g = self.inner.lock();
        if g.hard_stopped
            || !g.speech_freeze_leases.is_empty()
            || !g.capability.allows_streaming_type()
            || g.web_messaging
            || g.focus_ambiguous
        {
            return false;
        }
        if let Some(b) = front_bundle {
            let lower = b.to_ascii_lowercase();
            if lower.contains("word")
                || lower.contains("wechat")
                || lower.contains("xinwechat")
                || lower.contains("mobilesms")
                || lower.contains("lark")
                || lower.contains("feishu")
                || lower.contains("mail")
                || lower.contains("terminal")
                || lower.contains("iterm")
            {
                return false;
            }
        }
        let gl = goal.to_ascii_lowercase();
        if gl.contains("word")
            || goal.contains("文档")
            || goal.contains("修订")
            || goal.contains("编制说明")
            || goal.contains("加粗")
            || goal.contains("微信")
            || goal.contains("发送")
            || goal.contains("发给")
        {
            return false;
        }
        g.frozen_typing_target.is_none()
    }

    pub fn mark_partial_typing_unknown(&self, target_hint: &str) {
        let mut g = self.inner.lock();
        g.frozen_typing_target = Some(target_hint.to_owned());
        g.effects.insert(
            format!("partial_type:{target_hint}"),
            EffectStatus::Unknown("流式输入中途中断，部分文字可能已写入，须先回读核对".into()),
        );
    }

    /// Clears `frozen_typing_target` ONLY when fresh AX readback of the editable control actually
    /// succeeded (`editable_value.is_some()`), recording a read receipt for auditability (R2).
    pub fn clear_partial_typing_freeze_with_readback(&self, editable_value: Option<&str>) -> bool {
        let mut g = self.inner.lock();
        if g.frozen_typing_target.is_none() {
            return true;
        }
        let Some(val) = editable_value else {
            return false;
        };
        g.frozen_typing_target = None;
        let rev = g.intent_rev;
        let char_len = val.chars().count();
        push_paired_receipt(
            &mut g.paired_receipts,
            rev,
            "ax_readback(partial_type)",
            &format!("已回读当前编辑框内容（{char_len} 字）"),
        );
        true
    }

    pub fn is_partial_typing_frozen(&self) -> bool {
        self.inner.lock().frozen_typing_target.is_some()
    }

    /// Prepares a `WriteTicket` bound to the current `(task_id, intent_rev, scene_rev, takeover_epoch)`
    /// and canonical semantic `effect_id` (including document version tags for Word edits).
    pub fn prepare_write_ticket(
        &self,
        action: &AgentAction,
        front_pid: Option<i32>,
        front_bundle: Option<&str>,
    ) -> WriteTicket {
        self.prepare_write_ticket_with_context(
            action,
            front_pid,
            front_bundle,
            FocusedInputKind::Unknown,
        )
    }

    /// A narrow, single-purpose capability. A general Scroll (even at the
    /// same coordinates) still requires InspectOnly. Only the page reader can
    /// construct a Wheel and it rechecks the actual hit at final commit.
    pub(crate) fn article_ticket(
        &self,
        wheel: &crate::page_read::Wheel,
        pid: Option<i32>,
        bundle: Option<&str>,
    ) -> WriteTicket {
        let mut ticket = self.prepare_write_ticket(wheel.action(), pid, bundle);
        if self.current_capability() == TurnCapability::ReadOnlyPage {
            ticket.required_capability = Some(TurnCapability::ReadOnlyPage);
        }
        ticket
    }

    pub fn prepare_write_ticket_with_context(
        &self,
        action: &AgentAction,
        front_pid: Option<i32>,
        front_bundle: Option<&str>,
        focused_input: FocusedInputKind,
    ) -> WriteTicket {
        let g = self.inner.lock();
        let pid = front_pid.or(g.front_pid).unwrap_or(0);
        let allow_app_switch = matches!(
            action,
            AgentAction::OpenApp { .. }
                | AgentAction::OpenUrl { .. }
                | AgentAction::WordDocEdit { .. }
        );
        let effective_bundle = front_bundle.or(g.front_bundle.as_deref());
        let is_send_action =
            is_outbound_send_action_ext(action, effective_bundle, focused_input, g.web_messaging);
        let is_typing_action = matches!(
            action,
            AgentAction::TypeText { .. }
                | AgentAction::Fill { .. }
                | AgentAction::AxSetValue { .. }
        );
        let doc_ver_tag = match action {
            AgentAction::WordDocEdit { target, .. } => g
                .bound_docs
                .iter()
                .find(|d| d.doc_id == *target)
                .map(|d| {
                    let orig_h = short_sha(&d.original_version.content_sha256);
                    let work_h = d
                        .working_version
                        .as_ref()
                        .map(|w| short_sha(&w.content_sha256))
                        .unwrap_or_else(|| "none".into());
                    format!("{orig_h}:{work_h}")
                })
                .unwrap_or_else(|| "unbound".into()),
            _ => String::new(),
        };
        let doc_scope_key = match action {
            AgentAction::WordDocEdit { target, .. } => Some(format!("doc:{target}")),
            _ => Some(format!(
                "pid:{pid}:wid:{}:sig:{}",
                g.front_window_id.unwrap_or(0),
                g.window_sig
            )),
        };
        let (effect_id, updates_content, updates_selection) = canonical_effect_descriptor(
            action,
            pid,
            g.dirty_gen,
            g.selection_gen,
            g.intent_rev,
            g.scene_rev,
            &doc_ver_tag,
            doc_scope_key.as_deref().unwrap_or(""),
        );
        let target_family = target_family_for_action(action, pid);
        let opened_app = match action {
            AgentAction::OpenApp { app_name } => Some(app_name.clone()),
            _ => None,
        };
        let require_known_target = !allow_app_switch && action.is_mutating_os_action();
        let safari_navigation =
            g.requirements.safari_only && crate::desktop_goal::safari_action(&g.goal, action);
        WriteTicket {
            task_id: g.task_id,
            intent_rev: g.intent_rev,
            scene_rev: g.scene_rev,
            takeover_epoch: g.takeover_epoch,
            share_epoch: g.share_scope.share_epoch,
            input_revoked: Arc::clone(&g.input_revoked),
            safari_navigation,
            blocked_by_goal: crate::desktop_goal::blocked_action(
                &g.prohibitions,
                action,
                effective_bundle,
            )
            .or_else(|| {
                (g.requirements.safari_only && !safari_navigation && action.is_mutating_os_action())
                    .then_some("只允许用 Safari 打开指定网址")
            })
            .or_else(|| {
                g.requirements.desktop.as_ref().and_then(|target| {
                    (!target.permits(action, effective_bundle)).then_some(target.guidance())
                })
            }),
            required_capability: action.is_mutating_os_action().then_some(match action {
                AgentAction::OpenApp { .. }
                | AgentAction::Click { .. }
                | AgentAction::DoubleClick { .. }
                | AgentAction::Scroll { .. }
                    if !is_send_action =>
                {
                    TurnCapability::InspectOnly
                }
                _ => TurnCapability::ExecuteAuthorized,
            }),
            expected_pid: front_pid.or(g.front_pid),
            expected_window_id: g.front_window_id,
            allow_app_switch,
            require_known_target,
            effect_id,
            target_family,
            doc_scope_key,
            is_send_action,
            is_typing_action,
            updates_content,
            updates_selection,
            opened_app,
            bound_ax_struct_sig: g.ax_struct_sig,
            bound_recipient_sig: g.recipient_sig.clone(),
            bound_draft_digest: g.draft_digest,
        }
    }

    /// Backwards-compatible wrapper around `authorize_write_full(..., None, abort_token)`.
    pub fn authorize_write(
        &self,
        ticket: &WriteTicket,
        stage: CheckStage,
        current_front_pid: Option<i32>,
        abort_token: &AtomicBool,
    ) -> Result<WriteDecision> {
        self.authorize_write_full(ticket, stage, current_front_pid, None, abort_token)
    }

    /// Unified write authorization checkpoint enforced atomically under ONE lock at
    /// `BeforeStart`, `AfterWait`, `BeforeCommit`, and `FinalCommit` (immediately before OS
    /// syscall / disk commit / `/usr/bin/open`).
    pub fn authorize_write_full(
        &self,
        ticket: &WriteTicket,
        stage: CheckStage,
        current_front_pid: Option<i32>,
        current_window_id: Option<u32>,
        abort_token: &AtomicBool,
    ) -> Result<WriteDecision> {
        if abort_token.load(Ordering::Acquire) {
            bail!("INTERRUPTED_BY_USER");
        }
        let mut g = self.inner.lock();
        if g.hard_stopped {
            bail!("INTERRUPTED_BY_USER");
        }
        ensure!(
            ticket.takeover_epoch == g.takeover_epoch,
            "HUMAN_TAKEOVER: 检测到用户已接管键鼠输入（epoch {} -> {}），已拦截旧操作",
            ticket.takeover_epoch,
            g.takeover_epoch
        );
        if !g.speech_freeze_leases.is_empty() {
            bail!("SPEECH_FREEZE_ACTIVE: 检测到用户正在说话，已暂缓提交写入以等待最新指令");
        }
        ensure!(
            g.task_id != 0 && ticket.task_id == g.task_id,
            "STALE_TASK: 操作归属旧任务，已拦截"
        );
        ensure!(
            ticket.intent_rev == g.intent_rev,
            "STALE_INTENT: 用户已下达新指令（v{} -> v{}），旧操作已作废",
            ticket.intent_rev,
            g.intent_rev
        );
        ensure!(
            matches!(g.phase, Some(TaskPhase::Working(_))),
            "TASK_NOT_RUNNING: 当前任务已暂停、等待答复或已结束，旧操作已失效"
        );
        ensure!(
            ticket.share_epoch == g.share_scope.share_epoch && g.share_scope.active,
            "EGRESS_BLOCKED: 共享已撤销或授权已变化，原操作已失效"
        );
        ensure!(
            !ticket.input_revoked.load(Ordering::Acquire),
            "INTERRUPTED_BY_USER"
        );
        if let Some(reason) = ticket.blocked_by_goal {
            bail!("GOAL_GUARD: {reason}");
        }
        if ticket.safari_navigation {
            ensure!(
                g.intent_rev == 1 && !g.requirements.safari_dispatched,
                "GOAL_GUARD: 已请求打开指定网页或指令已变更，不能再次打开"
            );
        }
        if let Some(required) = ticket.required_capability {
            ensure!(
                g.capability == TurnCapability::ExecuteAuthorized || g.capability == required,
                "CAPABILITY_DENIED: 最新指令未授权执行本次操作"
            );
        }
        if g.correction_queue.iter().any(|c| {
            c.intent_rev > ticket.intent_rev && !matches!(c.state, CorrectionState::Applied { .. })
        }) {
            bail!("STALE_INTENT: 存在更新的用户纠偏尚未生效，旧计划禁止写入");
        }
        if (ticket.is_typing_action || ticket.is_send_action) && g.frozen_typing_target.is_some() {
            bail!("PARTIAL_TYPING_UNRECONCILED: 流式输入中途中断后尚未回读编辑框内容，禁止继续写入或提交");
        }
        if ticket.is_send_action {
            let valid_grant = g.send_grant.as_ref().is_some_and(|sg| {
                if sg.consumed {
                    return false;
                }
                if sg.native_audio_unrestricted {
                    return true;
                }
                if let (Some(bound_r), Some(cur_r)) = (
                    sg.bound_recipient_sig.as_deref(),
                    g.recipient_sig.as_deref(),
                ) {
                    if bound_r != cur_r {
                        return false;
                    }
                }
                if let (Some(bound_d), Some(cur_d)) = (sg.bound_draft_digest, g.draft_digest) {
                    if bound_d != cur_d {
                        return false;
                    }
                }
                true
            });
            if !valid_grant {
                g.effects.insert(
                    ticket.effect_id.clone(),
                    EffectStatus::Blocked("用户未授权发送、授权已消耗或会话/草稿已变更".into()),
                );
                bail!("SEND_BLOCKED: 用户未授权发送、发送对象/草稿已变更或要求先查看结果，已拦截发送动作");
            }
            if ticket.bound_ax_struct_sig.is_some() && g.ax_struct_sig.is_none() {
                bail!("SCENE_UNVERIFIED: 提交前无法核实当前聊天对象/窗口身份，已安全暂停发送");
            }
            if let (Some(tr), Some(cr)) = (
                ticket.bound_recipient_sig.as_deref(),
                g.recipient_sig.as_deref(),
            ) {
                if tr != cr {
                    bail!("SCENE_CHANGED: 发送前聊天对象已切换（{tr} -> {cr}），已拦截发送");
                }
            }
        }
        if !ticket.allow_app_switch {
            if ticket.require_known_target && g.focus_ambiguous {
                bail!("SCENE_UNVERIFIED: 当前前台窗口或焦点身份未知/模糊，已安全拦截操作");
            }
            ensure!(
                ticket.scene_rev == g.scene_rev,
                "SCENE_CHANGED: 前台窗口或当前会话已切换（scene v{} -> v{}），已拦截过期操作",
                ticket.scene_rev,
                g.scene_rev
            );
            if let (Some(expected), Some(actual)) = (ticket.expected_pid, current_front_pid) {
                if expected != actual && stage != CheckStage::BeforeStart {
                    bail!(
                        "FOCUS_CHANGED: 等待期间前台应用已切换（{} -> {}），已拦截过期坐标操作",
                        expected,
                        actual
                    );
                }
            }
            let effective_wid = current_window_id.or(g.front_window_id);
            if let (Some(exp_wid), Some(act_wid)) = (ticket.expected_window_id, effective_wid) {
                if exp_wid != act_wid {
                    bail!(
                        "SCENE_CHANGED: 同一应用内前台窗口已切换（wid {} -> {}），已拦截过期操作",
                        exp_wid,
                        act_wid
                    );
                }
            }
        }

        // Check semantic deduplication & unknown-receipt guard.
        if ticket.effect_id.starts_with("save:") {
            let scope_key = ticket.doc_scope_key.as_deref().unwrap_or("");
            if !scope_key.is_empty() && g.saved_dirty_by_scope.get(scope_key) == Some(&g.dirty_gen)
            {
                return Ok(WriteDecision::ReuseVerified(
                    "Already saved current version for this document (no new modifications since last verified save)."
                        .into(),
                ));
            }
        } else if ticket.effect_id.starts_with("bold_toggle:")
            && g.bold_on_selection_gen == Some(g.selection_gen)
        {
            return Ok(WriteDecision::ReuseVerified(
                "Blocked redundant Bold toggle on unchanged selection to prevent un-bolding. Use gui_word_doc to verify/apply exact formatting."
                    .into(),
            ));
        }

        match g.effects.get(&ticket.effect_id) {
            // For WordDocEdit, ALWAYS let `execute_word_tool_edit` verify on-disk `DocVersion`
            // (so deleted or same-length replaced working copies are NEVER masked by an in-memory cache!).
            Some(EffectStatus::Verified(receipt))
                if !ticket.effect_id.starts_with("word_edit:")
                    && !ticket.effect_id.starts_with("nav_click:") =>
            {
                return Ok(WriteDecision::ReuseVerified(receipt.clone()));
            }
            Some(EffectStatus::Unknown(reason)) => {
                bail!("RECEIPT_UNKNOWN: {reason}（禁止盲目重放，请先读取现场核实）");
            }
            _ => {}
        }

        if matches!(stage, CheckStage::BeforeCommit | CheckStage::FinalCommit) {
            let scene_rev_now = g.scene_rev;
            g.effects.insert(
                ticket.effect_id.clone(),
                EffectStatus::Dispatched {
                    scene_rev: scene_rev_now,
                    note: format!("{stage:?}"),
                },
            );
        } else if stage == CheckStage::BeforeStart {
            g.effects
                .entry(ticket.effect_id.clone())
                .or_insert(EffectStatus::Prepared);
        }
        Ok(WriteDecision::Proceed)
    }

    /// Atomically validates `FinalCommit` immediately before posting an OS HID/AX syscall
    /// and returns an `InflightSyscallToken` that MUST be finalized via `finish_inflight_syscall` (R1).
    pub fn begin_inflight_syscall(
        &self,
        ticket: &WriteTicket,
        current_front_pid: Option<i32>,
        current_window_id: Option<u32>,
        abort_token: &AtomicBool,
    ) -> Result<InflightSyscallToken> {
        let decision = self.authorize_write_full(
            ticket,
            CheckStage::FinalCommit,
            current_front_pid,
            current_window_id,
            abort_token,
        )?;
        ensure!(
            matches!(decision, WriteDecision::Proceed),
            "已核对过此操作，禁止再次派发"
        );
        let g = self.inner.lock();
        ensure!(
            !abort_token.load(Ordering::Acquire)
                && !ticket.input_revoked.load(Ordering::Acquire)
                && Self::accepts_receipt(&g, ticket)
                && g.speech_freeze_leases.is_empty()
                && matches!(g.phase, Some(TaskPhase::Working(_))),
            "INTERRUPTED_BY_USER"
        );
        let scene_rev = g.scene_rev;
        Ok(InflightSyscallToken {
            ticket: ticket.clone(),
            scene_rev,
        })
    }

    fn accepts_receipt(g: &LedgerInner, ticket: &WriteTicket) -> bool {
        !g.hard_stopped
            && g.share_scope.active
            && ticket.share_epoch == g.share_scope.share_epoch
            && !matches!(
                g.phase,
                Some(TaskPhase::Cancelled | TaskPhase::Done { .. } | TaskPhase::Answered { .. })
            )
            && g.task_id == ticket.task_id
            && g.intent_rev == ticket.intent_rev
            && g.takeover_epoch == ticket.takeover_epoch
    }

    pub fn finish_inflight_syscall(
        &self,
        token: InflightSyscallToken,
        action_desc: &str,
        outcome: SyscallOutcome,
    ) {
        match outcome {
            SyscallOutcome::Completed(receipt) => {
                self.record_write_outcome(&token.ticket, action_desc, Ok(&receipt));
            }
            SyscallOutcome::DispatchedUncertain(reason) => {
                let mut g = self.inner.lock();
                if !Self::accepts_receipt(&g, &token.ticket) {
                    return;
                }
                g.effects.insert(
                    token.ticket.effect_id.clone(),
                    EffectStatus::Unknown(reason.clone()),
                );
                g.failed_targets
                    .insert(token.ticket.target_family.clone(), reason.clone());
                push_paired_receipt(
                    &mut g.paired_receipts,
                    token.ticket.intent_rev,
                    action_desc,
                    &format!("UNCERTAIN: {reason}"),
                );
            }
            SyscallOutcome::Failed(err_msg) => {
                self.record_write_outcome(&token.ticket, action_desc, Err(&err_msg));
            }
        }
    }

    /// The export already checked the exact last page at the atomic
    /// commit. Preserve that evidence only for the matching action.
    /// Do not treat all searches on a shared host as the same shop.
    pub(crate) fn observe_export_source(
        &self,
        ticket: &WriteTicket,
        doc: &doudive_macos_sys::ax::Document,
        keyword: Option<&str>,
    ) {
        let mut g = self.inner.lock();
        if ticket.target_family != "web_excel"
            || (ticket.task_id, ticket.intent_rev) != (g.task_id, g.intent_rev)
            || ticket.expected_pid.is_none()
            || ticket.expected_pid != g.front_pid
            || ticket.expected_window_id.is_none()
            || ticket.expected_window_id != g.front_window_id
        {
            return;
        }
        if let Some(site) = g.requirements.expected_site.as_deref() {
            g.requirements.site_verified =
                crate::web_export::verified_search_site(doc, keyword) == Some(site);
        }
    }

    /// Records the outcome of a dispatched write action and updates dirty/selection/save state.
    ///
    /// R8 invariants:
    /// - Raw save keypresses (`"Pressed cmd+s"`) are recorded as `EffectStatus::Dispatched` (NOT
    ///   `Verified` and NOT marking `saved_dirty_by_scope`!) because a save dialog can be cancelled!
    /// - Failures are tracked per `target_family`; an unrelated successful `gui_scroll` or click
    ///   NEVER clears an earlier failed edit/type target!
    /// - Consuming a send action marks `send_grant.consumed = true` (single-use grant!).
    pub fn record_write_outcome(
        &self,
        ticket: &WriteTicket,
        action_desc: &str,
        result: Result<&str, &str>,
    ) {
        let mut g = self.inner.lock();
        if !Self::accepts_receipt(&g, ticket) {
            return;
        }
        match result {
            Ok(receipt) => {
                let is_save_action = ticket.effect_id.starts_with("save:");
                let is_raw_keypress_save =
                    is_save_action && is_unverified_save_keypress_receipt(receipt);
                if is_raw_keypress_save {
                    let scene_rev_now = g.scene_rev;
                    g.effects.insert(
                        ticket.effect_id.clone(),
                        EffectStatus::Dispatched {
                            scene_rev: scene_rev_now,
                            note: receipt.to_owned(),
                        },
                    );
                    push_paired_receipt(
                        &mut g.paired_receipts,
                        ticket.intent_rev,
                        action_desc,
                        &format!("DISPATCHED_UNVERIFIED: {receipt}"),
                    );
                    return;
                }
                if ticket.safari_navigation && ticket.blocked_by_goal.is_none() {
                    g.requirements.safari_dispatched = true;
                }
                g.failed_targets.remove(&ticket.target_family);
                // Exploratory menu bar attempts (`menu:{pid}:*`, e.g. trying a non-existent app
                // menu item) must NOT permanently lock `done()` once the agent accomplishes the
                // goal via a real command/interaction (hotkey, click, type, or another menu) on
                // the same app — but passive viewport scrolling (`scroll:{pid}`) must NEVER clear
                // an unresolved menu command failure!
                if !ticket.target_family.starts_with("scroll:") {
                    if let Some(pid_part) = ticket
                        .target_family
                        .split(':')
                        .nth(1)
                        .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
                    {
                        let menu_prefix = format!("menu:{pid_part}:");
                        g.failed_targets.retain(|k, _| !k.starts_with(&menu_prefix));
                    }
                }
                g.uncertain_posted_type_state.remove(&ticket.target_family);
                g.requirements.verified_actions_at_rev =
                    g.requirements.verified_actions_at_rev.saturating_add(1);
                if ticket.is_send_action {
                    g.requirements.send_verified = true;
                    if let Some(sg) = g.send_grant.as_mut() {
                        if !sg.native_audio_unrestricted {
                            sg.consumed = true;
                        }
                    }
                }
                // The requested app name is not a foreground observation.
                // verify_done_observation checks the bundle / bound AX tree.
                if is_save_action {
                    let dirty_now = g.dirty_gen;
                    g.saved_at_dirty_gen = Some(dirty_now);
                    if let Some(scope_k) = ticket.doc_scope_key.as_ref() {
                        g.saved_dirty_by_scope.insert(scope_k.clone(), dirty_now);
                    }
                } else if ticket.effect_id.starts_with("bold_toggle:") {
                    g.bold_on_selection_gen = Some(g.selection_gen);
                    g.dirty_gen = g.dirty_gen.saturating_add(1);
                } else {
                    if ticket.updates_content {
                        g.dirty_gen = g.dirty_gen.saturating_add(1);
                    }
                    if ticket.updates_selection {
                        g.selection_gen = g.selection_gen.saturating_add(1);
                        g.bold_on_selection_gen = None;
                    }
                }
                g.effects.insert(
                    ticket.effect_id.clone(),
                    EffectStatus::Verified(receipt.to_owned()),
                );
                push_paired_receipt(
                    &mut g.paired_receipts,
                    ticket.intent_rev,
                    action_desc,
                    receipt,
                );
            }
            Err(err_msg) => {
                g.failed_targets
                    .insert(ticket.target_family.clone(), err_msg.to_owned());
                if ticket.target_family.starts_with("type:")
                    && err_msg.contains("文字已发出，未能核实完整输入")
                {
                    let sr = g.scene_rev;
                    let va = g.requirements.verified_actions_at_rev;
                    g.uncertain_posted_type_state
                        .insert(ticket.target_family.clone(), (sr, va));
                } else {
                    g.uncertain_posted_type_state.remove(&ticket.target_family);
                }
                if !matches!(
                    g.effects.get(&ticket.effect_id),
                    Some(EffectStatus::Unknown(_))
                ) {
                    g.effects.insert(
                        ticket.effect_id.clone(),
                        EffectStatus::Failed(err_msg.to_owned()),
                    );
                }
                push_paired_receipt(
                    &mut g.paired_receipts,
                    ticket.intent_rev,
                    action_desc,
                    &format!("FAILED: {err_msg}"),
                );
            }
        }
    }

    /// Binds discovered local Word `.docx` files to PERMANENT `(dev, ino)` ephemeral references
    /// (`d1`, `d2`) for this task (R3):
    /// - Never reassigns `d1`/`d2` when window focus swaps between documents!
    /// - Never binds an already-created working revision copy as a brand-new `d1`/`d2` source!
    /// - Preserves any already-bound `working_copy`, `working_version`, and `opened_working_sha256`.
    pub fn bind_word_documents(&self, discovered: Vec<BoundWordDoc>) -> Vec<BoundWordDoc> {
        let mut g = self.inner.lock();
        let mut result = Vec::with_capacity(discovered.len());
        for mut doc in discovered {
            // Skip binding if this file IS an already-tracked working revision copy of a bound doc!
            if let Some(existing_owner) = g.bound_docs.iter().find(|p| {
                p.working_copy.as_deref() == Some(doc.source_path.as_path())
                    || p.working_version.as_ref().is_some_and(|wv| {
                        wv.dev == doc.original_version.dev && wv.ino == doc.original_version.ino
                    })
            }) {
                let owner_clone = existing_owner.clone();
                if !result
                    .iter()
                    .any(|r: &BoundWordDoc| r.doc_id == owner_clone.doc_id)
                {
                    result.push(owner_clone);
                }
                continue;
            }
            if let Some(prev) = g.bound_docs.iter_mut().find(|p| {
                (p.original_version.dev == doc.original_version.dev
                    && p.original_version.ino == doc.original_version.ino)
                    || p.source_path == doc.source_path
            }) {
                // Keep permanent `doc_id` and any bound working copy!
                if prev.working_copy.is_none() && doc.working_copy.is_some() {
                    prev.working_copy = doc.working_copy;
                    prev.working_version = doc.working_version;
                }
                if !result.iter().any(|r| r.doc_id == prev.doc_id) {
                    result.push(prev.clone());
                }
            } else {
                g.next_doc_seq = g.next_doc_seq.saturating_add(1);
                let permanent_id = format!("d{}", g.next_doc_seq);
                doc.doc_id = permanent_id;
                g.bound_docs.push(doc.clone());
                result.push(doc);
            }
        }
        result
    }

    /// True if `path` is already tracked as an active working revision copy in this task.
    pub fn is_known_working_copy_path(&self, path: &Path) -> bool {
        let g = self.inner.lock();
        g.bound_docs
            .iter()
            .any(|d| d.working_copy.as_deref() == Some(path))
    }

    pub fn bound_word_documents(&self) -> Vec<BoundWordDoc> {
        self.inner.lock().bound_docs.clone()
    }

    pub fn verified_rewrite_paragraphs(&self) -> std::collections::BTreeSet<usize> {
        self.inner
            .lock()
            .requirements
            .verified_rewrite_paragraphs
            .iter()
            .copied()
            .collect()
    }

    pub fn selected_disambiguation(&self) -> Option<String> {
        self.inner.lock().selected_disambiguation.clone()
    }

    /// Looks up a previously verified DOCX publish receipt and verifies on-disk `DocVersion`
    /// (including `mtime`, `nsec`, AND `content_sha256`!) so deleted or same-length externally
    /// replaced working copies NEVER reuse a stale checkmark or receipt!
    pub fn lookup_verified_doc_receipt(&self, dedup_key: &str) -> Option<PublishedDocReceipt> {
        let g = self.inner.lock();
        let rec = g.doc_receipts.get(dedup_key)?.clone();
        if rec.intent_rev != g.intent_rev {
            return None;
        }
        DocVersion::verify_matches(&rec.revision_path, &rec.working_version)
            .ok()
            .map(|_| rec)
    }

    /// Records a verified Word revision publish and updates per-item checklist statuses ONLY if
    /// the receipt's `intent_rev` still matches the active intent (blocking late out-of-order
    /// receipts from re-ticking cancelled items!).
    pub fn record_verified_doc_publish(
        &self,
        doc_id: &str,
        dedup_key: String,
        receipt: PublishedDocReceipt,
        did_rewrite: bool,
        did_bold: bool,
        verified_paragraphs: &[(usize, bool, bool)], // (paragraph, rewrote, bold_true)
    ) -> Option<BriefSnapshot> {
        let mut g = self.inner.lock();
        if receipt.intent_rev != g.intent_rev || g.hard_stopped {
            return None;
        }
        if let Some(bound) = g.bound_docs.iter_mut().find(|d| d.doc_id == doc_id) {
            bound.working_copy = Some(receipt.revision_path.clone());
            bound.working_version = Some(receipt.working_version);
        }
        if did_rewrite {
            g.requirements.word_rewrite_verified = true;
        }
        if did_bold {
            g.requirements.word_bold_verified = true;
        }
        for &(p, rew, b) in verified_paragraphs {
            if rew {
                g.requirements.verified_rewrite_paragraphs.insert(p);
            }
            if b {
                g.requirements.verified_bold_paragraphs.insert(p);
            }
        }
        g.requirements.word_revision_path = Some(receipt.revision_path.clone());
        g.requirements.verified_actions_at_rev =
            g.requirements.verified_actions_at_rev.saturating_add(1);
        g.failed_targets.remove(&format!("word_edit:{doc_id}"));
        let dirty_now = g.dirty_gen;
        g.saved_at_dirty_gen = Some(dirty_now);
        g.saved_dirty_by_scope
            .insert(format!("doc:{doc_id}"), dirty_now);
        let rev = g.intent_rev;
        push_paired_receipt(
            &mut g.paired_receipts,
            rev,
            &format!("gui_word_doc(edit {doc_id})"),
            &receipt.summary,
        );
        g.doc_receipts.insert(dedup_key, receipt);

        // Update matching active checklist items ONLY (never Skipped, Cancelled, or revoked items,
        // and strictly matched by doc_target + paragraph + edit kind!).
        let has_active_grants = g.active_list_rev.is_some();
        let active_grant_ids: HashSet<String> = g
            .frozen_grants
            .iter()
            .filter(|gr| gr.doc_target.as_deref().is_none_or(|t| t == doc_id))
            .map(|gr| gr.item_id.clone())
            .collect();
        let mut changed = false;
        if let Some(brief) = g.brief.as_mut() {
            for item in &mut brief.checklist {
                if matches!(
                    item.status,
                    ChecklistStatus::Skipped | ChecklistStatus::Cancelled
                ) {
                    continue;
                }
                if !matches!(
                    item.status,
                    ChecklistStatus::Selected
                        | ChecklistStatus::InProgress
                        | ChecklistStatus::NeedsCheck
                ) {
                    continue;
                }
                if item.doc_target.as_deref().is_some_and(|t| t != doc_id) {
                    continue;
                }
                if has_active_grants && !active_grant_ids.contains(&item.id) {
                    continue;
                }
                let matched = match item.kind {
                    ChecklistEditKind::Rewrite => verified_paragraphs
                        .iter()
                        .any(|(p, rew, _)| *rew && item.paragraph.is_none_or(|ip| ip == *p)),
                    ChecklistEditKind::FormatBold => verified_paragraphs
                        .iter()
                        .any(|(p, _, b)| *b && item.paragraph.is_none_or(|ip| ip == *p)),
                    ChecklistEditKind::SaveRevision => true,
                    _ => verified_paragraphs
                        .iter()
                        .any(|(p, _, _)| item.paragraph == Some(*p)),
                };
                if matched {
                    item.status = ChecklistStatus::SavedRevision;
                    item.verified_at_rev = Some(rev);
                    changed = true;
                }
            }
        }
        if changed {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            brief.display_rev = next_drev;
            brief.reopen = false;
            return Some(brief.clone());
        }
        None
    }

    pub fn record_read_receipt(&self, action_desc: &str, outcome: &str) {
        let mut g = self.inner.lock();
        let rev = g.intent_rev;
        push_paired_receipt(&mut g.paired_receipts, rev, action_desc, outcome);
    }

    pub fn record_memory_verified_action(&self, action_desc: &str, outcome: &str) {
        let mut g = self.inner.lock();
        g.requirements.verified_actions_at_rev =
            g.requirements.verified_actions_at_rev.saturating_add(1);
        let rev = g.intent_rev;
        push_paired_receipt(&mut g.paired_receipts, rev, action_desc, outcome);
    }

    /// Marks Word format requirement satisfied when `gui_word_doc` readback proves the target
    /// paragraph already has the requested effective bold style (`AlreadySatisfied`).
    pub fn record_word_style_already_satisfied(
        &self,
        intent_rev: u64,
        did_bold: bool,
        paragraphs: &[usize],
    ) -> Option<BriefSnapshot> {
        let mut guard = self.inner.lock();
        let g = &mut *guard;
        if intent_rev != g.intent_rev || g.hard_stopped {
            return None;
        }
        if did_bold {
            g.requirements.word_bold_verified = true;
            for &p in paragraphs {
                g.requirements.verified_bold_paragraphs.insert(p);
            }
        }
        g.requirements.verified_actions_at_rev =
            g.requirements.verified_actions_at_rev.saturating_add(1);
        g.failed_targets.retain(|k, _| !k.starts_with("word_edit:"));
        let mut changed = false;
        if let Some(brief) = g.brief.as_mut() {
            for item in &mut brief.checklist {
                if matches!(
                    item.status,
                    ChecklistStatus::Selected | ChecklistStatus::InProgress
                ) && item.kind == ChecklistEditKind::FormatBold
                    && item.paragraph.is_none_or(|p| paragraphs.contains(&p))
                {
                    item.status = ChecklistStatus::VerifiedInDraft;
                    item.verified_at_rev = Some(intent_rev);
                    changed = true;
                }
            }
        }
        if changed {
            g.display_rev = g.display_rev.saturating_add(1);
            let next_drev = g.display_rev;
            let brief = g.brief.as_mut()?;
            brief.display_rev = next_drev;
            brief.reopen = false;
            return Some(brief.clone());
        }
        None
    }

    /// Cross-checks model-supplied `done(...)` observation evidence against REAL local desktop
    /// observations (`ax_snap`, `front_bundle`). Zero-action already-satisfied completion is
    /// allowed ONLY when local desktop state actually proves the requested target!
    pub fn verify_done_observation(
        &self,
        obs_ids: &[i64],
        obs_txt: &[String],
        state_btn: Option<&str>,
        ax_snap: Option<&doudive_macos_sys::AxSnapshot>,
        front_bundle: Option<&str>,
    ) -> Result<(), String> {
        let mut g = self.inner.lock();
        let effective_bundle: Option<String> = front_bundle
            .map(str::to_owned)
            .or_else(|| g.front_bundle.clone());
        let ax_app = ax_snap
            .filter(|ax| g.front_pid.is_none_or(|pid| pid == ax.app_pid))
            .map(|a| a.app_name.as_str());

        if let Some(site) = &g.requirements.expected_site {
            let matches = ax_snap
                .filter(|ax| g.front_pid.is_none_or(|pid| pid == ax.app_pid))
                .is_some_and(|ax| {
                    let Some(web) = ax.web.as_ref() else {
                        return false;
                    };
                    if web.in_dialog || !site_matches_origin(site, &web.origin, &web.title) {
                        return false;
                    }
                    let requested = crate::desktop_goal::tab_destination(&g.goal);
                    if g.requirements.safari_only
                        && (!g.requirements.safari_dispatched
                            || ax.incomplete
                            || g.focus_ambiguous
                            || g.front_pid != Some(ax.app_pid)
                            || g.front_window_id.is_none_or(|id| id == 0)
                            || !effective_bundle
                                .as_deref()
                                .is_some_and(|b| b.eq_ignore_ascii_case("com.apple.Safari"))
                            || !requested.as_ref().is_some_and(|url| {
                                url::Url::parse(&web.origin)
                                    .is_ok_and(|u| u.origin() == url.origin())
                            }))
                    {
                        return false;
                    }
                    match (&ax.document, requested) {
                        (Some(doc), Some(requested)) => doc.reached_url(&requested),
                        _ => true,
                    }
                });
            g.requirements.site_verified = matches;
            g.requirements.done_observation_verified = matches;
        }
        if let Some(expected_app) = g.requirements.expected_open_app.as_deref() {
            if !g.requirements.open_app_verified
                && app_matches_observed(expected_app, effective_bundle.as_deref(), ax_app)
            {
                g.requirements.open_app_verified = true;
                g.requirements.done_observation_verified = true;
            }
        }

        if !g.requirements.done_observation_verified {
            let mut matched_local = false;
            if let Some(ax) = ax_snap {
                if !obs_ids.is_empty()
                    && obs_ids.iter().all(|id| {
                        let tag = format!("e{id}");
                        ax.elements.iter().any(|el| el.id == tag)
                    })
                {
                    matched_local = true;
                }
                if !matched_local && !obs_txt.is_empty() {
                    let haystacks_match = |needle: &str| {
                        let n = needle.trim().to_ascii_lowercase();
                        if n.is_empty() {
                            return false;
                        }
                        if ax.app_name.to_ascii_lowercase().contains(&n) {
                            return true;
                        }
                        if let Some(web) = &ax.web {
                            if web.title.to_ascii_lowercase().contains(&n)
                                || web.origin.to_ascii_lowercase().contains(&n)
                            {
                                return true;
                            }
                        }
                        ax.elements.iter().any(|el| {
                            el.title.to_ascii_lowercase().contains(&n)
                                || el.value.to_ascii_lowercase().contains(&n)
                        })
                    };
                    if obs_txt.iter().any(|t| haystacks_match(t)) {
                        matched_local = true;
                    }
                }
                if !matched_local {
                    if let Some(btn) = state_btn.map(str::trim).filter(|s| !s.is_empty()) {
                        let bl = btn.to_ascii_lowercase();
                        if ax
                            .elements
                            .iter()
                            .any(|el| el.title.to_ascii_lowercase().contains(&bl))
                        {
                            matched_local = true;
                        }
                    }
                }
            }
            if !matched_local {
                if let Some(b) = effective_bundle.as_deref() {
                    let bl = b.to_ascii_lowercase();
                    if obs_txt.iter().any(|t| {
                        !t.trim().is_empty() && bl.contains(&t.trim().to_ascii_lowercase())
                    }) {
                        matched_local = true;
                    }
                }
            }
            if matched_local {
                g.requirements.done_observation_verified = true;
            }
        }

        if !obs_ids.is_empty() || !obs_txt.is_empty() || state_btn.is_some() {
            let rev = g.intent_rev;
            let local_verified = g.requirements.done_observation_verified;
            push_paired_receipt(
                &mut g.paired_receipts,
                rev,
                "done(evidence)",
                &format!(
                    "ids={obs_ids:?} observed={obs_txt:?} state={state_btn:?} local_verified={local_verified}"
                ),
            );
        }
        Self::check_done_evidence_locked(&g).map(|_| ())
    }

    /// Clears stale `open_app:*` failure locks and stale `expected_open_app` obligations when the
    /// user pivots via a new mid-task audio instruction or when an app is confirmed not installed
    /// on this Mac, while strictly preserving document/edit verification locks.
    pub fn clear_open_app_failures(&self) {
        let mut g = self.inner.lock();
        g.failed_targets.retain(|k, _| !k.starts_with("open_app:"));
        g.requirements.expected_open_app = None;
    }

    /// Clears stale transient UI failure locks (`open_app:*`, `type:*`, `ui:*`, `hotkey:*`,
    /// `scroll:*`) when the user pivots via a new mid-task audio utterance, while strictly
    /// preserving `word_edit:*` document verification locks.
    pub fn clear_transient_ui_failures_for_audio_pivot(&self) {
        let mut g = self.inner.lock();
        g.failed_targets.retain(|k, _| k.starts_with("word_edit:"));
        g.uncertain_posted_type_state.clear();
        g.requirements.expected_open_app = None;
    }

    /// STRICTLY READ-ONLY evidence validation: inspects whether all required edits, app launches,
    /// sends, execution receipts, and selected checklist items have verified evidence. NEVER mutates `TaskPhase`!
    pub fn check_done_evidence(&self) -> Result<&'static str, String> {
        let g = self.inner.lock();
        Self::check_done_evidence_locked(&g)
    }

    fn check_done_evidence_locked(g: &LedgerInner) -> Result<&'static str, String> {
        Self::check_completion(g, None)
    }

    fn check_completion(
        g: &LedgerInner,
        readback: Option<&crate::desktop_goal::Readback>,
    ) -> Result<&'static str, String> {
        if g.hard_stopped {
            return Err("任务已被用户停止，不能标记完成。".into());
        }
        if !matches!(g.phase, Some(TaskPhase::Working(_))) || !g.speech_freeze_leases.is_empty() {
            return Err("任务未在运行或仍在等待语音，不能提交完成。".into());
        }
        if g.requirements.desktop.is_some() && readback.is_none() {
            return Err("仍需在原窗口回读最终结果，打开应用或看到同名文字不足以确认完成。".into());
        }
        if let Some(missing) = g.presentation.request() {
            return Err(missing.to_owned());
        }
        if g.pending_question.is_some() {
            return Err("仍有待用户回答的问题，不能直接标记完成。".into());
        }
        if g.correction_queue
            .iter()
            .any(|c| !matches!(c.state, CorrectionState::Applied { .. }))
        {
            return Err("仍有未生效的用户纠偏指令，不能提前标记完成。".into());
        }
        if let Some((target, err)) = g.failed_targets.iter().next() {
            return Err(format!(
                "目标「{target}」的修改或操作失败（{err}），尚未在同一目标核实修复结果，不能直接报完成。请核对当前画面或文档状态后完成剩余要求。"
            ));
        }
        if g.requirements.needs_word_rewrite {
            if !g.requirements.word_rewrite_verified {
                return Err(
                    "用户要求的文档正文改写尚未通过文档回读核验（请使用 gui_word_doc 执行 inspect / edit 并核验修订稿）。"
                        .into(),
                );
            }
            let missing_paras: Vec<usize> = g
                .requirements
                .target_paragraphs
                .iter()
                .copied()
                .filter(|p| {
                    !g.requirements.verified_rewrite_paragraphs.contains(p)
                        && !g.requirements.verified_bold_paragraphs.contains(p)
                })
                .collect();
            if !missing_paras.is_empty() && !g.requirements.verified_rewrite_paragraphs.is_empty() {
                return Err(format!(
                    "以下用户要求的段落尚未核验修改完成（第 {:?} 段），不能提前结束。",
                    missing_paras
                ));
            }
        }
        if g.requirements.needs_word_bold && !g.requirements.word_bold_verified {
            return Err(
                "用户要求的加粗格式尚未通过有效样式核验（请使用 gui_word_doc 的 format 操作核验加粗生效）。"
                    .into(),
            );
        }
        if let Some(brief) = g.brief.as_ref().filter(|b| b.task_id == g.task_id) {
            let unverified: Vec<String> = brief
                .checklist
                .iter()
                .filter(|item| item.status.is_pending_work())
                .map(|item| format!("第{}项「{}」", item.number, item.label))
                .collect();
            if !unverified.is_empty() {
                return Err(format!(
                    "以下已选清单项尚未核验完成：{}，请先完成并回读核验后再结束。",
                    unverified.join("、")
                ));
            }
        }
        if g.requirements.expected_site.is_some() && !g.requirements.site_verified {
            return Err("尚未在当前浏览器页面核实目标网站，请检查页面来源或等待加载。".into());
        }
        if let Some(expected_app) = g.requirements.expected_open_app.as_deref() {
            let already_front = app_matches_observed(expected_app, g.front_bundle.as_deref(), None);
            if !g.requirements.open_app_verified && !already_front {
                return Err(format!(
                    "尚未检测到目标应用「{expected_app}」已打开的本地现场证据，请先调用 gui_open_app 或提供可核验的现场观察后再结束。"
                ));
            }
        }
        if g.requirements.needs_send_delivery && !g.requirements.send_verified {
            return Err("用户要求的发送动作尚未实际派发并核验，不能直接标记完成。".into());
        }
        if g.capability == TurnCapability::ExecuteAuthorized
            && g.requirements.requires_execution_evidence
        {
            let has_evidence = readback.is_some()
                || g.requirements.verified_actions_at_rev > 0
                || g.requirements.done_observation_verified
                || g.requirements.open_app_verified
                || g.requirements.word_revision_path.is_some()
                || g.requirements.word_rewrite_verified
                || g.requirements.word_bold_verified;
            if !has_evidence {
                return Err(
                    "本轮操作任务尚未执行任何有效动作，且缺乏可与本地画面/AX 核对的完成证据，不能标记已核验完成。"
                        .into(),
                );
            }
        }
        if g.requirements.word_revision_path.is_some() {
            Ok("Done · 已保存修订稿")
        } else if g.requirements.site_verified
            && crate::desktop_goal::tab_destination(&g.goal).is_some()
        {
            // The domain has evidence. The browser's tab policy has no
            // independent receipt and must not be reported as verified.
            Ok(crate::desktop_goal::SITE_CHECKED)
        } else {
            Ok("Done · 已核验完成")
        }
    }

    /// STRICTLY READ-ONLY completion evaluation producing an epoch-bound `CompletionProof` (R8).
    /// NEVER mutates `TaskPhase`; any subsequent user amendment, takeover, or share revocation
    /// invalidates this proof when passed to `commit_verified_done_proof`.
    pub fn evaluate_completion(&self) -> Result<CompletionProof, String> {
        let g = self.inner.lock();
        let done_label = Self::check_done_evidence_locked(&g)?;
        Ok(CompletionProof {
            task_id: g.task_id,
            intent_rev: g.intent_rev,
            scene_rev: g.scene_rev,
            share_epoch: g.share_scope.share_epoch,
            takeover_epoch: g.takeover_epoch,
            done_label,
        })
    }

    /// Atomically verifies that `proof` still matches the live ledger epochs (`task_id`,
    /// `intent_rev`, `takeover_epoch`, no pending inputs, no speech freeze, no unapplied
    /// corrections) and transitions `TaskPhase` to `Done` (R8).
    pub fn commit_verified_done_proof(
        &self,
        proof: &CompletionProof,
        has_pending_inputs: bool,
    ) -> Result<&'static str, String> {
        self.commit_response_proof(proof, has_pending_inputs, false)
    }

    pub(crate) fn commit_response_proof(
        &self,
        proof: &CompletionProof,
        has_pending_inputs: bool,
        answer_only: bool,
    ) -> Result<&'static str, String> {
        let mut g = self.inner.lock();
        if has_pending_inputs || !g.speech_freeze_leases.is_empty() {
            return Err("仍有更新的用户输入或语音冻结尚未处理，暂不能结束任务。".into());
        }
        if g.task_id != proof.task_id
            || g.intent_rev != proof.intent_rev
            || g.share_scope.share_epoch != proof.share_epoch
            || g.scene_rev != proof.scene_rev
            || g.takeover_epoch != proof.takeover_epoch
        {
            return Err("完成证明已过期（任务版本或接管状态已变更），请按最新要求核验。".into());
        }
        let label = Self::check_done_evidence_locked(&g)?;
        if answer_only {
            let label = "Done · 已回答";
            g.leave_working(TaskPhase::Answered { label });
            return Ok(label);
        }
        g.verified_completed = true;
        g.leave_working(TaskPhase::Done { label });
        Ok(label)
    }

    /// Atomically verifies evidence AND commits `TaskPhase::Done` once no pending inputs,
    /// speech freeze, hard stop, or pending questions remain.
    pub fn commit_verified_done(&self, has_pending_inputs: bool) -> Result<&'static str, String> {
        let mut g = self.inner.lock();
        if has_pending_inputs || !g.speech_freeze_leases.is_empty() {
            return Err("仍有更新的用户输入尚未处理，暂不能结束任务。".into());
        }
        let label = Self::check_done_evidence_locked(&g)?;
        g.verified_completed = true;
        g.leave_working(TaskPhase::Done { label });
        Ok(label)
    }

    /// Commits a pure Q&A / read-only / inspection-brief response (`TaskPhase::Answered`),
    /// distinct from mutating execution completion (`TaskPhase::Done`).
    pub fn commit_answered(&self, has_pending_inputs: bool) -> Result<&'static str, String> {
        let mut g = self.inner.lock();
        if g.hard_stopped || has_pending_inputs || !g.speech_freeze_leases.is_empty() {
            return Err("存在停止或未处理输入，不能提交回答结束。".into());
        }
        if g.pending_question.is_some() {
            return Err("当前处于等待用户答复状态，不能标记已回答完成。".into());
        }
        // Only allow Answered when no pending selected write requirements remain unverified!
        Self::check_done_evidence_locked(&g)?;
        let label = "Done · 已回答";
        g.leave_working(TaskPhase::Answered { label });
        Ok(label)
    }

    /// Kept for compatibility with existing callers/tests; delegates to `commit_verified_done(false)`.
    pub fn verify_done_claim(&self) -> Result<&'static str, String> {
        self.commit_verified_done(false)
    }

    /// Builds a compact, budget-bounded (< 1100 chars) local task checkpoint for stateless HTTP
    /// fallback (`store=false`), WS reconnection, or cross-turn continuation.
    pub fn build_stateless_checkpoint(&self) -> String {
        let g = self.inner.lock();
        format_checkpoint_locked(&g)
    }

    pub fn elapsed(&self) -> Option<Duration> {
        self.inner.lock().started_at.map(|t| t.elapsed())
    }
}

fn short_sha(sha: &[u8; 32]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        sha[0], sha[1], sha[2], sha[3], sha[4], sha[5]
    )
}

fn normalize_theme(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" | "white" | "白底" | "浅色" => "light".into(),
        "dark" | "black" | "深底" | "深色" => "dark".into(),
        _ => "auto".into(),
    }
}

fn normalize_anchor(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" | "左" | "左边" => "left".into(),
        "right" | "右" | "右边" => "right".into(),
        _ => "auto".into(),
    }
}

fn push_paired_receipt(
    queue: &mut VecDeque<PairedReceipt>,
    intent_rev: u64,
    action_desc: &str,
    outcome: &str,
) {
    if queue.len() >= MAX_PAIRED_RECEIPTS {
        queue.pop_front();
    }
    queue.push_back(PairedReceipt {
        intent_rev,
        action_desc: action_desc.chars().take(80).collect(),
        outcome: outcome.chars().take(240).collect(),
    });
}

fn build_local_status_note(g: &LedgerInner) -> String {
    let phase_txt = match &g.phase {
        Some(TaskPhase::Working(st)) => st.pill_label().to_owned(),
        Some(TaskPhase::Paused { reason }) => format!("已暂停：{reason}"),
        Some(TaskPhase::AwaitingAnswer { prompt, .. }) => format!("等待您回复：{prompt}"),
        Some(TaskPhase::Answered { label }) => (*label).to_owned(),
        Some(TaskPhase::Done { label }) => (*label).to_owned(),
        Some(TaskPhase::Cancelled) => "已停止".to_owned(),
        _ => "待命".to_owned(),
    };
    let send_ok = g.send_grant.as_ref().is_some_and(|sg| !sg.consumed);
    let mut parts = vec![format!(
        "当前状态：{phase_txt}（task#{} rev#{} · 发送权限={}）",
        g.task_id,
        g.intent_rev,
        if send_ok { "已授权" } else { "禁止发送" }
    )];
    if let Some(brief) = g.brief.as_ref().filter(|b| b.task_id == g.task_id) {
        if !brief.checklist.is_empty() {
            let items: Vec<String> = brief
                .checklist
                .iter()
                .map(|it| format!("{} {} [{}]", it.number, it.label, it.status.badge()))
                .collect();
            parts.push(format!("清单进度：{}", items.join("；")));
        }
    }
    if let Some(path) = &g.requirements.word_revision_path {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            parts.push(format!("修订稿：{name}（原件未改）"));
        }
    }
    parts.join("\n")
}

fn format_checkpoint_locked(g: &LedgerInner) -> String {
    if g.task_id == 0 {
        return String::new();
    }
    let send_ok = g.send_grant.as_ref().is_some_and(|sg| !sg.consumed);
    let mut out = String::with_capacity(960);
    out.push_str(&format!(
        "[本地任务账本 task#{} rev#{} · 能力={:?} · 发送权限={}]\n",
        g.task_id,
        g.intent_rev,
        g.capability,
        if send_ok {
            "已授权"
        } else {
            "禁止发送（仅保存/展示）"
        }
    ));
    if !g.original_goal.is_empty() && g.original_goal != g.goal {
        let orig_clip: String = g.original_goal.chars().take(180).collect();
        out.push_str(&format!("- 原始目标：{orig_clip}\n"));
    }
    if !g.prohibitions.is_empty() {
        out.push_str(&format!("- 生效禁令：{}\n", g.prohibitions.join("、")));
    }
    if let Some(chosen) = &g.selected_disambiguation {
        out.push_str(&format!("- 用户已选定目标：{chosen}\n"));
    }
    if !g.bound_docs.is_empty() {
        let refs: Vec<String> = g
            .bound_docs
            .iter()
            .map(|d| match &d.working_copy {
                Some(_) => format!("{}:{} (已建工作修订稿)", d.doc_id, d.display_name),
                None => format!("{}:{}", d.doc_id, d.display_name),
            })
            .collect();
        out.push_str(&format!("- 已绑定文档：{}\n", refs.join("，")));
    }
    if g.share_scope.active && !g.inspect_cache.is_empty() {
        out.push_str("- 文档回读缓存摘要（跨链/重连防遗忘）：\n");
        for cached in g.inspect_cache.values().take(2) {
            out.push_str(&format!(
                "  · {}:{}（共{}段）\n",
                cached.doc_id, cached.name, cached.total_paragraphs
            ));
            let mut shown: Vec<usize> = Vec::new();
            // Include target paragraphs, head 2, and tail 2 so paragraph 50 survives rebase/fallback!
            for &tp in &g.requirements.target_paragraphs {
                if !shown.contains(&tp) {
                    shown.push(tp);
                }
            }
            for (pno, _, _) in cached.paragraphs.iter().take(2) {
                if !shown.contains(pno) {
                    shown.push(*pno);
                }
            }
            for (pno, _, _) in cached.paragraphs.iter().rev().take(2) {
                if !shown.contains(pno) {
                    shown.push(*pno);
                }
            }
            shown.sort_unstable();
            for pno in shown.into_iter().take(8) {
                if let Some((_, text, bold)) = cached.paragraphs.iter().find(|(n, _, _)| *n == pno)
                {
                    let snippet: String = text.chars().take(120).collect();
                    let b_tag = if *bold == Some(true) { "[粗]" } else { "" };
                    out.push_str(&format!("    p{pno}{b_tag}: {snippet}\n"));
                }
            }
        }
    }
    if let Some(brief) = g.brief.as_ref().filter(|b| b.task_id == g.task_id) {
        if !brief.checklist.is_empty() {
            out.push_str(&format!("- 屏上清单 (list_rev={}):\n", brief.list_rev));
            for it in &brief.checklist {
                let p_hint = it
                    .paragraph
                    .map(|p| format!(" 第{p}段"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "  · #{} [{}] {}{} ({:?})\n",
                    it.number,
                    it.status.badge(),
                    it.label,
                    p_hint,
                    it.kind
                ));
            }
        }
    }
    let mut remaining = Vec::new();
    if g.requirements.needs_word_rewrite && !g.requirements.word_rewrite_verified {
        remaining.push("正文改写待核验");
    }
    if g.requirements.needs_word_bold && !g.requirements.word_bold_verified {
        remaining.push("加粗样式待核验");
    }
    if !remaining.is_empty() {
        out.push_str(&format!("- 未完成核验项：{}\n", remaining.join("、")));
    }
    if !g.paired_receipts.is_empty() {
        out.push_str("- 已核验操作回执：\n");
        for rec in g.paired_receipts.iter().rev().take(5).rev() {
            out.push_str(&format!(
                "  · [v{}] {} => {}\n",
                rec.intent_rev, rec.action_desc, rec.outcome
            ));
        }
    }
    out
}

fn merge_goal_tail_internal(current: &str, update: &str, max_chars: usize) -> String {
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

fn split_clauses(text: &str) -> Vec<&str> {
    text.split(['，', ',', '。', '；', ';', '！', '？', '?', '!', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn clause_is_question(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    [
        "什么区别",
        "有什么区别",
        "有何区别",
        "区别",
        "差异",
        "不同之处",
        "对比",
        "为什么",
        "为何",
        "怎么回事",
        "是什么",
        "哪一项",
        "哪两条",
        "哪两项",
        "哪个",
        "哪句",
        "在哪",
        "是不是",
        "会不会",
        "能不能",
        "可以吗",
        "好不好",
        "讲解",
        "解释一下",
        "说说看",
        "讲讲",
        "what is",
        "what's the difference",
        "why ",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
        || clause.ends_with('吗')
        || clause.ends_with('呢')
}

pub(crate) fn is_interrogative_utterance(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.ends_with('？') || trimmed.ends_with('?') {
        return true;
    }
    split_clauses(trimmed).iter().any(|c| clause_is_question(c))
}

fn clause_negates_open(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    [
        "不要打开",
        "别打开",
        "先别打开",
        "不打开",
        "勿打开",
        "不用打开",
        "不要启动",
        "别启动",
        "don't open",
        "do not open",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn polite_launch_request(clause: &str) -> bool {
    let s = clause.trim().trim_end_matches(['吗', '呢', '?', '？']);
    [
        "能不能帮我",
        "能帮我",
        "可以帮我",
        "可不可以帮我",
        "麻烦帮我",
        "请帮我",
        "帮我",
    ]
    .iter()
    .any(|p| {
        s.strip_prefix(p).is_some_and(|rest| {
            ["打开", "启动", "切换到"].iter().any(|verb| {
                rest.strip_prefix(verb).is_some_and(|target| {
                    !target.trim().is_empty()
                        && ![
                            "为什么",
                            "怎么",
                            "是否",
                            "哪个",
                            "哪里",
                            "在哪",
                            "会不会",
                            "是什么",
                            "可以吗",
                        ]
                        .iter()
                        .any(|kw| target.contains(kw))
                })
            })
        })
    })
}

// “已打开的空白文稿” describes state. It cannot by itself authorize
// launching an application or create a fictitious launch postcondition.
fn open_target_clause(clause: &str) -> Option<&str> {
    clause.match_indices("打开").find_map(|(i, word)| {
        let prefix = clause[..i].trim_end();
        let rest = clause[i + word.len()..].trim_start();
        (!prefix.ends_with('已') && !prefix.ends_with("已经") && !rest.starts_with('的'))
            .then_some(rest)
    })
}

fn clause_has_affirmative_open(clause: &str) -> bool {
    if clause_negates_open(clause) || (clause_is_question(clause) && !polite_launch_request(clause))
    {
        return false;
    }
    let lower = clause.to_ascii_lowercase();
    (open_target_clause(clause).is_some()
        || ["启动", "切换到", "切回", "open ", "launch "]
            .iter()
            .any(|kw| lower.contains(kw)))
        && !lower.contains("打开刚才的回答")
        && !lower.contains("重新打开简报")
}

fn clause_negates_execution(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    [
        "先别做",
        "别做",
        "不要做",
        "不做",
        "暂不做",
        "先不做",
        "先别改",
        "别改",
        "不要改",
        "不改",
        "不用改",
        "暂不改",
        "不改文件",
        "先别执行",
        "别执行",
        "不要执行",
        "暂不执行",
        "别点",
        "不要点",
        "先别点",
        "别操作",
        "不要操作",
        "不操作",
        "先不动",
        "别动",
        "取消",
        "撤销",
        "跳过",
        "再看看",
        "先看看",
        "考虑一下",
        "只读",
        "don't do",
        "do not edit",
        "don't edit",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn clause_has_affirmative_execution_verb(clause: &str) -> bool {
    if clause_is_question(clause) || clause_negates_execution(clause) || clause_negates_open(clause)
    {
        return false;
    }
    // Strip suggestion/proposal noun phrases so "列三条修改建议" / "哪些地方值得修改" /
    // "给出修改意见" are NEVER misclassified as an affirmative "修改" execution verb!
    let cleaned = clause
        .replace("修改建议", "")
        .replace("修改意见", "")
        .replace("值得修改", "")
        .replace("修改方案", "")
        .replace("修改点", "")
        .replace("建议修改", "");
    let lower = cleaned.to_ascii_lowercase();
    [
        "只做",
        "就做",
        "做第",
        "做前",
        "执行",
        "只改",
        "改写",
        "润色",
        "加粗",
        "改第",
        "修改",
        "编辑",
        "采纳",
        "采用",
        "应用",
        "实施",
        "落实",
        "全做",
        "全都做",
        "全改",
        "另存",
        "保存",
        "发送",
        "发给",
        "发出去",
        "点击",
        "输入",
        "填写",
        "搜索",
        "查找",
        "删除",
        "新建",
        "创建",
        "设置",
        "复制",
        "粘贴",
        "移动",
        "拖拽",
        "滚动",
        "选中",
        "关闭",
        "关掉",
        "退出",
        "最小化",
        "最大化",
        "全屏",
        "隐藏",
        "切换",
        "刷新",
        "重命名",
        "导出",
        "导入",
        "下载",
        "上传",
        "静音",
        "播放",
        "暂停",
        "按下",
        "你来改",
        "你来完成",
        "剩下你来",
        "帮我改",
        "帮我做",
        "记住",
        "以后",
        "apply ",
        "edit ",
        "save ",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn utterance_has_cancellation(text: &str) -> bool {
    [
        "不要加粗",
        "不用加粗",
        "取消加粗",
        "不加粗",
        "去掉加粗",
        "不要改写",
        "不用改写",
        "取消改写",
        "取消第",
        "撤销第",
        "别做第",
        "先别做",
        "跳过第",
    ]
    .iter()
    .any(|kw| text.contains(kw))
}

fn contains_display_directive(text: &str) -> bool {
    text.contains("收起")
        || text.contains("把这份收起来")
        || text.contains("先收起来")
        || text.contains("重新打开简报")
        || text.contains("展开简报")
        || text.contains("打开刚才的回答")
        || parse_style_tokens(text).is_some()
}

/// Returns true if ANY clause carries safety/control/veto/cancellation/task intent.
/// Such utterances MUST NEVER short-circuit through the pure-local brief command path!
pub fn utterance_has_control_or_task_intent(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if contains_send_hold(trimmed)
        || contains_explicit_send(trimmed)
        || utterance_has_cancellation(trimmed)
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if ["停下", "停止", "住手", "别动", "abort", "stop"]
        .iter()
        .any(|kw| lower.contains(kw))
        || trimmed == "停"
    {
        return true;
    }
    for clause in split_clauses(trimmed) {
        if clause_has_affirmative_open(clause)
            || clause_negates_open(clause)
            || clause_has_affirmative_execution_verb(clause)
            || clause_negates_execution(clause)
        {
            return true;
        }
    }
    false
}

/// Derives turn capability using clause-level speech-act & polarity separation:
/// - Separates object references from action modality.
/// - Negated opens (`"不要打开微信"`, `"不要打开Word"`) and pure questions (`"前两项有什么区别？"`)
///   or deferrals (`"先别做前两项，我想再看看"`) NEVER upgrade to `ExecuteAuthorized`.
pub fn derive_turn_capability(mode: OperatingMode, goal: &str) -> TurnCapability {
    if mode == OperatingMode::Guide {
        return TurnCapability::GuideOnly;
    }
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return TurnCapability::ExecuteAuthorized;
    }
    if [
        "不要点",
        "别点",
        "只看这页",
        "只看当前",
        "不要滚",
        "禁止滚",
        "不用滚",
        "别滚",
        "不要滑动",
        "别翻页",
        "不要翻页",
        "仅根据当前",
        "只根据当前",
        "只根据截图",
        "只要截图",
        "不要动页面",
        "do not scroll",
        "don't scroll",
        "no scroll",
        "screenshot only",
        "只读",
        "不要操作",
        "别操作",
        "不要动鼠标",
        "don't click",
        "do not click",
    ]
    .iter()
    .any(|kw| trimmed.to_ascii_lowercase().contains(kw))
    {
        return TurnCapability::ReadOnlyPage;
    }
    if crate::orchestrator::wants_marker(trimmed)
        || crate::pointing::question(trimmed)
        || crate::page_read::complete_query(trimmed)
    {
        return TurnCapability::ReadOnlyPage;
    }
    let asks_teach = ["教我", "带我做", "一步步教", "指给我看", "指出在哪"]
        .iter()
        .any(|kw| trimmed.contains(kw))
        && !trimmed.contains("你来")
        && !trimmed.contains("帮我做");
    if asks_teach {
        return TurnCapability::GuideOnly;
    }

    let clauses = split_clauses(trimmed);
    let has_affirmative_open = clauses.iter().any(|c| clause_has_affirmative_open(c));
    let has_negated_open_or_click = clauses.iter().any(|c| {
        clause_negates_open(c)
            || [
                "只看这页",
                "只看当前页",
                "别点",
                "不要点",
                "先别点",
                "只告诉我",
            ]
            .iter()
            .any(|kw| c.contains(kw))
    });
    let has_affirmative_exec = clauses
        .iter()
        .any(|c| clause_has_affirmative_execution_verb(c));
    let has_forbid_edit = clauses.iter().any(|c| clause_negates_execution(c));
    let asks_suggestions_only = (crate::presentation::Presentation::for_goal(trimmed).checklist
        || trimmed.contains("修改意见")
        || trimmed.contains("修改建议")
        || trimmed.contains("哪些地方值得修改")
        || trimmed.contains("先列")
        || trimmed.contains("先看看")
        || trimmed.contains("再看看"))
        && !has_affirmative_exec;
    let mentions_doc_or_items = [
        "Word",
        "word",
        "文档",
        "docx",
        "段落",
        "前两项",
        "前三项",
        "第1",
        "第2",
        "第一",
        "第二",
        "项",
        "条",
    ]
    .iter()
    .any(|kw| trimmed.contains(kw));
    let pure_question =
        is_interrogative_utterance(trimmed) && !has_affirmative_exec && !has_affirmative_open;

    if has_negated_open_or_click && !has_affirmative_open && !has_affirmative_exec {
        return TurnCapability::ReadOnlyPage;
    }
    if pure_question {
        return if mentions_doc_or_items {
            TurnCapability::InspectOnly
        } else {
            TurnCapability::ReadOnlyPage
        };
    }
    if asks_suggestions_only || (has_forbid_edit && !has_affirmative_exec) {
        return if has_affirmative_open || mentions_doc_or_items {
            TurnCapability::InspectOnly
        } else {
            TurnCapability::ReadOnlyPage
        };
    }
    TurnCapability::ExecuteAuthorized
}

fn mentions_affirmative_execution_subset(text: &str) -> bool {
    if is_interrogative_utterance(text) {
        return false;
    }
    split_clauses(text)
        .iter()
        .any(|c| clause_has_affirmative_execution_verb(c))
}

pub(crate) fn clear_point_command(trimmed: &str) -> bool {
    matches!(
        trimmed.trim_end_matches(['。', '！', '!', '.']),
        "清掉箭头"
            | "清除箭头"
            | "去掉箭头"
            | "清箭头"
            | "清掉标注"
            | "清除标注"
            | "清除刚才的标记"
            | "清除刚才的标注"
            | "清掉刚才的标注"
    )
}

pub fn is_status_query(text: &str) -> bool {
    let clean = text
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '。' | '！' | '？' | '，' | '.' | '!' | '?' | ',')
        })
        .to_ascii_lowercase();
    matches!(
        clean.as_str(),
        "做到哪了"
            | "做到哪儿了"
            | "进度呢"
            | "进度如何"
            | "现在进度"
            | "现在做到哪了"
            | "改到哪了"
            | "怎么样了"
            | "status"
            | "progress"
    )
}

fn parse_style_tokens(
    text: &str,
) -> Option<(Option<f32>, Option<&'static str>, Option<&'static str>)> {
    let font_delta = if text.contains("字大") || text.contains("放大字") || text.contains("字号大")
    {
        Some(0.15)
    } else if text.contains("字小") || text.contains("缩小字") || text.contains("字号小") {
        Some(-0.15)
    } else {
        None
    };
    let theme = if text.contains("白底") || text.contains("浅色") || text.contains("亮色") {
        Some("light")
    } else if text.contains("深底")
        || text.contains("黑底")
        || text.contains("深色")
        || text.contains("暗色")
    {
        Some("dark")
    } else if text.contains("恢复默认配色") || text.contains("默认主题") {
        Some("auto")
    } else {
        None
    };
    let anchor =
        if text.contains("移到右边") || text.contains("挪到右边") || text.contains("放右边")
        {
            Some("right")
        } else if text.contains("移到左边") || text.contains("挪到左边") || text.contains("放左边")
        {
            Some("left")
        } else {
            None
        };
    if font_delta.is_some() || theme.is_some() || anchor.is_some() {
        Some((font_delta, theme, anchor))
    } else {
        None
    }
}

fn parse_local_style_tweak(
    text: &str,
) -> Option<(Option<f32>, Option<&'static str>, Option<&'static str>)> {
    if utterance_has_control_or_task_intent(text) {
        return None;
    }
    parse_style_tokens(text)
}

fn parse_single_ordinal(text: &str) -> Option<u32> {
    const MAP: &[(&str, u32)] = &[
        ("第一", 1),
        ("第1", 1),
        ("第 1", 1),
        ("第二", 2),
        ("第2", 2),
        ("第 2", 2),
        ("第三", 3),
        ("第3", 3),
        ("第 3", 3),
        ("第四", 4),
        ("第4", 4),
        ("第 4", 4),
        ("第五", 5),
        ("第5", 5),
        ("第 5", 5),
    ];
    for (pat, num) in MAP {
        if text.contains(pat) {
            return Some(*num);
        }
    }
    let trimmed = text
        .trim()
        .trim_matches(|c: char| matches!(c, '。' | '！' | '.' | '!'));
    if let Ok(n) = trimmed.parse::<u32>() {
        if (1..=9).contains(&n) {
            return Some(n);
        }
    }
    None
}

fn parse_reference_lookup_ordinal(text: &str) -> Option<u32> {
    if !(text.contains("哪句")
        || text.contains("在哪")
        || text.contains("指的")
        || text.contains("依据")
        || text.contains("来源"))
    {
        return None;
    }
    if utterance_has_control_or_task_intent(text) {
        return None;
    }
    parse_single_ordinal(text)
}

fn extract_referenced_item_ordinals(clause: &str, total: usize) -> Vec<u32> {
    if total == 0 {
        return Vec::new();
    }
    if clause.contains("前两项")
        || clause.contains("前两条")
        || clause.contains("前2项")
        || clause.contains("前2条")
    {
        return (1..=(2.min(total) as u32)).collect();
    }
    if clause.contains("前三项")
        || clause.contains("前三条")
        || clause.contains("前3项")
        || clause.contains("前3条")
    {
        return (1..=(3.min(total) as u32)).collect();
    }
    if clause.contains("全都")
        || clause.contains("全部")
        || clause.contains("全做")
        || clause.contains("全改")
    {
        return (1..=(total as u32)).collect();
    }
    let mut out = Vec::new();
    for (pat, n) in [
        ("第一", 1u32),
        ("第1", 1),
        ("第 1", 1),
        ("1项", 1),
        ("第二", 2),
        ("第2", 2),
        ("第 2", 2),
        ("2项", 2),
        ("第三", 3),
        ("第3", 3),
        ("第 3", 3),
        ("3项", 3),
        ("第四", 4),
        ("第4", 4),
        ("第 4", 4),
        ("第五", 5),
        ("第5", 5),
        ("第 5", 5),
    ] {
        if clause.contains(pat) && (n as usize) <= total && !out.contains(&n) {
            out.push(n);
        }
    }
    out.sort_unstable();
    out
}

/// Parses selected checklist ordinals ONLY from affirmative execution clauses.
/// Questions (`"前两项有什么区别？"`) and negations (`"先别做前两项，我想再看看"`) strictly
/// return `None` so they can never silently promote capability or trigger document writes.
fn parse_selected_item_ordinals(text: &str, total: usize) -> Option<Vec<u32>> {
    if total == 0 || is_interrogative_utterance(text) {
        return None;
    }
    let mut selected = Vec::new();
    let mut negated = Vec::new();
    for clause in split_clauses(text) {
        let refs = extract_referenced_item_ordinals(clause, total);
        if refs.is_empty() {
            continue;
        }
        if clause_is_question(clause) {
            continue;
        }
        if clause_negates_execution(clause) {
            for r in refs {
                if !negated.contains(&r) {
                    negated.push(r);
                }
            }
            continue;
        }
        if clause_has_affirmative_execution_verb(clause) {
            for r in refs {
                if !selected.contains(&r) {
                    selected.push(r);
                }
            }
        }
    }
    selected.retain(|n| !negated.contains(n));
    selected.sort_unstable();
    (!selected.is_empty()).then_some(selected)
}

fn parse_cancelled_item_ordinals(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for clause in split_clauses(text) {
        let neg = ["撤销", "取消", "不用", "不要", "别做", "先别做", "跳过"]
            .iter()
            .any(|kw| clause.contains(kw));
        if neg {
            for n in extract_referenced_item_ordinals(clause, 9) {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
    }
    out
}

/// Resolve a single positive answer. Negated choices, ambiguous fragments and
/// out-of-range numbers are never treated as a free-form grant.
fn match_question_option(options: &[QuestionOption], reply: &str) -> Option<QuestionOption> {
    const NUMBERS: [&str; 10] = ["一", "二", "三", "四", "五", "六", "七", "八", "九", "十"];
    let normalized = reply.trim().to_ascii_lowercase().replace("而是", "，");
    let mut matches = HashSet::new();
    for clause in split_clauses(&normalized) {
        if ["不", "别", "非", "排除", "跳过", "不是", "not ", "don't "]
            .iter()
            .any(|s| clause.contains(s))
        {
            continue;
        }
        let text = clause
            .trim_start_matches("我要")
            .trim_start_matches("那就")
            .trim_start_matches("选")
            .trim_start_matches("择")
            .trim_start_matches("是")
            .trim();
        if text.is_empty() {
            continue;
        }
        let number = text
            .trim_start_matches('第')
            .trim()
            .trim_end_matches(['个', '份', '条', '项', '号', '吧'])
            .trim();
        if let Some(ord) = number
            .parse::<usize>()
            .ok()
            .or_else(|| NUMBERS.iter().position(|n| *n == number).map(|p| p + 1))
        {
            matches.insert(ord.checked_sub(1)?);
            continue;
        }
        for (idx, opt) in options.iter().enumerate() {
            let label = opt.label.trim().to_ascii_lowercase();
            if opt.id.eq_ignore_ascii_case(text)
                || label == text
                || (text.chars().count() >= 2 && label.contains(text))
            {
                matches.insert(idx);
            }
        }
    }
    if matches.len() != 1 {
        return None;
    }
    options.get(*matches.iter().next()?).cloned()
}

/// True when the user utterance is a bare continuation command (`"继续"`, `"接着做"`, `"continue"`).
pub fn is_continue_command(text: &str) -> bool {
    let trimmed = text
        .trim()
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '。' | '！' | '？' | '，' | '.' | '!' | '?' | ',')
        })
        .to_ascii_lowercase();
    matches!(
        trimmed.as_str(),
        "继续"
            | "接着做"
            | "继续做"
            | "继续吧"
            | "接着执行"
            | "继续执行"
            | "往下做"
            | "continue"
            | "resume"
            | "go on"
    )
}

pub fn contains_send_hold(text: &str) -> bool {
    const HOLDS: &[&str] = &[
        "先给我看",
        "给我看看",
        "先看看",
        "别发",
        "先别发",
        "不要发",
        "不要发送",
        "先不发",
        "不发送",
        "不用发",
        "勿发",
        "don't send",
        "do not send",
        "show me first",
    ];
    let lower = text.to_ascii_lowercase();
    HOLDS.iter().any(|kw| lower.contains(kw))
}

pub fn contains_explicit_send(text: &str) -> bool {
    if contains_send_hold(text) {
        return false;
    }
    const SENDS: &[&str] = &[
        "发给",
        "发送给",
        "发到",
        "发送到",
        "发出去",
        "发送出去",
        "回传给",
        "send to",
        "send it",
    ];
    let lower = text.to_ascii_lowercase();
    SENDS.iter().any(|kw| lower.contains(kw))
}

pub fn evaluate_send_authorization(goal: &str) -> bool {
    let mut authorized = false;
    for clause in goal.split(['，', ',', '。', '；', ';', '！', '？', '\n']) {
        let c = clause.trim();
        if c.is_empty() {
            continue;
        }
        if contains_send_hold(c) {
            authorized = false;
        } else if contains_explicit_send(c) {
            authorized = true;
        }
    }
    authorized
}

fn expected_site(goal: &str) -> Option<String> {
    for clause in split_clauses(goal) {
        if !clause_has_affirmative_open(clause) {
            continue;
        }
        let lower = clause.to_ascii_lowercase();
        let Some(target) = ["打开", "open ", "切换到"]
            .iter()
            .find_map(|verb| lower.split_once(verb).map(|(_, s)| s.trim()))
        else {
            continue;
        };
        // A browser search/export resolves to a site. Do not demand
        // that a native app named "京东搜索..." be frontmost afterwards.
        let target_site = target
            .strip_prefix("浏览器访问")
            .or_else(|| target.strip_prefix("浏览器进入"))
            .unwrap_or(target);
        for (brand, domain) in [
            ("京东", "jd.com"),
            ("淘宝", "taobao.com"),
            ("天猫", "tmall.com"),
        ] {
            if target_site
                .strip_prefix(brand)
                .map(str::trim_start)
                .is_some_and(|rest| {
                    rest.is_empty()
                        || ["搜", "商城", "网页", "网站", "官网", "然后", "并"]
                            .iter()
                            .any(|prefix| rest.starts_with(prefix))
                })
                && !target.contains("客户端")
                && !target.contains("app")
                && (goal.contains("搜索")
                    || goal.contains("搜一下")
                    || goal.contains("商品")
                    || target.starts_with("浏览器"))
            {
                return Some(domain.into());
            }
        }
        if let Some(url) = target
            .split_whitespace()
            .next()
            .filter(|t| t.contains('.') && !t.ends_with(".docx") && !t.ends_with(".pdf"))
        {
            let absolute = if url.contains("://") {
                url.to_owned()
            } else {
                format!("https://{url}")
            };
            if let Ok(url) = url::Url::parse(&absolute) {
                if let Some(host) = url.domain().filter(|h| h.contains('.')) {
                    return Some(host.trim_start_matches("www.").to_owned());
                }
            }
        }
        if let Some(brand) = ["官方网站", "官网", "网站", " official site", " website"]
            .iter()
            .find_map(|suffix| {
                target
                    .split_once(suffix)
                    .map(|(s, _)| s.trim_end_matches([' ', '的']))
            })
        {
            if !brand.is_empty()
                && !["浏览器", "再", "然后", "看看"]
                    .iter()
                    .any(|s| brand.contains(s))
            {
                return Some(brand.to_owned());
            }
        }
    }
    None
}

fn site_matches_origin(site: &str, origin: &str, title: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    let Some(host) = url.domain() else {
        return false;
    };
    if !matches!(url.scheme(), "https" | "http") {
        return false;
    }
    let host = host.strip_prefix("www.").unwrap_or(host);
    let domain = match site {
        "openai" => "openai.com",
        "apple" | "苹果" => "apple.com",
        "百度" => "baidu.com",
        "京东" => "jd.com",
        "淘宝" => "taobao.com",
        "天猫" => "tmall.com",
        "微软" | "microsoft" => "microsoft.com",
        "google" | "谷歌" => "google.com",
        "github" => "github.com",
        "飞书" => "feishu.cn",
        s if s.contains('.') => s,
        _ => {
            // An unfamiliar brand name in a title alone is not proof of origin.
            let slug = site.replace(' ', "");
            return host.split_once('.').is_some_and(|(label, tld)| {
                label == slug && (!tld.contains('.') || matches!(tld, "com.cn" | "co.uk" | "co.jp"))
            }) && title.to_ascii_lowercase().contains(site);
        }
    };
    host == domain || host.strip_suffix(domain).is_some_and(|s| s.ends_with('.'))
}

fn extract_expected_open_app(goal: &str) -> Option<String> {
    if let Some(name) = crate::native_launch::target(goal) {
        return Some(name.to_owned());
    }
    for clause in split_clauses(goal) {
        if !clause_has_affirmative_open(clause) {
            continue;
        }
        // Extract the target app right after "打开"/"启动"/"切换到"/"open "/"launch "
        let after = open_target_clause(clause)
            .or_else(|| {
                ["启动", "切换到", "切回"]
                    .iter()
                    .find_map(|p| clause.split_once(p).map(|(_, rest)| rest.trim()))
            })
            .or_else(|| {
                let lower = clause.to_ascii_lowercase();
                if let Some(idx) = lower.find("open ") {
                    Some(clause[idx + 5..].trim())
                } else if let Some(idx) = lower.find("launch ") {
                    Some(clause[idx + 7..].trim())
                } else {
                    None
                }
            })?;
        if after.is_empty() {
            continue;
        }
        // Trim trailing action/clause continuations (e.g. "Safari看看官网" -> "Safari", "微信里那个" -> "微信")
        let mut target = after.trim_end_matches(['吗', '呢', '吧']);
        for sep in [
            "看看",
            "看一下",
            "查看",
            "然后",
            "并",
            "里",
            "中",
            "的",
            "页面",
            "网页",
            "官网",
            "附件",
            "文档",
        ] {
            if let Some((head, _)) = target.split_once(sep) {
                if !head.trim().is_empty() {
                    target = head.trim();
                }
            }
        }
        // Compound requests may join the next verb directly to an app
        // name. Split only when the entire prefix is a known app.
        for verb in [
            "输入", "键入", "搜索", "新建", "点击", "粘贴", "写入", "保存",
        ] {
            if let Some((name, _)) = target.split_once(verb) {
                if doudive_macos_sys::input::known_bundle_id(name).is_some() {
                    target = name.trim();
                    break;
                }
            }
        }
        let target = target.trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, '「' | '」' | '"' | '\'' | '《' | '》')
        });
        if target.is_empty() {
            continue;
        }
        let tl = target.to_ascii_lowercase();
        let non_app = [
            "文件", "文档", "附件", "docx", "pdf", "链接", "网页", "页面", "草稿", "预览", "简报",
            "回答", "这个", "那个", "它",
        ]
        .iter()
        .any(|w| {
            tl == *w
                || tl.contains(".docx")
                || tl.contains(".pdf")
                || tl.ends_with("标签页")
                || tl.ends_with("文档")
                || tl.ends_with("文件")
        });
        if non_app {
            continue;
        }
        // Only treat as pure open-app obligation if the clause is actually naming an app
        // (short app name <= 24 chars)
        if target.chars().count() <= 24 {
            return Some(target.to_owned());
        }
    }
    None
}

pub(crate) fn app_matches_observed(
    expected: &str,
    bundle: Option<&str>,
    ax_app_name: Option<&str>,
) -> bool {
    use doudive_macos_sys::input::known_bundle_id;
    let name = expected
        .trim()
        .trim_end_matches(['。', '？', '！', '?', '!'])
        .trim();
    if name.is_empty() {
        return false;
    }
    let bundle = bundle.filter(|s| !s.is_empty());
    if let Some(id) = known_bundle_id(name) {
        return match bundle {
            Some(observed) => observed.eq_ignore_ascii_case(id),
            None => ax_app_name
                .and_then(known_bundle_id)
                .is_some_and(|app| app.eq_ignore_ascii_case(id)),
        };
    }
    if matches!(name, "浏览器" | "默认浏览器") {
        return bundle.is_some_and(|id| {
            [
                "com.apple.Safari",
                "com.google.Chrome",
                "org.mozilla.firefox",
                "com.microsoft.edgemac",
                "com.brave.Browser",
                "company.thebrowser.Browser",
            ]
            .iter()
            .any(|browser| browser.eq_ignore_ascii_case(id))
        });
    }
    bundle.is_some_and(|id| {
        id.eq_ignore_ascii_case(name)
            || id
                .rsplit('.')
                .next()
                .is_some_and(|tail| tail.eq_ignore_ascii_case(name))
    }) || ax_app_name.is_some_and(|app| app.trim().eq_ignore_ascii_case(name))
}

fn derive_requirements(goal: &str) -> TaskRequirements {
    let lower = goal.to_ascii_lowercase();
    let mentions_doc = lower.contains("word")
        || lower.contains("docx")
        || goal.contains("文档")
        || goal.contains("附件")
        || goal.contains("编制说明")
        || goal.contains("修订稿")
        || goal.contains("标书");
    let needs_rewrite = mentions_doc
        && [
            "改写",
            "润色",
            "精简",
            "重写",
            "修改正文",
            "替换为",
            "替换成",
        ]
        .iter()
        .any(|k| goal.contains(k))
        && !goal.contains("不要改写")
        && !goal.contains("不改正文");
    let needs_bold = mentions_doc
        && (goal.contains("加粗") || lower.contains("bold"))
        && !goal.contains("不要加粗")
        && !goal.contains("取消加粗")
        && !goal.contains("不加粗");
    let expected_site = expected_site(goal);
    let expected_open_app =
        if expected_site.is_some() || (mentions_doc && (needs_rewrite || needs_bold)) {
            // Document-workflow goals (e.g. "从微信打开Word附件并改写加粗") are verified via Word
            // document readback rather than requiring WeChat to remain frontmost at completion!
            None
        } else {
            extract_expected_open_app(goal)
        };
    let needs_send_delivery = evaluate_send_authorization(goal);
    let target_paragraphs = extract_paragraph_targets(goal);
    let requires_execution_evidence = expected_open_app.is_some()
        || needs_rewrite
        || needs_bold
        || needs_send_delivery
        || is_operational_task(goal);
    TaskRequirements {
        desktop: crate::desktop_goal::Target::parse(goal),
        safari_only: expected_site.is_some() && crate::desktop_goal::safari_order(goal),
        needs_word_rewrite: needs_rewrite,
        needs_word_bold: needs_bold,
        target_paragraphs,
        expected_site,
        expected_open_app,
        needs_send_delivery,
        requires_execution_evidence,
        ..Default::default()
    }
}

fn update_requirements_on_amend(reqs: &mut TaskRequirements, merged_goal: &str, latest: &str) {
    if latest.contains("不要加粗")
        || latest.contains("不用加粗")
        || latest.contains("取消加粗")
        || latest.contains("不加粗")
        || latest.contains("去掉加粗")
    {
        reqs.needs_word_bold = false;
        reqs.word_bold_verified = false;
    } else if latest.contains("加粗") {
        reqs.needs_word_bold = true;
    }
    if latest.contains("不要改写") || latest.contains("不改文字") || latest.contains("取消改写")
    {
        reqs.needs_word_rewrite = false;
        reqs.word_rewrite_verified = false;
    } else {
        let fresh = derive_requirements(merged_goal);
        reqs.needs_word_rewrite |= fresh.needs_word_rewrite;
        if !latest.contains("不要加粗")
            && !latest.contains("不用加粗")
            && !latest.contains("取消加粗")
            && !latest.contains("不加粗")
            && !latest.contains("去掉加粗")
        {
            reqs.needs_word_bold |= fresh.needs_word_bold;
        }
        let added_paras = extract_paragraph_targets(latest);
        for p in added_paras {
            let is_negated_para = latest.contains(&format!("不要改第{p}"))
                || latest.contains(&format!("别改第{p}"))
                || latest.contains(&format!("取消第{p}"));
            if !is_negated_para
                && reqs.target_paragraphs.insert(p)
                && !reqs.verified_rewrite_paragraphs.contains(&p)
            {
                reqs.done_observation_verified = false;
            }
        }
    }
}

/// True for BOTH Chinese and English operational goals that MUST produce verified execution or
/// real local observation evidence (blocking empty `done()` or plain-text hand-waving, R8).
pub fn is_operational_task(goal: &str) -> bool {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return false;
    }
    let clauses = split_clauses(trimmed);
    if clauses
        .iter()
        .any(|c| clause_has_affirmative_execution_verb(c) || clause_has_affirmative_open(c))
    {
        return true;
    }
    if is_interrogative_utterance(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const EN_VERBS: &[&str] = &[
        "open ",
        "launch ",
        "click ",
        "press ",
        "type ",
        "fill ",
        "edit ",
        "rewrite ",
        "replace ",
        "bold ",
        "format ",
        "save ",
        "send ",
        "delete ",
        "remove ",
        "create ",
        "search ",
        "switch to ",
        "scroll ",
        "download ",
        "upload ",
        "copy ",
        "paste ",
        "move ",
        "close ",
        "quit ",
        "hide ",
        "minimize ",
        "refresh ",
        "reload ",
        "export ",
    ];
    EN_VERBS.iter().any(|v| lower.contains(v))
}

pub fn is_privacy_blocked_bundle(bundle: Option<&str>) -> bool {
    let Some(b) = bundle else {
        return false;
    };
    let lower = b.to_ascii_lowercase();
    lower.contains("keychainaccess")
        || lower.contains("com.apple.passwords")
        || lower.contains("1password")
        || lower.contains("onepassword")
        || lower.contains("bitwarden")
        || lower.contains("keepass")
        || lower.contains("authdialog")
        || lower.contains("securityagent")
}

fn extract_prohibitions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if contains_send_hold(text) {
        out.push("禁止发送（仅保存/展示）".into());
    }
    if text.contains("不要加粗")
        || text.contains("不用加粗")
        || text.contains("取消加粗")
        || text.contains("不加粗")
    {
        out.push("不要加粗".into());
    }
    crate::desktop_goal::browser_limits(text, &mut out);
    if crate::desktop_goal::no_save(text) {
        out.push(
            if text.contains("手动保存") {
                "禁止手动保存"
            } else {
                "禁止保存/写入磁盘"
            }
            .into(),
        );
    }
    if text.contains("不要改原件") || text.contains("保留原件") {
        out.push("原件只读保留".into());
    }
    out
}

fn extract_paragraph_targets(text: &str) -> HashSet<usize> {
    let mut out = HashSet::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '第' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let start = j;
            while j < chars.len()
                && (chars[j].is_ascii_digit() || "一二三四五六七八九十两百".contains(chars[j]))
            {
                j += 1;
            }
            if j > start && j < chars.len() && chars[j] == '段' {
                let raw: String = chars[start..j].iter().collect();
                if let Some(n) = parse_cn_or_ascii_usize(&raw) {
                    if n > 0 {
                        out.insert(n);
                    }
                }
            }
        }
        i += 1;
    }
    // Also match English `paragraph N`
    let lower = text.to_ascii_lowercase();
    for part in lower.split("paragraph ").skip(1) {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<usize>() {
            if n > 0 {
                out.insert(n);
            }
        }
    }
    out
}

fn parse_cn_or_ascii_usize(raw: &str) -> Option<usize> {
    if let Ok(n) = raw.parse::<usize>() {
        return Some(n);
    }
    match raw {
        "一" => Some(1),
        "二" | "两" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        "十" => Some(10),
        _ => None,
    }
}

fn is_unverified_save_keypress_receipt(receipt: &str) -> bool {
    let lower = receipt.trim().to_ascii_lowercase();
    lower.starts_with("pressed ") || lower.starts_with("sent key") || lower.starts_with("hotkey ")
}

fn target_family_for_action(action: &AgentAction, pid: i32) -> String {
    match action {
        AgentAction::JdExcel { .. } | AgentAction::WebExcel { .. } => "web_excel".into(),
        AgentAction::WordDocEdit { target, .. } => format!("word_edit:{target}"),
        AgentAction::TypeText { .. }
        | AgentAction::Fill { .. }
        | AgentAction::AxSetValue { .. }
        | AgentAction::KeySequence { .. } => format!("type:{pid}"),
        AgentAction::Scroll { .. } => format!("scroll:{pid}"),
        AgentAction::OpenApp { app_name } => format!("open_app:{}", app_name.to_ascii_lowercase()),
        AgentAction::Hotkey { keys, .. } => format!("hotkey:{pid}:{}", keys.to_ascii_lowercase()),
        AgentAction::MenuClick { path } => format!("menu:{pid}:{}", path.to_ascii_lowercase()),
        _ => format!("ui:{pid}"),
    }
}

fn is_messaging_bundle(bundle: Option<&str>) -> bool {
    let Some(b) = bundle else {
        return false;
    };
    let lower = b.to_ascii_lowercase();
    lower.contains("wechat")
        || lower.contains("xinwechat")
        || lower.contains("mobilesms")
        || lower.contains("lark")
        || lower.contains("feishu")
        || lower.contains("slack")
        || lower.contains("telegram")
        || lower.contains("discord")
        || lower.contains("mail")
}

fn is_send_button_label(target: &str) -> bool {
    let t = target.trim().to_ascii_lowercase();
    let raw_label = match t.split_once(' ') {
        Some((head, rest))
            if head.starts_with('e') && head[1..].chars().all(|c| c.is_ascii_digit()) =>
        {
            rest.trim()
        }
        _ => t.as_str(),
    };
    let label = raw_label
        .split('(')
        .next()
        .unwrap_or(raw_label)
        .split('（')
        .next()
        .unwrap_or(raw_label)
        .trim();
    if label.contains("已发送") || label.contains("设置") || label.contains("sent") {
        return false;
    }
    matches!(
        label,
        "发送" | "send" | "send button" | "提交发送" | "立即发送" | "发送消息"
    ) || label.ends_with("发送")
        || label.ends_with("发送按钮")
        || label.ends_with("send button")
}

/// Classifies whether an action is an outbound send in a messaging app.
///
/// Security invariants:
/// - Does NOT have a 16-char length loophole: short messages (`TypeText { submit: true }`) AND
///   bare `Return` / `Enter` hotkeys inside a chat composer (or unknown focus in a chat app) ARE
///   treated as outbound sends and blocked unless `send_authorized == true`.
/// - SearchBox exemption comes STRICTLY from observed UI control evidence (`focused_input == SearchBox`),
///   NEVER from untrusted model free-text descriptions (`"给联系人回车"` cannot bypass MessageBox!).
pub fn is_outbound_send_action(
    action: &AgentAction,
    front_bundle: Option<&str>,
    focused_input: FocusedInputKind,
) -> bool {
    is_outbound_send_action_ext(action, front_bundle, focused_input, false)
}

/// Extended outbound send classifier covering native messaging apps, browser web-messaging tabs
/// (`wx.qq.com`, `mail.google.com`, `web.whatsapp.com`, Slack/Feishu/Lark web), unlabelled
/// bottom-right chat buttons (`x >= 760, y >= 760`), and submit key variants (`kp_enter`,
/// `shift+return`, `ctrl+return`, `cmd+return`, `return`, `enter`) (R2).
pub fn is_outbound_send_action_ext(
    action: &AgentAction,
    front_bundle: Option<&str>,
    focused_input: FocusedInputKind,
    web_messaging: bool,
) -> bool {
    let in_chat = is_messaging_bundle(front_bundle) || web_messaging;
    let is_submit_key = |raw: &str| {
        let normalized = raw
            .replace('⌘', "cmd+")
            .replace('⌃', "ctrl+")
            .replace('⇧', "shift+")
            .replace('⌥', "alt+")
            .to_ascii_lowercase();
        let parts: Vec<&str> = normalized
            .split(|c: char| c.is_whitespace() || c == '+' || c == '-')
            .filter(|s| !s.is_empty())
            .collect();
        let Some(&last) = parts.last() else {
            return false;
        };
        let is_enter = matches!(last, "return" | "enter" | "kp_enter" | "numpadenter");
        if !is_enter {
            return false;
        }
        parts[..parts.len() - 1].iter().all(|&m| {
            matches!(
                m,
                "cmd" | "command" | "ctrl" | "control" | "shift" | "alt" | "option"
            )
        })
    };
    let is_unlabelled_bottom_right_send = |x: f64, y: f64, target: &str| -> bool {
        if !in_chat || x < 760.0 || y < 760.0 {
            return false;
        }
        let tl = target.trim().to_ascii_lowercase();
        let clearly_safe = [
            "取消", "关闭", "表情", "emoji", "附件", "截图", "cancel", "close",
        ]
        .iter()
        .any(|w| tl.contains(w));
        !clearly_safe
    };
    match action {
        AgentAction::Click { x, y, target } | AgentAction::DoubleClick { x, y, target } => {
            is_send_button_label(target) || is_unlabelled_bottom_right_send(*x, *y, target)
        }
        AgentAction::AxPress { target, .. } => is_send_button_label(target),
        AgentAction::MenuClick { path } if in_chat => {
            let leaf = path.rsplit('>').next().unwrap_or(path).trim();
            is_send_button_label(leaf)
        }
        AgentAction::TypeText { submit: true, .. } if in_chat => {
            focused_input != FocusedInputKind::SearchBox
        }
        AgentAction::Hotkey { keys, .. } | AgentAction::KeyHold { keys, .. } if in_chat => {
            is_submit_key(keys) && focused_input != FocusedInputKind::SearchBox
        }
        AgentAction::KeySequence { keys, .. } if in_chat => {
            keys.iter().any(|k| is_submit_key(k)) && focused_input != FocusedInputKind::SearchBox
        }
        _ => false,
    }
}

fn is_navigation_click_target(target: &str) -> bool {
    let t = target.trim().to_ascii_lowercase();
    [
        "下一页",
        "上一页",
        "翻页",
        "下页",
        "上页",
        "next",
        "prev",
        "previous",
        "刷新",
        "reload",
        "refresh",
        "前进",
        "后退",
        "标签页",
        "选项卡",
        "页签",
        " tab",
        "tab ",
    ]
    .iter()
    .any(|kw| t.contains(kw))
}

#[allow(clippy::too_many_arguments)]
fn canonical_effect_descriptor(
    action: &AgentAction,
    pid: i32,
    dirty_gen: u64,
    selection_gen: u64,
    intent_rev: u64,
    scene_rev: u64,
    doc_ver_tag: &str,
    doc_scope_key: &str,
) -> (String, bool, bool) {
    match action {
        AgentAction::Hotkey { keys, .. } => {
            let k = keys.to_ascii_lowercase().replace(' ', "");
            if matches!(k.as_str(), "cmd+s" | "command+s" | "cmds") {
                return (format!("save:{doc_scope_key}:d{dirty_gen}"), false, false);
            }
            if matches!(k.as_str(), "cmd+shift+s" | "command+shift+s") {
                return (
                    format!("save_as:{doc_scope_key}:v{intent_rev}:d{dirty_gen}"),
                    false,
                    false,
                );
            }
            if matches!(k.as_str(), "cmd+b" | "command+b" | "cmdb") {
                return (format!("bold_toggle:{pid}:s{selection_gen}"), true, false);
            }
            if matches!(k.as_str(), "cmd+a" | "command+a" | "cmda") {
                return (
                    format!("select_all:{pid}:s{selection_gen}:v{intent_rev}"),
                    false,
                    true,
                );
            }
            (
                format!("hotkey:{pid}:{k}:d{dirty_gen}:s{selection_gen}:v{intent_rev}"),
                true,
                false,
            )
        }
        AgentAction::Click { x, y, target } => {
            let t = target.to_ascii_lowercase();
            let clean_t = t
                .split('(')
                .next()
                .unwrap_or(&t)
                .split('（')
                .next()
                .unwrap_or(&t)
                .trim();
            if (clean_t.ends_with("加粗") || clean_t == "bold" || clean_t.ends_with(" bold"))
                && !clean_t.contains("取消")
            {
                return (format!("bold_toggle:{pid}:s{selection_gen}"), true, false);
            }
            if (clean_t.ends_with("保存") || clean_t == "save" || clean_t.ends_with(" save"))
                && !clean_t.contains("另存")
            {
                return (format!("save:{doc_scope_key}:d{dirty_gen}"), false, false);
            }
            if is_navigation_click_target(target) {
                return (
                    format!(
                        "nav_click:{pid}:{}:{}:sr{scene_rev}:s{selection_gen}:v{intent_rev}",
                        (*x as i32) / 6,
                        (*y as i32) / 6
                    ),
                    false,
                    true,
                );
            }
            (
                format!(
                    "click:{pid}:{}:{}:{clean_t}:sr{scene_rev}:s{selection_gen}:d{dirty_gen}:v{intent_rev}",
                    (*x as i32) / 6,
                    (*y as i32) / 6
                ),
                false,
                true,
            )
        }
        AgentAction::Drag {
            start_x,
            start_y,
            end_x,
            end_y,
            ..
        } => (
            format!(
                "drag:{pid}:{}:{}-{}:{}:v{intent_rev}",
                (*start_x as i32) / 8,
                (*start_y as i32) / 8,
                (*end_x as i32) / 8,
                (*end_y as i32) / 8
            ),
            false,
            true,
        ),
        AgentAction::TypeText { content, submit } => (
            format!(
                "type:{pid}:len{}:sub{}:d{dirty_gen}:v{intent_rev}",
                content.len(),
                *submit as u8
            ),
            true,
            false,
        ),
        AgentAction::Fill { x, y, content, .. } => (
            format!(
                "fill:{pid}:{}:{}:len{}:v{intent_rev}",
                (*x as i32) / 8,
                (*y as i32) / 8,
                content.len()
            ),
            true,
            true,
        ),
        AgentAction::JdExcel { .. } | AgentAction::WebExcel { .. } => {
            (format!("web_excel:v{intent_rev}"), false, false)
        }
        AgentAction::WordDocEdit { target, edits_json } => (
            format!("word_edit:{target}:v{intent_rev}:{doc_ver_tag}:{edits_json}"),
            true,
            false,
        ),
        other => (
            format!(
                "act:{pid}:{}:d{dirty_gen}:s{selection_gen}:v{intent_rev}",
                other.short_description()
            ),
            other.is_mutating_os_action(),
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jd_browser_search_verifies_the_site_instead_of_a_native_app_name() {
        for goal in [
            "打开京东搜索咖啡，导出本页商品到 Excel",
            "打开浏览器访问京东，然后搜索咖啡",
            "打开京东网站",
        ] {
            let reqs = derive_requirements(goal);
            let site = reqs.expected_site.as_deref().expect("expected a website");
            assert!(reqs.expected_open_app.is_none());
            assert!(site_matches_origin(site, "https://search.jd.com", "咖啡"));
            assert!(!site_matches_origin(
                site,
                "https://jd.com.example.org",
                "京东"
            ));
        }
        assert!(expected_site("打开京东客户端搜索商品").is_none());
        assert!(expected_site("打开京东金融搜索商品").is_none());
    }

    #[test]
    fn shared_search_host_and_title_cannot_verify_mall_without_local_tab_evidence() {
        let reqs = derive_requirements("打开天猫搜索雨伞，把前两页商品导出为 Excel");
        assert!(reqs.expected_open_app.is_none());
        assert_eq!(reqs.expected_site.as_deref(), Some("tmall.com"));
        assert!(!site_matches_origin(
            "tmall.com",
            "https://s.taobao.com",
            "天猫"
        ));
        assert!(!site_matches_origin(
            "tmall.com",
            "https://tmall.com.invalid",
            "天猫"
        ));
        assert!(site_matches_origin(
            "tmall.com",
            "https://www.tmall.com",
            "天猫"
        ));
    }

    #[test]
    fn send_hold_blocks_short_reply_return_and_chat_switch_while_allowing_search_box() {
        let ledger = TaskLedger::new();
        let abort = AtomicBool::new(false);
        let (tid, rev1) = ledger
            .begin_task("从微信打开Word附件，改写编制说明正文并加粗，保存一份修订稿，先给我看");
        assert_eq!(tid, 1);
        assert_eq!(rev1, 1);
        assert!(!ledger.is_send_authorized());
        ledger.observe_scene(Some(100), Some("com.tencent.xinWeChat"), 0xAA01);

        // Short reply submit in chat composer -> BLOCKED!
        let short_submit = AgentAction::TypeText {
            content: "好的".into(),
            submit: true,
        };
        let t_short = ledger.prepare_write_ticket_with_context(
            &short_submit,
            Some(100),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::MessageBox,
        );
        assert!(t_short.is_send_action);
        assert!(ledger
            .authorize_write(&t_short, CheckStage::BeforeCommit, Some(100), &abort)
            .unwrap_err()
            .to_string()
            .contains("SEND_BLOCKED"));

        // Bare Return hotkey in chat composer (or Unknown focus) -> BLOCKED!
        let bare_return = AgentAction::Hotkey {
            keys: "return".into(),
            description: String::new(),
        };
        let t_ret = ledger.prepare_write_ticket_with_context(
            &bare_return,
            Some(100),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::Unknown,
        );
        assert!(t_ret.is_send_action);
        assert!(ledger
            .authorize_write(&t_ret, CheckStage::BeforeCommit, Some(100), &abort)
            .is_err());

        // Same Return / TypeText(submit=true) inside WeChat SearchBox -> ALLOWED!
        let search_type = AgentAction::TypeText {
            content: "项目群".into(),
            submit: true,
        };
        let t_search = ledger.prepare_write_ticket_with_context(
            &search_type,
            Some(100),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::SearchBox,
        );
        assert!(!t_search.is_send_action);
        assert_eq!(
            ledger
                .authorize_write(&t_search, CheckStage::BeforeCommit, Some(100), &abort)
                .unwrap(),
            WriteDecision::Proceed
        );

        // Switching to another chat inside the SAME WeChat PID bumps scene_rev -> stale ticket blocked!
        let click_in_chat_a = AgentAction::Click {
            x: 200.0,
            y: 300.0,
            target: "附件卡片".into(),
        };
        let t_chat_a = ledger.prepare_write_ticket_with_context(
            &click_in_chat_a,
            Some(100),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::Other,
        );
        ledger.observe_scene(Some(100), Some("com.tencent.xinWeChat"), 0xBB02);
        assert!(ledger
            .authorize_write(&t_chat_a, CheckStage::BeforeCommit, Some(100), &abort)
            .unwrap_err()
            .to_string()
            .contains("SCENE_CHANGED"));
    }

    #[test]
    fn same_browser_window_title_refresh_does_not_false_block_click() {
        let ledger = TaskLedger::new();
        let abort = AtomicBool::new(false);
        ledger.begin_task("打开火山方舟模型详情");
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(420),
            front_bundle: Some("com.apple.Safari".into()),
            window_id: Some(777),
            window_sig: 0x1111,
            ax_struct_sig: Some(0xAAA1),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        let click = AgentAction::Click {
            x: 340.0,
            y: 570.0,
            target: "生成与资产".into(),
        };
        let ticket = ledger.prepare_write_ticket_with_context(
            &click,
            Some(420),
            Some("com.apple.Safari"),
            FocusedInputKind::Other,
        );
        // Same Safari PID + same window_id, only page `<title>` (`window_sig`) refreshed after load.
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(420),
            front_bundle: Some("com.apple.Safari".into()),
            window_id: Some(777),
            window_sig: 0x2222,
            ax_struct_sig: Some(0xAAA2),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(
            ledger
                .authorize_write_full(
                    &ticket,
                    CheckStage::BeforeCommit,
                    Some(420),
                    Some(777),
                    &abort
                )
                .is_ok(),
            "same-window Safari page title change must not false-block ordinary browsing clicks"
        );

        // Switching to a different Safari window (`window_id` changes) STILL strictly blocks!
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(420),
            front_bundle: Some("com.apple.Safari".into()),
            window_id: Some(888),
            window_sig: 0x3333,
            ax_struct_sig: Some(0xAAA3),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(ledger
            .authorize_write_full(
                &ticket,
                CheckStage::BeforeCommit,
                Some(420),
                Some(888),
                &abort
            )
            .unwrap_err()
            .to_string()
            .contains("SCENE_CHANGED"));
    }

    #[test]
    fn same_non_messaging_native_window_title_refresh_does_not_false_block() {
        let ledger = TaskLedger::new();
        let abort = AtomicBool::new(false);
        ledger.begin_task("在访达里找截图并拖进剪映");
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(501),
            front_bundle: Some("com.apple.finder".into()),
            window_id: Some(901),
            window_sig: 0xF001, // "Downloads"
            ax_struct_sig: Some(0xAA01),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        let click = AgentAction::Click {
            x: 240.0,
            y: 310.0,
            target: "图片".into(),
        };
        let ticket = ledger.prepare_write_ticket_with_context(
            &click,
            Some(501),
            Some("com.apple.finder"),
            FocusedInputKind::Other,
        );
        // Navigating folder / typing search inside the SAME Finder window updates `window_sig`
        // (title "Downloads" -> "正在搜索") while PID and `window_id` stay identical.
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(501),
            front_bundle: Some("com.apple.finder".into()),
            window_id: Some(901),
            window_sig: 0xF002,
            ax_struct_sig: Some(0xAA02),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(
            ledger
                .authorize_write_full(
                    &ticket,
                    CheckStage::BeforeCommit,
                    Some(501),
                    Some(901),
                    &abort
                )
                .is_ok(),
            "same-window Finder title refresh must not false-block ordinary navigation clicks"
        );

        // Switching to a different Finder window (`window_id` changes) MUST still strictly block!
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(501),
            front_bundle: Some("com.apple.finder".into()),
            window_id: Some(902),
            window_sig: 0xF003,
            ax_struct_sig: Some(0xAA03),
            recipient_sig: None,
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(ledger
            .authorize_write_full(
                &ticket,
                CheckStage::BeforeCommit,
                Some(501),
                Some(902),
                &abort
            )
            .unwrap_err()
            .to_string()
            .contains("SCENE_CHANGED"));

        // Messaging apps (WeChat) MUST STILL strictly block even on same-`window_id` title/AX refresh!
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(601),
            front_bundle: Some("com.tencent.xinWeChat".into()),
            window_id: Some(950),
            window_sig: 0xC001,
            ax_struct_sig: Some(0xBB01),
            recipient_sig: Some("Alice".into()),
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        let chat_click = AgentAction::Click {
            x: 500.0,
            y: 800.0,
            target: "输入框".into(),
        };
        let t_chat = ledger.prepare_write_ticket_with_context(
            &chat_click,
            Some(601),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::MessageBox,
        );
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(601),
            front_bundle: Some("com.tencent.xinWeChat".into()),
            window_id: Some(950),
            window_sig: 0xC002,
            ax_struct_sig: Some(0xBB02),
            recipient_sig: Some("Alice".into()),
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(ledger
            .authorize_write_full(
                &t_chat,
                CheckStage::BeforeCommit,
                Some(601),
                Some(950),
                &abort
            )
            .unwrap_err()
            .to_string()
            .contains("SCENE_CHANGED"));

        // Non-messaging Safari PDF reading (e.g. arXiv TOC with fluctuating top-band AXStaticText
        // sampled as `recipient_sig`): MUST NOT trigger `SCENE_CHANGED` across scrolls!
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(701),
            front_bundle: Some("com.apple.Safari".into()),
            window_id: Some(980),
            window_sig: 0xD001,
            ax_struct_sig: Some(0xCC01),
            recipient_sig: Some("2.4 Efficient Architectural Extensions".into()),
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        let scroll_act = AgentAction::Scroll {
            x: 500.0,
            y: 500.0,
            direction: "down".into(),
            amount: 600,
        };
        let t_scroll = ledger.prepare_write_ticket_with_context(
            &scroll_act,
            Some(701),
            Some("com.apple.Safari"),
            FocusedInputKind::Other,
        );
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(701),
            front_bundle: Some("com.apple.Safari".into()),
            window_id: Some(980),
            window_sig: 0xD001,
            ax_struct_sig: Some(0xCC02),
            recipient_sig: Some("3 General Infrastructures".into()),
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: None,
        });
        assert!(
            ledger
                .authorize_write_full(&t_scroll, CheckStage::BeforeCommit, Some(701), Some(980), &abort)
                .is_ok(),
            "non-messaging Safari PDF AX top-text drift must never false-block Scroll with SCENE_CHANGED"
        );
    }

    #[test]
    fn speech_freeze_seq_and_atomic_amendment_prevent_race_window() {
        let ledger = TaskLedger::new();
        let abort = AtomicBool::new(false);
        ledger.begin_task("改完文档直接发给张三");
        assert!(ledger.is_send_authorized());

        let send_click = AgentAction::Click {
            x: 910.0,
            y: 880.0,
            target: "e45 发送".into(),
        };
        let old_ticket =
            ledger.prepare_write_ticket(&send_click, Some(100), Some("com.tencent.xinWeChat"));

        // Speech 1 starts -> freezes writes; Speech 2 starts -> bumps freeze_seq.
        let seq1 = ledger.freeze_for_speech();
        let seq2 = ledger.freeze_for_speech();
        // Stale end of Speech 1 MUST NOT unfreeze Speech 2!
        ledger.unfreeze_for_speech_seq(seq1);
        assert!(ledger.is_speech_frozen());
        assert!(ledger
            .authorize_write(&old_ticket, CheckStage::BeforeCommit, Some(100), &abort)
            .unwrap_err()
            .to_string()
            .contains("SPEECH_FREEZE_ACTIVE"));

        // Atomic amendment applies "别发" and bumps intent_rev BEFORE unfreezing!
        let (_, rev2, _) = ledger.apply_live_amendment_with_seq("别发，先给我看", 280, Some(seq2));
        assert_eq!(rev2, 2);
        assert!(!ledger.is_speech_frozen());
        assert!(!ledger.is_send_authorized());
        assert!(ledger
            .authorize_write(&old_ticket, CheckStage::BeforeCommit, Some(100), &abort)
            .unwrap_err()
            .to_string()
            .contains("STALE_INTENT"));
        let _ = seq2;
    }

    #[test]
    fn check_done_evidence_is_read_only_and_never_mutates_phase() {
        let ledger = TaskLedger::new();
        ledger.begin_task("打开Safari看看官网");
        assert_eq!(
            ledger.current_phase(),
            Some(TaskPhase::Working(SanitizedStage::Planning))
        );
        // Without opening Safari or observing Safari on screen, done MUST be rejected!
        assert!(ledger.check_done_evidence().is_err());
        assert_eq!(
            ledger.current_phase(),
            Some(TaskPhase::Working(SanitizedStage::Planning))
        );

        // Once Safari is genuinely observed in local desktop state, read-only check passes
        // while phase STILL remains Working!
        ledger.observe_scene(Some(42), Some("com.apple.Safari"), 0x101);
        assert!(ledger
            .verify_done_observation(
                &[],
                &["Safari".into()],
                None,
                None,
                Some("com.apple.Safari")
            )
            .is_ok());
        assert!(ledger.check_done_evidence().is_ok());
        assert_eq!(
            ledger.current_phase(),
            Some(TaskPhase::Working(SanitizedStage::Planning))
        );
        assert!(ledger.is_verified_done_or_answered().is_none());

        // Committing with pending inputs is rejected.
        assert!(ledger.commit_verified_done(true).is_err());
        assert_eq!(
            ledger.current_phase(),
            Some(TaskPhase::Working(SanitizedStage::Planning))
        );
        // Committing cleanly transitions to Done.
        assert_eq!(
            ledger.commit_verified_done(false).unwrap(),
            "Done · 已核验完成"
        );
        assert_eq!(
            ledger.is_verified_done_or_answered(),
            Some("Done · 已核验完成")
        );
    }

    #[test]
    fn bold_and_save_unify_toolbar_clicks_and_hotkeys_preventing_double_toggle() {
        let ledger = TaskLedger::new();
        let abort = AtomicBool::new(false);
        ledger.begin_task("把当前选区加粗并保存");

        let hotkey_bold = AgentAction::Hotkey {
            keys: "cmd b".into(),
            description: String::new(),
        };
        let t1 = ledger.prepare_write_ticket(&hotkey_bold, Some(500), Some("com.microsoft.Word"));
        assert_eq!(
            ledger
                .authorize_write(&t1, CheckStage::BeforeCommit, Some(500), &abort)
                .unwrap(),
            WriteDecision::Proceed
        );
        ledger.record_write_outcome(&t1, "cmd b", Ok("Pressed cmd b"));

        let hotkey_save = AgentAction::Hotkey {
            keys: "cmd s".into(),
            description: String::new(),
        };
        let s1 = ledger.prepare_write_ticket(&hotkey_save, Some(500), Some("com.microsoft.Word"));
        assert_eq!(
            ledger
                .authorize_write(&s1, CheckStage::BeforeCommit, Some(500), &abort)
                .unwrap(),
            WriteDecision::Proceed
        );
        ledger.record_write_outcome(&s1, "cmd s", Ok("Saved"));

        let toolbar_bold = AgentAction::Click {
            x: 158.0,
            y: 120.0,
            target: "e12 加粗".into(),
        };
        let t2 = ledger.prepare_write_ticket(&toolbar_bold, Some(500), Some("com.microsoft.Word"));
        assert!(matches!(
            ledger
                .authorize_write(&t2, CheckStage::BeforeStart, Some(500), &abort)
                .unwrap(),
            WriteDecision::ReuseVerified(_)
        ));
    }

    #[test]
    fn sanitized_pill_labels_never_leak_contacts_filenames_or_coordinates() {
        let raw = "点击 白吉尔发送的 江湾交接记录.docx @(344,778)";
        let label = sanitized_pill_label_for_hint(3, raw);
        assert_eq!(label, "Working · 执行操作");
        assert!(!label.contains("白吉尔"));
        assert!(!label.contains("docx"));
        assert!(!label.contains("344"));
    }

    #[test]
    fn native_audio_send_policy_respects_extra_safety_toggle_and_extracted_intent_veto() {
        let abort = AtomicBool::new(false);
        let send_enter = AgentAction::Hotkey {
            keys: "return".into(),
            description: "发送消息".into(),
        };

        // 1) Extra safety OFF (`require_extra_safety = false`) on native-audio placeholder:
        //    send is allowed even after navigating to recipient and composing a draft!
        let ledger = TaskLedger::new();
        ledger.begin_task_with_mode("原声语音指令（2100ms）", OperatingMode::Live);
        assert!(!ledger.is_send_authorized());
        ledger.apply_native_audio_send_policy(false);
        assert!(ledger.is_send_authorized());
        // Navigating to WeChat contact & typing draft must NOT revoke native-audio send trust.
        ledger.observe_scene_identity(&SceneIdentity {
            front_pid: Some(777),
            front_bundle: Some("com.tencent.xinWeChat".into()),
            window_id: Some(10),
            window_sig: 0xAA,
            ax_struct_sig: Some(0xBB),
            recipient_sig: Some("谢虎".into()),
            web_messaging: false,
            focus_ambiguous: false,
            focused_editable_value: Some("下午几点到？".into()),
        });
        assert!(ledger.is_send_authorized());
        let t_send = ledger.prepare_write_ticket_with_context(
            &send_enter,
            Some(777),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::MessageBox,
        );
        assert!(ledger
            .authorize_write(&t_send, CheckStage::BeforeStart, Some(777), &abort)
            .is_ok());

        // 2) If Eco `record_intent` extracts an explicit send-hold veto ("不发送"/"暂不发送"),
        //    `sync_extracted_intent` IMMEDIATELY revokes send authorization even when extra safety is OFF!
        ledger.sync_extracted_intent("电脑微信谢虎私聊拟写草稿，暂不发送", false);
        assert!(!ledger.is_send_authorized());
        let t_blocked = ledger.prepare_write_ticket_with_context(
            &send_enter,
            Some(777),
            Some("com.tencent.xinWeChat"),
            FocusedInputKind::MessageBox,
        );
        let err = ledger
            .authorize_write(&t_blocked, CheckStage::BeforeStart, Some(777), &abort)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("SEND_BLOCKED"),
            "expected SEND_BLOCKED, got {err}"
        );

        // 3) Extra safety ON (`require_extra_safety = true`): native-audio stays blocked until explicit send intent.
        let strict = TaskLedger::new();
        strict.begin_task_with_mode("原声语音指令（1800ms）", OperatingMode::Live);
        strict.apply_native_audio_send_policy(true);
        assert!(!strict.is_send_authorized());
    }

    #[test]
    fn failed_menu_item_clears_after_alternative_verified_action_on_same_app() {
        let ledger = TaskLedger::new();
        ledger.begin_task_with_mode("关闭 Safari 标签页", OperatingMode::Live);
        let menu_act = AgentAction::MenuClick {
            path: "文件 > 关闭所有标签页".into(),
        };
        let t_menu = ledger.prepare_write_ticket(&menu_act, Some(1325), Some("com.apple.Safari"));
        ledger.record_write_outcome(
            &t_menu,
            "gui_menu_click",
            Err("当前应用菜单栏未找到「文件 > 关闭所有标签页」"),
        );
        // Immediately after a failed menu click with no recovery action, done() stays blocked.
        let err = ledger.check_done_evidence().unwrap_err();
        assert!(err.contains("menu:1325:"), "got: {err}");

        // Once an alternative verified action (e.g. Cmd+W) succeeds on the same app pid,
        // the stale menu failure clears automatically so done() is never deadlocked.
        let hk_act = AgentAction::Hotkey {
            keys: "cmd w".into(),
            description: "关闭标签页".into(),
        };
        let t_hk = ledger.prepare_write_ticket(&hk_act, Some(1325), Some("com.apple.Safari"));
        ledger.record_write_outcome(&t_hk, "gui_hotkey(cmd w)", Ok("Pressed cmd w"));
        assert!(ledger.check_done_evidence().is_ok());
    }

    #[test]
    fn model_summary_cannot_grant_or_reopen_send_permission() {
        // 1) Typed hold veto ("先别发") cannot be overturned by model rewriting summary into "发给同事".
        let l1 = TaskLedger::new();
        l1.begin_task_with_mode("把报告写到微信聊天框，先别发", OperatingMode::Live);
        assert!(!l1.is_send_authorized());
        l1.sync_extracted_intent("把报告发给同事", true);
        assert!(!l1.is_send_authorized());
        l1.sync_extracted_intent("把报告发给同事", false);
        assert!(!l1.is_send_authorized());

        // 2) Typed neutral goal ("写到聊天框", no send verb) cannot gain send permission via
        //    record_intent summary even when extra safety is OFF.
        let l2 = TaskLedger::new();
        l2.begin_task_with_mode("把这段总结写到微信聊天框", OperatingMode::Live);
        assert!(!l2.is_send_authorized());
        l2.sync_extracted_intent("把这段总结写到微信聊天框", false);
        assert!(!l2.is_send_authorized());
        l2.sync_extracted_intent("把这段总结发给同事", false);
        assert!(!l2.is_send_authorized());

        // 3) Native-audio task: once vetoed by hold summary, later summary cannot re-open send.
        let l3 = TaskLedger::new();
        l3.begin_task_with_mode("原声语音指令（2100ms）", OperatingMode::Live);
        l3.apply_native_audio_send_policy(false);
        assert!(l3.is_send_authorized());
        l3.sync_extracted_intent("写草稿暂不发送", false);
        assert!(!l3.is_send_authorized());
        l3.sync_extracted_intent("发给同事", false);
        assert!(!l3.is_send_authorized());

        // 4) Native-audio task with extra safety ON: explicit spoken send summary still works
        //    when never vetoed, whereas neutral summary remains blocked.
        let l4 = TaskLedger::new();
        l4.begin_task_with_mode("原声语音指令（1900ms）", OperatingMode::Live);
        l4.apply_native_audio_send_policy(true);
        assert!(!l4.is_send_authorized());
        l4.sync_extracted_intent("把文字写到聊天框", true);
        assert!(!l4.is_send_authorized());
        l4.sync_extracted_intent("把这句话直接发给张三", true);
        assert!(l4.is_send_authorized());
    }

    #[test]
    fn close_tab_requires_action_and_unrelated_scroll_cannot_clear_menu_failure() {
        let ledger = TaskLedger::new();
        ledger.begin_task_with_mode("关闭 Safari 标签页", OperatingMode::Live);
        // Zero actions cannot falsely pass done().
        assert!(ledger.check_done_evidence().is_err());

        // Failed menu command followed by an unrelated scroll must STAY blocked!
        let menu_act = AgentAction::MenuClick {
            path: "文件 > 关闭标签页".into(),
        };
        let t_menu = ledger.prepare_write_ticket(&menu_act, Some(88), Some("com.apple.Safari"));
        ledger.record_write_outcome(&t_menu, "gui_menu_click", Err("模拟菜单未找到"));
        assert!(ledger.check_done_evidence().is_err());

        let scroll_act = AgentAction::Scroll {
            x: 500.0,
            y: 500.0,
            direction: "down".into(),
            amount: 1,
        };
        let t_scroll = ledger.prepare_write_ticket(&scroll_act, Some(88), Some("com.apple.Safari"));
        ledger.record_write_outcome(&t_scroll, "gui_scroll", Ok("Scrolled down"));
        let err = ledger
            .check_done_evidence()
            .expect_err("unrelated scroll must not clear failed menu command");
        assert!(err.contains("menu:88:"), "got: {err}");
    }
}

#[cfg(test)]
#[test]
fn existing_document_is_not_a_launch_command() {
    for input in [
        "已打开的空白 TextEdit 文稿",
        "刚才已经打开的页面",
        "请看看已打开的 Safari",
    ] {
        assert!(!clause_has_affirmative_open(input), "{input}");
        assert_eq!(extract_expected_open_app(input), None, "{input}");
    }
    for input in ["打开计算器", "已经打开访达，然后打开计算器", "切换到计算器"]
    {
        assert_eq!(
            extract_expected_open_app(input).as_deref(),
            Some("计算器"),
            "{input}"
        );
    }
}
