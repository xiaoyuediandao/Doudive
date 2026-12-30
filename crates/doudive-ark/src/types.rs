use serde::{Deserialize, Deserializer, Serialize};

/// Deserializes either a JSON number (`197`, `496.5`) or a numeric string (`"496"`).
/// Empirically required because Doubao-Seed Responses function_call arguments can emit either.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FlexF64(pub f64);

impl<'de> Deserialize<'de> for FlexF64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        match val {
            serde_json::Value::Number(n) => n
                .as_f64()
                .map(FlexF64)
                .ok_or_else(|| serde::de::Error::custom("invalid number")),
            serde_json::Value::String(s) => {
                let parsed = s.trim().parse::<f64>().map_err(|e| {
                    serde::de::Error::custom(format!("invalid numeric string: {e}"))
                })?;
                if !parsed.is_finite() {
                    return Err(serde::de::Error::custom("non-finite numeric string"));
                }
                Ok(FlexF64(parsed))
            }
            other => Err(serde::de::Error::custom(format!(
                "expected number or numeric string, got {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FlexI64(pub i64);

impl<'de> Deserialize<'de> for FlexI64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        match val {
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Ok(FlexI64(i))
                } else if let Some(f) = n.as_f64() {
                    Ok(FlexI64(f.round() as i64))
                } else {
                    Err(serde::de::Error::custom("invalid integer"))
                }
            }
            serde_json::Value::String(s) => s
                .trim()
                .parse::<f64>()
                .map(|f| FlexI64(f.round() as i64))
                .map_err(|e| serde::de::Error::custom(format!("invalid integer string: {e}"))),
            other => Err(serde::de::Error::custom(format!(
                "expected integer or numeric string, got {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub cached_tokens: u64,
    pub audio_tokens: u64,
    pub reasoning_tokens: u64,
}

#[derive(Debug, Clone)]
pub struct ToolInvocation {
    pub call_id: String,
    pub name: String,
    pub arguments_raw: String,
    pub action: AgentAction,
}

impl ToolInvocation {
    /// A resolved edit carries the complete expected postcondition
    /// internally. Its length is not the number of characters typed.
    pub fn operation_description(&self) -> String {
        if self.name == "gui_edit" && matches!(self.action, AgentAction::Fill { .. }) {
            "按原文定位并修订".into()
        } else {
            self.action.short_description()
        }
    }

    /// A terminal step needs no extra screenshot / inference round trip.
    pub fn finishes_turn(&self) -> bool {
        self.action.is_mutating_os_action()
            && serde_json::from_str::<serde_json::Value>(&self.arguments_raw)
                .ok()
                .and_then(|a| a.get("final")?.as_bool())
                .unwrap_or(false)
    }

    /// Parses structured completion evidence (`observed_ids`, `observed`, `state_button`) from
    /// a `done(...)` invocation without discarding model-cited evidence fields.
    pub fn done_evidence(&self) -> (Vec<i64>, Vec<String>, Option<String>) {
        if !matches!(self.action, AgentAction::Done { .. }) {
            return (Vec::new(), Vec::new(), None);
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&self.arguments_raw) else {
            return (Vec::new(), Vec::new(), None);
        };
        let ids = v
            .get("observed_ids")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_i64()).take(6).collect())
            .unwrap_or_default();
        let observed = v
            .get("observed")
            .and_then(|a| a.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .take(6)
                    .collect()
            })
            .unwrap_or_default();
        let state_button = v
            .get("state_button")
            .and_then(|s| s.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        (ids, observed, state_button)
    }
}

/// A closed set of repair signals. Raw parser errors can echo rejected
/// names, fields or screen text and must not reach task memory or logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CallIssue {
    UnknownTool,
    Incomplete,
    Syntax,
    Fields,
    Revision,
    Plan,
    Validation,
}

impl CallIssue {
    pub(crate) fn classify(name: &str, err: &anyhow::Error) -> Self {
        use serde_json::error::Category;
        if let Some(issue) = err.downcast_ref::<Self>() {
            return *issue;
        }
        match err
            .downcast_ref::<serde_json::Error>()
            .map(|e| e.classify())
        {
            Some(Category::Eof | Category::Io) => Self::Incomplete,
            Some(Category::Syntax) => Self::Syntax,
            _ if name == "gui_edit" => Self::Revision,
            _ if name == "gui_plan" => Self::Plan,
            Some(Category::Data) => Self::Fields,
            None => Self::Validation,
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            Self::UnknownTool => "工具不在可识别的范围内",
            Self::Incomplete => "操作参数不完整",
            Self::Syntax => "参数格式有误",
            Self::Fields => "字段缺失或类型不符",
            Self::Revision => "局部修订参数不符合要求",
            Self::Plan => "连续操作参数不符合要求",
            Self::Validation => "参数未通过操作约束检查",
        }
    }

    pub fn guidance(self) -> &'static str {
        match self {
            Self::UnknownTool => "本步未执行。仅从这次提供的工具中选一个，准确使用工具名称。只处理剩余要求，勿重放。",
            Self::Incomplete => "本步未执行。参数没有收全。只申请一个短操作并给出完整的 JSON，勿重放。",
            Self::Syntax => "本步未执行。只申请一步，参数为一个合法的 JSON 对象，不加说明或代码围栏，勿重放。",
            Self::Fields => "本步未执行。重新核对该工具的必填字段、字段名和类型。看当前控件，只申请一步，勿重放。",
            Self::Revision => "本次修订未执行。使用 gui_edit 时，field 只能用列出的控件 id。changes 每项给出原文 find 和不同的 replacement，两者只含同一行文字。工具要求 selection 时按原始条件填 order 和 rank，只给原词和新词。其他修订保留用于唯一定位的上下文。不要发送空行、换行、整份正文或键盘输入。",
            Self::Plan => "本批未执行。gui_plan 只接受 2 到 12 个互不重复的目标。若某个控件要用多次或需要逐步判断，按眼前的控件和实际进度只申请下一步，不要移除必要的重复项，也不要重放已完成的项。",
            Self::Validation => "本步未执行。参数未通过工具约束（例如缺少非空 elements/path/tip/content、坐标超界或图形 kind 非法）。检查必填字段与约束后只修正这一步，不可绕过限制或重放。",
        }
    }
}

impl std::fmt::Display for CallIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.caption())
    }
}

impl std::error::Error for CallIssue {}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// Emitted when `response.created` provides the active response ID (usable for `response.steer`).
    ResponseCreated {
        response_id: String,
    },
    /// Emitted ONLY when a `response.created` is causally attributed to an immediately preceding
    /// `response.incomplete(reason="steered")` parent response on the same connection epoch.
    SteeredSuccessorCreated {
        response_id: String,
        parent_response_id: String,
        corr_id: Option<u64>,
    },
    /// Emitted when `response.steer.accepted` confirms the server queued a steering update.
    SteerAccepted {
        steer_id: String,
        previous_response_id: String,
    },
    /// Emitted when an in-flight response ends early at a safe boundary (`incomplete_details.reason == "steered"`)
    /// and the server automatically transitions to a successor response on the same WebSocket.
    ResponseSteered {
        previous_response_id: String,
    },
    /// Emitted when `response.steer.pending` indicates queued steering awaits client tool outputs/approvals.
    SteerPending {
        previous_response_id: Option<String>,
        required_input: serde_json::Value,
    },
    /// Emitted when `response.steer.failed` (or steering rejection) returns uncommitted steering input.
    SteerFailed {
        code: String,
        uncommitted_input: Option<serde_json::Value>,
    },
    TextDelta(String),
    ReasoningDelta(String),
    /// Decoded incremental UTF-8 prefix of a `gui_type` tool call's `content` argument.
    TypeTextDelta {
        call_id: String,
        delta: String,
    },
    /// Incremental raw JSON argument chunk for `screen_draw` so Doudive can live-type
    /// bare screen typography and Liquid Glass platters onto the desktop as tokens arrive.
    ScreenDrawDelta {
        call_id: String,
        delta: String,
    },
    /// Incremental raw JSON argument chunk for `screen_ink` so physical ink strokes draw live.
    ScreenInkDelta {
        call_id: String,
        delta: String,
    },
    ToolCallReady(ToolInvocation),
    InvalidCall(String, CallIssue),
    Completed(TurnCompletion),
}

#[derive(Debug, Clone)]
pub struct TurnCompletion {
    /// Actual tier reported by the provider. An omitted tier is unknown,
    /// even if the request asked for low latency.
    pub service_tier: Option<String>,
    pub response_id: Option<String>,
    pub full_text: String,
    pub tool_calls: Vec<ToolInvocation>,
    pub usage: TokenUsage,
    pub ttft_ms: f64,
    pub total_ms: f64,
}

/// Unified Skydive dual-mode action space (Autonomous Execution + Screen Teaching Annotations).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldEdit {
    pub id: String,
    pub value: String,
}

/// An ordinal proposal has no authority on its own. It only applies to
/// the one repeated-field operation offered for the current observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordOrder {
    Ascending,
    Descending,
    Forward,
    Reverse,
    Line,
    Named,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditSelection {
    pub order: RecordOrder,
    pub rank: usize,
}

/// Shape chosen by the user. No selectors, page text or destinations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebListKind {
    Products,
    Table,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentAction {
    // --- Execution actions ---
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        target: String,
    },
    RankedRow,
    /// Only a proposal. Never dispatch through a coordinate fallback.
    Edit {
        edit: doudive_kernel::Edit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selection: Option<EditSelection>,
    },
    Plan {
        plan: doudive_kernel::Plan,
    },
    SiteSearch {
        x: f64,
        y: f64,
    },
    DoubleClick {
        x: f64,
        y: f64,
        #[serde(default)]
        target: String,
    },
    RightClick {
        x: f64,
        y: f64,
        #[serde(default)]
        target: String,
    },
    LongPress {
        x: f64,
        y: f64,
        #[serde(default = "default_long_press_ms")]
        duration_ms: u64,
        #[serde(default)]
        right_button: bool,
        #[serde(default)]
        target: String,
    },
    ModifierClick {
        x: f64,
        y: f64,
        modifiers: Vec<String>,
        #[serde(default)]
        target: String,
    },
    Hover {
        x: f64,
        y: f64,
        #[serde(default)]
        target: String,
    },
    Drag {
        start_x: f64,
        start_y: f64,
        end_x: f64,
        end_y: f64,
        #[serde(default)]
        target: String,
    },
    Scroll {
        x: f64,
        y: f64,
        direction: String,
        #[serde(default = "default_scroll_amount")]
        amount: i64,
    },
    /// A set of independent editable controls from one AX observation.
    /// Always decomposed and revalidated locally before each individual edit.
    CopyFields {
        ids: Vec<String>,
    },
    Form {
        fields: Vec<FieldEdit>,
    },
    Fill {
        x: f64,
        y: f64,
        target: String,
        content: String,
        #[serde(default = "default_true")]
        replace: bool,
    },
    Select {
        x: f64,
        y: f64,
        target: String,
        option: String,
    },
    TypeText {
        content: String,
        #[serde(default)]
        submit: bool,
    },
    Hotkey {
        keys: String,
        #[serde(default)]
        description: String,
    },
    KeyHold {
        keys: String,
        hold_ms: u64,
        #[serde(default)]
        description: String,
    },
    KeySequence {
        keys: Vec<String>,
        #[serde(default = "default_key_interval_ms")]
        interval_ms: u64,
        #[serde(default)]
        description: String,
    },
    OpenApp {
        app_name: String,
    },
    OpenUrl {
        url: String,
        browser: Option<String>,
    },
    /// Triggers an enabled native macOS menu bar item by path (e.g. `"显示 > 主屏幕"` or
    /// `"文件 > 导出为 PDF"`) directly via isolated `AXPress`, for commands without shortcuts.
    MenuClick {
        path: String,
    },
    /// Scoped local collection. Model arguments can never supply rows, URLs or file paths.
    WebExcel {
        pages: u8,
        layout: WebListKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spoken_keyword: Option<String>,
    },
    JdExcel {
        pages: u8,
        /// Only the dedicated native-speech tool may propose a product
        /// keyword on the verified JD home page. Never a URL or rows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spoken_keyword: Option<String>,
    },
    /// Zero-token local screen watcher: sleeps locally at $0 cost until screen content genuinely
    /// changes (filtering top menu bar clocks & blinking text carets), coalescing bursts for
    /// `settle_ms` before waking the model to act (e.g. unattended chat auto-reply, build finish).
    WatchScreen {
        timeout_sec: u64,
        settle_ms: u64,
        #[serde(default)]
        reason: String,
    },
    AxPress {
        element_id: String,
        #[serde(default)]
        fallback_x: Option<f64>,
        #[serde(default)]
        fallback_y: Option<f64>,
        #[serde(default)]
        target: String,
    },
    AxSetValue {
        element_id: String,
        value: String,
        #[serde(default)]
        fallback_x: Option<f64>,
        #[serde(default)]
        fallback_y: Option<f64>,
        #[serde(default)]
        target: String,
    },
    ZoomRegion {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        reason: String,
    },
    Wait {
        ms: u64,
    },

    // --- On-Screen Annotation / Teaching actions ---
    /// Universal multi-phase goal & cross-app learning scratchpad tool:
    /// records the decomposed multi-phase goal (`intent`) alongside Step 1's action AND
    /// accumulates structured cross-page observations (`notes`) across app switches.
    RecordIntent {
        intent: String,
        notes: Option<String>,
    },
    /// Skydive-style native desktop visual canvas batch: giant open-space display typography
    /// (`label`), Liquid Glass floating platters (`platter`), curved connectors (`arc`/`arrow`),
    /// freehand strokes (`line`/`polyline`), highlights (`circle`/`rect`/`spotlight`), plus
    /// optional parallel natural spoken summary (`spoken`).
    ScreenDraw {
        payload_json: String,
    },
    ScreenInk {
        payload_json: String,
    },
    ScreenCanvas {
        payload_json: String,
    },
    CameraStage {
        payload_json: String,
    },
    PointCursor {
        x: f64,
        y: f64,
        angle: f64,
        visible: bool,
    },
    AnnotateCallout {
        x: f64,
        y: f64,
        /// Optional visible extent in full-display coordinates. Visual only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bounds: Option<[f64; 4]>,
        #[serde(default)]
        target: String,
        tip: String,
        #[serde(default = "default_callout_style")]
        style: String,
        #[serde(default)]
        spotlight: bool,
        #[serde(default)]
        step_number: Option<u8>,
        #[serde(default)]
        wait_for_user: bool,
    },
    AnnotateCircle {
        x: f64,
        y: f64,
        #[serde(default = "default_radius")]
        radius: f64,
        #[serde(default)]
        label: String,
    },
    AnnotateBox {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        label: String,
    },
    AnnotateArrow {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        #[serde(default)]
        label: String,
    },
    AnnotateSpotlight {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        label: String,
    },
    AnnotateNote {
        x: f64,
        y: f64,
        text: String,
    },
    SetOverlayTheme {
        bg_hex: String,
        text_hex: String,
        #[serde(default)]
        accent_hex: Option<String>,
    },
    ClearAnnotations,

    // --- Structured Word Document & User SOP Memory ---
    WordDocInspect {
        #[serde(default)]
        target: Option<String>,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        around_paragraph: Option<usize>,
    },
    WordDocEdit {
        target: String,
        edits_json: String,
    },
    Memory {
        action: String,
        content: String,
    },

    // --- Structured In-Place Brief & User Questioning ---
    PresentBrief {
        payload_json: String,
    },
    AskUser {
        question_kind: String,
        question: String,
        options_json: String,
        #[serde(default = "default_true")]
        keep_brief: bool,
    },

    // --- Voice / Session Control ---
    Done {
        summary: String,
    },
}

fn default_scroll_amount() -> i64 {
    4
}

fn default_radius() -> f64 {
    34.0
}

fn default_true() -> bool {
    true
}

fn default_key_interval_ms() -> u64 {
    45
}

fn default_long_press_ms() -> u64 {
    600
}

fn default_callout_style() -> String {
    "both".to_owned()
}

impl AgentAction {
    pub fn is_mutating_os_action(&self) -> bool {
        matches!(
            self,
            Self::Click { .. }
                | Self::RankedRow
                | Self::Edit { .. }
                | Self::Plan { .. }
                | Self::SiteSearch { .. }
                | Self::DoubleClick { .. }
                | Self::RightClick { .. }
                | Self::LongPress { .. }
                | Self::ModifierClick { .. }
                | Self::Hover { .. }
                | Self::Drag { .. }
                | Self::Scroll { .. }
                | Self::Form { .. }
                | Self::CopyFields { .. }
                | Self::Fill { .. }
                | Self::Select { .. }
                | Self::TypeText { .. }
                | Self::Hotkey { .. }
                | Self::KeyHold { .. }
                | Self::KeySequence { .. }
                | Self::OpenApp { .. }
                | Self::OpenUrl { .. }
                | Self::MenuClick { .. }
                | Self::JdExcel { .. }
                | Self::WebExcel { .. }
                | Self::AxPress { .. }
                | Self::AxSetValue { .. }
                | Self::WordDocEdit { .. }
        )
    }

    pub fn is_annotation_action(&self) -> bool {
        matches!(
            self,
            Self::ScreenDraw { .. }
                | Self::ScreenInk { .. }
                | Self::ScreenCanvas { .. }
                | Self::CameraStage { .. }
                | Self::PointCursor { .. }
                | Self::AnnotateCallout { .. }
                | Self::AnnotateCircle { .. }
                | Self::AnnotateBox { .. }
                | Self::AnnotateArrow { .. }
                | Self::AnnotateSpotlight { .. }
                | Self::AnnotateNote { .. }
                | Self::SetOverlayTheme { .. }
                | Self::ClearAnnotations
        )
    }

    pub fn short_description(&self) -> String {
        match self {
            Self::Click { x, y, target } => format!("点击 ({:.0}, {:.0}) {}", x, y, target),
            Self::SiteSearch { .. } => "在网页内搜索".into(),
            Self::DoubleClick { x, y, target } => format!("双击 ({:.0}, {:.0}) {}", x, y, target),
            Self::RightClick { x, y, target } => format!("右键 ({:.0}, {:.0}) {}", x, y, target),
            Self::LongPress {
                x,
                y,
                duration_ms,
                right_button,
                target,
            } => format!(
                "{}长按 {}ms ({:.0}, {:.0}) {}",
                if *right_button { "右键" } else { "" },
                duration_ms,
                x,
                y,
                target
            ),
            Self::ModifierClick {
                x,
                y,
                modifiers,
                target,
            } => format!(
                "{}+点击 ({:.0}, {:.0}) {}",
                modifiers.join("+"),
                x,
                y,
                target
            ),
            Self::Hover { x, y, target } => format!("悬停 ({:.0}, {:.0}) {}", x, y, target),
            Self::Drag {
                start_x,
                start_y,
                end_x,
                end_y,
                target,
            } => format!(
                "拖拽 ({:.0},{:.0})->({:.0},{:.0}) {}",
                start_x, start_y, end_x, end_y, target
            ),
            Self::Scroll {
                direction, amount, ..
            } => format!("滚动 {} ×{}", direction, amount),
            Self::Edit { edit, .. } => format!("修订 {} 处文本", edit.changes.len()),
            Self::Plan { plan } => format!("核实 {} 步操作", plan.steps.len()),
            Self::RankedRow => "核对表格条件".into(),
            Self::CopyFields { ids } => format!("逐字复制 {} 栏", ids.len()),
            Self::Form { fields } => format!("填写 {} 个控件", fields.len()),
            Self::Fill {
                target, content, ..
            } => format!("填写 {target}（{} 字）", content.chars().count()),
            Self::Select { target, option, .. } => format!("选择 {target} → {option}"),
            Self::TypeText { content, submit } => {
                let preview = format!("{} 字", content.chars().count());
                if *submit {
                    format!("输入「{}」并回车", preview)
                } else {
                    format!("输入「{}」", preview)
                }
            }
            Self::Hotkey { keys, .. } => format!("按键 {}", keys),
            Self::KeyHold { keys, hold_ms, .. } => format!("长按按键 {} ({}ms)", keys, hold_ms),
            Self::KeySequence {
                keys, interval_ms, ..
            } => format!("连续按键 {} ({}ms)", keys.join("→"), interval_ms),
            Self::OpenUrl { url, .. } => format!("浏览网页 {url}"),
            Self::OpenApp { app_name } => format!("打开应用 {}", app_name),
            Self::MenuClick { path } => format!("触发菜单 {path}"),
            Self::WebExcel { pages, .. } => format!("批量读取网页并导出 Excel（{pages} 页）"),
            Self::JdExcel { pages, .. } => format!("整理京东商品并导出 Excel（{pages} 页）"),
            Self::WatchScreen {
                timeout_sec,
                reason,
                ..
            } => {
                if reason.trim().is_empty() {
                    format!("零费用盯屏守候（最长 {timeout_sec}s）")
                } else {
                    format!("盯屏守候「{}」（最长 {timeout_sec}s）", reason.trim())
                }
            }
            Self::AxPress {
                element_id, target, ..
            } => format!("无障碍直触 #{} {}", element_id, target),
            Self::AxSetValue {
                element_id,
                target,
                value,
                ..
            } => format!(
                "无障碍填值 #{} {}（{} 字）",
                element_id,
                target,
                value.chars().count()
            ),
            Self::ZoomRegion { reason, .. } => format!("放大局部查看 {}", reason),
            Self::Wait { ms } => format!("等待 {}ms", ms),
            Self::WordDocInspect { .. } => "读取文档结构与样式".into(),
            Self::WordDocEdit { target, .. } => format!("修改正文与格式 ({target})"),
            Self::Memory { action, .. } => {
                if action == "forget" {
                    "移除长期记忆规则".into()
                } else {
                    "记录长期偏好与 SOP".into()
                }
            }
            Self::RecordIntent { intent, notes } => {
                match (intent.trim(), notes.as_deref().map(str::trim)) {
                    ("", Some(n)) if !n.is_empty() => format!("记录学习笔记 {n}"),
                    (i, Some(n)) if !i.is_empty() && !n.is_empty() => {
                        format!("记录目标 {i} · 笔记 {n}")
                    }
                    (i, _) => format!("记录目标 {i}"),
                }
            }
            Self::ScreenInk { .. } => "墨水动态批注".into(),
            Self::ScreenCanvas { .. } => "草稿白板窗口".into(),
            Self::CameraStage { .. } => "拍卷辅导舞台".into(),
            Self::PointCursor { x, y, .. } => format!("光标指向 ({x:.0}, {y:.0})"),
            Self::ScreenDraw { payload_json } => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload_json) {
                    if let Some(headline) =
                        v.get("elements")
                            .and_then(|e| e.as_array())
                            .and_then(|arr| {
                                arr.iter().find_map(|el| {
                                    el.get("title")
                                        .or_else(|| el.get("text"))
                                        .and_then(|s| s.as_str())
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                })
                            })
                    {
                        let clipped: String = headline.chars().take(36).collect();
                        return format!("屏幕视觉展示 · {clipped}");
                    }
                }
                "屏幕视觉绘制（大字/玻璃浮板）".into()
            }
            Self::AnnotateCallout {
                tip,
                style,
                step_number,
                wait_for_user,
                ..
            } => {
                let kind = match (wait_for_user, style.as_str()) {
                    (true, _) => "分步领航",
                    (_, "circle") => "圆圈标注",
                    (_, "frame") => "方框标注",
                    (_, "check") => "对勾标注",
                    (_, "arrow") => "箭头标注",
                    _ => "目标标注",
                };
                let step = step_number.map(|n| format!(" #{n}")).unwrap_or_default();
                format!("{kind}{step} {tip}").trim_end().to_owned()
            }
            Self::AnnotateCircle { label, .. } => format!("标注圆圈 {}", label),
            Self::AnnotateBox { label, .. } => format!("标注高亮框 {}", label),
            Self::AnnotateArrow { label, .. } => format!("标注箭头 {}", label),
            Self::AnnotateSpotlight { label, .. } => format!("聚光灯提示 {}", label),
            Self::AnnotateNote { text, .. } => format!("悬浮提示卡「{}」", text),
            Self::SetOverlayTheme { bg_hex, .. } => format!("切换标注配色 {}", bg_hex),
            Self::ClearAnnotations => "清空屏幕标注".to_string(),
            Self::PresentBrief { .. } => "展示原位简报与清单".to_string(),
            Self::AskUser { question, .. } => format!("向用户确认：{}", question),
            Self::Done { .. } => "任务结束".to_string(),
        }
    }
}

/// Parse a Responses API function call name + JSON arguments string into an `AgentAction`.
pub fn parse_tool_call(name: &str, args_json: &str) -> anyhow::Result<AgentAction> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum KeyListInput {
        Array(Vec<String>),
        Text(String),
    }
    #[derive(Deserialize)]
    struct PointArgs {
        x: FlexF64,
        y: FlexF64,
        #[serde(default)]
        target: String,
        #[serde(default)]
        modifiers: Option<KeyListInput>,
    }
    #[derive(Deserialize)]
    struct LongPressArgs {
        x: FlexF64,
        y: FlexF64,
        #[serde(default)]
        target: String,
        #[serde(default)]
        duration_ms: Option<FlexI64>,
        #[serde(default)]
        button: Option<String>,
    }
    #[derive(Deserialize)]
    struct DragArgs {
        start_x: FlexF64,
        start_y: FlexF64,
        end_x: FlexF64,
        end_y: FlexF64,
        #[serde(default)]
        target: String,
    }
    #[derive(Deserialize)]
    struct ScrollArgs {
        x: FlexF64,
        y: FlexF64,
        direction: String,
        #[serde(default)]
        amount: Option<FlexI64>,
    }
    #[derive(Deserialize)]
    struct FillArgs {
        x: FlexF64,
        y: FlexF64,
        target: String,
        content: String,
        #[serde(default = "default_true")]
        replace: bool,
    }
    #[derive(Deserialize)]
    struct SelectArgs {
        x: FlexF64,
        y: FlexF64,
        target: String,
        option: String,
    }
    #[derive(Deserialize)]
    struct TypeArgs {
        content: String,
        #[serde(default)]
        submit: bool,
    }
    #[derive(Deserialize)]
    struct HotkeyArgs {
        keys: String,
        #[serde(default)]
        hold_ms: Option<FlexI64>,
        #[serde(default)]
        description: String,
    }
    #[derive(Deserialize)]
    struct KeySequenceArgs {
        keys: KeyListInput,
        #[serde(default)]
        interval_ms: Option<FlexI64>,
        #[serde(default)]
        description: String,
    }
    #[derive(Deserialize)]
    struct OpenAppArgs {
        app_name: String,
    }
    #[derive(Deserialize)]
    struct WebArgs {
        url: String,
        browser: Option<String>,
    }
    #[derive(Deserialize)]
    struct AxPressArgs {
        element_id: String,
        #[serde(default)]
        fallback_x: Option<FlexF64>,
        #[serde(default)]
        fallback_y: Option<FlexF64>,
        #[serde(default)]
        target: String,
    }
    #[derive(Deserialize)]
    struct AxSetValueArgs {
        element_id: String,
        value: String,
        #[serde(default)]
        fallback_x: Option<FlexF64>,
        #[serde(default)]
        fallback_y: Option<FlexF64>,
        #[serde(default)]
        target: String,
    }
    #[derive(Deserialize)]
    struct ZoomArgs {
        x1: FlexF64,
        y1: FlexF64,
        x2: FlexF64,
        y2: FlexF64,
        #[serde(default)]
        reason: String,
    }
    #[derive(Deserialize)]
    struct WaitArgs {
        #[serde(default)]
        ms: Option<FlexI64>,
    }
    #[derive(Deserialize)]
    struct CalloutArgs {
        x: FlexF64,
        y: FlexF64,
        #[serde(default)]
        bounds: Option<[FlexF64; 4]>,
        #[serde(default)]
        target: String,
        #[serde(default)]
        tip: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        style: Option<String>,
        #[serde(default)]
        spotlight: bool,
        #[serde(default)]
        step_number: Option<FlexI64>,
        #[serde(default)]
        wait_for_user: bool,
    }
    #[derive(Deserialize)]
    struct CircleArgs {
        x: FlexF64,
        y: FlexF64,
        #[serde(default)]
        radius: Option<FlexF64>,
        #[serde(default)]
        label: String,
    }
    #[derive(Deserialize)]
    struct BoxArgs {
        x1: FlexF64,
        y1: FlexF64,
        x2: FlexF64,
        y2: FlexF64,
        #[serde(default)]
        label: String,
    }
    #[derive(Deserialize)]
    struct ArrowArgs {
        from_x: FlexF64,
        from_y: FlexF64,
        to_x: FlexF64,
        to_y: FlexF64,
        #[serde(default)]
        label: String,
    }
    #[derive(Deserialize)]
    struct NoteArgs {
        x: FlexF64,
        y: FlexF64,
        text: String,
    }
    #[derive(Deserialize)]
    struct ThemeArgs {
        bg_hex: String,
        text_hex: String,
        #[serde(default)]
        accent_hex: Option<String>,
    }
    #[derive(Deserialize)]
    struct DoneArgs {
        #[serde(default)]
        summary: String,
        #[serde(default)]
        #[allow(dead_code)]
        observed_ids: Vec<FlexI64>,
        #[serde(default)]
        #[allow(dead_code)]
        observed: Vec<String>,
        #[serde(default)]
        #[allow(dead_code)]
        state_button: Option<String>,
    }

    let action = match name {
        "gui_click" | "click" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            let modifiers: Vec<String> = match a.modifiers {
                Some(KeyListInput::Array(items)) => items
                    .into_iter()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect(),
                Some(KeyListInput::Text(text)) => text
                    .replace(['+', ',', '，'], " ")
                    .split_whitespace()
                    .map(|s| s.to_ascii_lowercase())
                    .collect(),
                None => Vec::new(),
            };
            if modifiers.is_empty() {
                AgentAction::Click {
                    x: a.x.0,
                    y: a.y.0,
                    target: a.target,
                }
            } else {
                for m in &modifiers {
                    anyhow::ensure!(
                        matches!(
                            m.as_str(),
                            "cmd"
                                | "command"
                                | "meta"
                                | "super"
                                | "ctrl"
                                | "control"
                                | "alt"
                                | "opt"
                                | "option"
                                | "shift"
                        ),
                        "不支持的修饰键 {m}"
                    );
                }
                AgentAction::ModifierClick {
                    x: a.x.0,
                    y: a.y.0,
                    modifiers,
                    target: a.target,
                }
            }
        }
        "gui_edit" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct EditArgs {
                field: String,
                changes: Vec<doudive_kernel::Replacement>,
                #[serde(default)]
                selection: Option<EditSelection>,
                #[serde(default, rename = "final")]
                _terminal: bool,
            }
            let EditArgs {
                field,
                changes,
                selection,
                ..
            } = serde_json::from_str(args_json)?;
            anyhow::ensure!(
                selection.is_none_or(|v| v.rank > 0 && v.rank <= doudive_kernel::Edit::MAX_BYTES),
                "invalid selection"
            );
            let edit = doudive_kernel::Edit { field, changes };
            edit.validate()?;
            AgentAction::Edit { edit, selection }
        }
        "gui_plan" => {
            let plan: doudive_kernel::Plan = serde_json::from_str(args_json)?;
            plan.validate()?;
            AgentAction::Plan { plan }
        }
        "gui_open_ranked" => AgentAction::RankedRow,
        "gui_site_search" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            AgentAction::SiteSearch { x: a.x.0, y: a.y.0 }
        }
        "gui_double_click" | "double_click" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            AgentAction::DoubleClick {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
            }
        }
        "gui_right_click" | "right_click" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            AgentAction::RightClick {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
            }
        }
        "gui_long_press" | "long_press" => {
            let a: LongPressArgs = serde_json::from_str(args_json)?;
            let duration_ms = a
                .duration_ms
                .map(|v| v.0.clamp(150, 5000) as u64)
                .unwrap_or_else(default_long_press_ms);
            let right_button = match a.button.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None | Some("left" | "LEFT" | "Left") => false,
                Some("right" | "RIGHT" | "Right") => true,
                Some(other) => anyhow::bail!("不支持的鼠标按键 {other}"),
            };
            AgentAction::LongPress {
                x: a.x.0,
                y: a.y.0,
                duration_ms,
                right_button,
                target: a.target,
            }
        }
        "gui_hover" | "hover" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            AgentAction::Hover {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
            }
        }
        "gui_drag" | "drag" => {
            let a: DragArgs = serde_json::from_str(args_json)?;
            AgentAction::Drag {
                start_x: a.start_x.0,
                start_y: a.start_y.0,
                end_x: a.end_x.0,
                end_y: a.end_y.0,
                target: a.target,
            }
        }
        "gui_scroll" | "scroll" => {
            let a: ScrollArgs = serde_json::from_str(args_json)?;
            AgentAction::Scroll {
                x: a.x.0,
                y: a.y.0,
                direction: a.direction,
                amount: a.amount.map(|v| v.0).unwrap_or(4),
            }
        }
        "gui_copy_fields" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Copy {
                ids: Vec<String>,
                #[serde(default)]
                after: Option<String>,
            }
            let Copy { ids, after } = serde_json::from_str(args_json)?;
            anyhow::ensure!(
                after.as_deref().is_none_or(|v| v.is_empty()
                    || v.strip_prefix('e').is_some_and(|n| !n.is_empty()
                        && n.len() <= 20
                        && n.bytes().all(|b| b.is_ascii_digit()))),
                "后续按钮编号无效"
            );
            let mut seen = std::collections::HashSet::new();
            anyhow::ensure!(
                (1..=12).contains(&ids.len())
                    && ids.iter().all(|id| id
                        .strip_prefix('e')
                        .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|n| n.parse::<u64>().ok())
                        .is_some()
                        && seen.insert(id)),
                "复制栏位无效"
            );
            AgentAction::CopyFields { ids }
        }
        "gui_form" | "gui_select_and_preview" => {
            #[derive(Deserialize)]
            struct Form {
                fields: Vec<FieldEdit>,
            }
            let Form { fields } = serde_json::from_str(args_json)?;
            anyhow::ensure!((1..=32).contains(&fields.len()), "表单字段数无效");
            let mut seen = std::collections::HashSet::new();
            for edit in &fields {
                anyhow::ensure!(
                    edit.id
                        .strip_prefix('e')
                        .and_then(|n| n.parse::<u64>().ok())
                        .is_some()
                        && seen.insert(edit.id.as_str())
                        && !edit.value.is_empty()
                        && edit.value.len() <= 4096
                        && !edit.value.contains(char::is_control),
                    "重复、空白或无效字段"
                );
            }
            AgentAction::Form { fields }
        }
        "gui_fill" => {
            let a: FillArgs = serde_json::from_str(args_json)?;
            anyhow::ensure!(
                !a.content.is_empty() && !a.target.is_empty(),
                "输入目标或内容为空"
            );
            AgentAction::Fill {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
                content: a.content,
                replace: a.replace,
            }
        }
        "gui_select" | "select" => {
            let a: SelectArgs = serde_json::from_str(args_json)?;
            anyhow::ensure!(
                !a.option.trim().is_empty() && !a.target.trim().is_empty(),
                "下拉目标或选项为空"
            );
            AgentAction::Select {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
                option: a.option,
            }
        }
        "gui_type" | "type_text" => {
            let a: TypeArgs = serde_json::from_str(args_json)?;
            AgentAction::TypeText {
                content: a.content,
                submit: a.submit,
            }
        }
        "gui_hotkey" | "hotkey" => {
            let a: HotkeyArgs = serde_json::from_str(args_json)?;
            let has_cmd = a
                .keys
                .split(|c: char| c.is_whitespace() || c == '+' || c == '-')
                .any(|tok| {
                    matches!(
                        tok.to_ascii_lowercase().as_str(),
                        "cmd" | "command" | "meta" | "super" | "⌘"
                    )
                });
            let min_hold_ms = if has_cmd { 250 } else { 120 };
            if let Some(ms) = a.hold_ms.filter(|v| v.0 >= min_hold_ms) {
                AgentAction::KeyHold {
                    keys: a.keys,
                    hold_ms: ms.0.clamp(min_hold_ms, 5000) as u64,
                    description: a.description,
                }
            } else {
                AgentAction::Hotkey {
                    keys: a.keys,
                    description: a.description,
                }
            }
        }
        "gui_keys" | "key_sequence" => {
            let a: KeySequenceArgs = serde_json::from_str(args_json)?;
            let raw_keys: Vec<String> = match a.keys {
                KeyListInput::Array(items) => items,
                KeyListInput::Text(text) => {
                    if text.contains(',') || text.contains('，') {
                        text.split([',', '，'])
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    } else {
                        text.split_whitespace().map(str::to_owned).collect()
                    }
                }
            };
            let keys: Vec<String> = raw_keys
                .into_iter()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            anyhow::ensure!(
                !keys.is_empty() && keys.len() <= 24,
                "gui_keys 需要 1 到 24 个按键"
            );
            let interval_ms = a
                .interval_ms
                .map(|v| v.0.clamp(15, 500) as u64)
                .unwrap_or_else(default_key_interval_ms);
            AgentAction::KeySequence {
                keys,
                interval_ms,
                description: a.description,
            }
        }
        "gui_open_app" | "open_app" => {
            let a: OpenAppArgs = serde_json::from_str(args_json)?;
            AgentAction::OpenApp {
                app_name: a.app_name,
            }
        }
        "gui_open_url" => {
            let a: WebArgs = serde_json::from_str(args_json)?;
            AgentAction::OpenUrl {
                url: a.url,
                browser: a.browser,
            }
        }
        "ax_press" => {
            let a: AxPressArgs = serde_json::from_str(args_json)?;
            AgentAction::AxPress {
                element_id: a.element_id,
                fallback_x: a.fallback_x.map(|v| v.0),
                fallback_y: a.fallback_y.map(|v| v.0),
                target: a.target,
            }
        }
        "ax_set_value" => {
            let a: AxSetValueArgs = serde_json::from_str(args_json)?;
            anyhow::ensure!(!a.value.is_empty(), "输入内容为空");
            AgentAction::AxSetValue {
                element_id: a.element_id,
                value: a.value,
                fallback_x: a.fallback_x.map(|v| v.0),
                fallback_y: a.fallback_y.map(|v| v.0),
                target: a.target,
            }
        }
        "gui_zoom" => {
            let a: ZoomArgs = serde_json::from_str(args_json)?;
            AgentAction::ZoomRegion {
                x1: a.x1.0,
                y1: a.y1.0,
                x2: a.x2.0,
                y2: a.y2.0,
                reason: a.reason,
            }
        }
        "gui_wait" | "wait" => {
            let a: WaitArgs = serde_json::from_str(args_json).unwrap_or(WaitArgs {
                ms: Some(FlexI64(500)),
            });
            AgentAction::Wait {
                ms: a.ms.map(|v| v.0.clamp(100, 5000) as u64).unwrap_or(500),
            }
        }
        "gui_menu_click" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            let path = val
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            anyhow::ensure!(!path.is_empty(), "gui_menu_click 需要非空菜单路径 path");
            AgentAction::MenuClick { path }
        }
        "gui_web_excel" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Args {
                pages: u8,
                layout: WebListKind,
            }
            let args: Args = serde_json::from_str(args_json)?;
            anyhow::ensure!(matches!(args.pages, 1 | 2), "只支持当前页或本页和下一页");
            AgentAction::WebExcel {
                pages: args.pages,
                layout: args.layout,
                spoken_keyword: None,
            }
        }
        "gui_jd_excel" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct JdExcelArgs {
                pages: u8,
            }
            let args: JdExcelArgs = serde_json::from_str(args_json)?;
            anyhow::ensure!(matches!(args.pages, 1 | 2), "只支持当前页或当前页和下一页");
            AgentAction::JdExcel {
                pages: args.pages,
                spoken_keyword: None,
            }
        }
        "gui_jd_search_excel" | "gui_web_search_excel" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct SearchArgs {
                pages: u8,
                keyword: String,
            }
            let args: SearchArgs = serde_json::from_str(args_json)?;
            let term = args.keyword.trim();
            anyhow::ensure!(
                matches!(args.pages, 1 | 2) && valid_product_term(term),
                "请提供明确的商品关键词和一至两页的范围"
            );
            if name == "gui_web_search_excel" {
                AgentAction::WebExcel {
                    pages: args.pages,
                    layout: WebListKind::Products,
                    spoken_keyword: Some(term.to_owned()),
                }
            } else {
                AgentAction::JdExcel {
                    pages: args.pages,
                    spoken_keyword: Some(term.to_owned()),
                }
            }
        }
        "gui_watch_screen" => {
            let trimmed = args_json.trim();
            let val: serde_json::Value = if trimmed.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(trimmed)?
            };
            anyhow::ensure!(val.is_object(), "gui_watch_screen 参数必须为 JSON 对象");
            let timeout_sec = val
                .get("timeout_sec")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .map(|s| s.clamp(10, 600) as u64)
                .unwrap_or(180);
            let settle_ms = val
                .get("settle_ms")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                })
                .map(|m| m.clamp(300, 3000) as u64)
                .unwrap_or(900);
            let reason = val
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default()
                .chars()
                .take(48)
                .collect();
            AgentAction::WatchScreen {
                timeout_sec,
                settle_ms,
                reason,
            }
        }
        "record_intent" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            let intent = val
                .get("intent")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let notes = val
                .get("notes")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            anyhow::ensure!(
                !intent.is_empty() || notes.is_some(),
                "record_intent 需要非空 intent 或 notes"
            );
            AgentAction::RecordIntent { intent, notes }
        }
        "screen_draw" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            anyhow::ensure!(val.is_object(), "screen_draw 参数必须为 JSON 对象");
            let has_clear = val.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
            let has_remove = val
                .get("remove_ids")
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
            let elements = val.get("elements").and_then(|v| v.as_array());
            if let Some(arr) = elements {
                anyhow::ensure!(arr.len() <= 24, "screen_draw elements 最多 24 项");
                for el in arr {
                    let kind = el
                        .get("kind")
                        .and_then(|k| k.as_str())
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    anyhow::ensure!(
                        matches!(
                            kind.as_str(),
                            "label"
                                | "platter"
                                | "arrow"
                                | "arc"
                                | "line"
                                | "polyline"
                                | "circle"
                                | "rect"
                                | "box"
                                | "fill"
                                | "spotlight"
                        ),
                        "screen_draw 不支持的图形类型: {kind}"
                    );
                }
            }
            anyhow::ensure!(
                has_clear || has_remove || elements.is_some_and(|a| !a.is_empty()),
                "screen_draw 至少需要 elements、remove_ids 或 clear=true"
            );
            AgentAction::ScreenDraw {
                payload_json: serde_json::to_string(&val)?,
            }
        }
        "screen_ink" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            anyhow::ensure!(val.is_object(), "screen_ink 需要 JSON 对象参数");
            AgentAction::ScreenInk {
                payload_json: serde_json::to_string(&val)?,
            }
        }
        "screen_canvas" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            let action = val
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            anyhow::ensure!(
                matches!(
                    action,
                    "open" | "focus" | "clear" | "close" | "close_all" | "export" | "list"
                ),
                "screen_canvas 不支持的操作: {action}"
            );
            AgentAction::ScreenCanvas {
                payload_json: serde_json::to_string(&val)?,
            }
        }
        "camera_stage" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            let action = val
                .get("action")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            anyhow::ensure!(
                matches!(
                    action,
                    "open" | "freeze" | "retake" | "switch_camera" | "clear" | "export" | "close"
                ),
                "camera_stage 不支持的操作: {action}"
            );
            AgentAction::CameraStage {
                payload_json: serde_json::to_string(&val)?,
            }
        }
        "screen_point" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            let visible = val.get("visible").and_then(|v| v.as_bool()).unwrap_or(true);
            let coordinate = |key: &str| {
                if !visible {
                    return Ok(0.0);
                }
                val[key]
                    .as_f64()
                    .filter(|n| (0.0..=1000.0).contains(n))
                    .ok_or_else(|| {
                        anyhow::anyhow!("screen_point 需要可见目标的 {key} 坐标（0 到 1000）")
                    })
            };
            let angle = val
                .get("angle")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                .clamp(-360.0, 360.0);
            AgentAction::PointCursor {
                x: coordinate("x")?,
                y: coordinate("y")?,
                angle,
                visible,
            }
        }
        "annotate_callout" => {
            let a: CalloutArgs = serde_json::from_str(args_json)?;
            anyhow::ensure!(
                [a.x.0, a.y.0].iter().all(|n| (0.0..=1000.0).contains(n)),
                "指引目标不在显示器内"
            );
            let bounds = a.bounds.map(|b| b.map(|v| v.0));
            if let Some([l, t, r, b]) = bounds {
                anyhow::ensure!(
                    l >= 0.
                        && t >= 0.
                        && r <= 1000.
                        && b <= 1000.
                        && l < r
                        && t < b
                        && (l..=r).contains(&a.x.0)
                        && (t..=b).contains(&a.y.0),
                    "指引区域无效或未包含目标中心"
                );
            }
            let tip = if !a.tip.trim().is_empty() {
                a.tip.trim().to_owned()
            } else if !a.label.trim().is_empty() {
                a.label.trim().to_owned()
            } else {
                a.target.trim().to_owned()
            };
            anyhow::ensure!(!tip.is_empty(), "标注提示文案不能为空");
            let style = match a
                .style
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .as_deref()
            {
                Some("arrow") => "arrow",
                Some("circle") => "circle",
                Some("check") => "check",
                Some("frame") => "frame",
                Some("frame_arrow") => "frame_arrow",
                _ => "both",
            }
            .to_owned();
            let step_number = a
                .step_number
                .map(|v| v.0)
                .filter(|&n| (1..=9).contains(&n))
                .map(|n| n as u8);
            AgentAction::AnnotateCallout {
                bounds,
                x: a.x.0,
                y: a.y.0,
                target: a.target,
                tip,
                style,
                spotlight: a.spotlight,
                step_number,
                wait_for_user: a.wait_for_user,
            }
        }
        "annotate_circle" => {
            let a: CircleArgs = serde_json::from_str(args_json)?;
            AgentAction::AnnotateCircle {
                x: a.x.0,
                y: a.y.0,
                radius: a.radius.map(|v| v.0).unwrap_or(34.0),
                label: a.label,
            }
        }
        "annotate_box" => {
            let a: BoxArgs = serde_json::from_str(args_json)?;
            AgentAction::AnnotateBox {
                x1: a.x1.0,
                y1: a.y1.0,
                x2: a.x2.0,
                y2: a.y2.0,
                label: a.label,
            }
        }
        "annotate_arrow" => {
            let a: ArrowArgs = serde_json::from_str(args_json)?;
            AgentAction::AnnotateArrow {
                from_x: a.from_x.0,
                from_y: a.from_y.0,
                to_x: a.to_x.0,
                to_y: a.to_y.0,
                label: a.label,
            }
        }
        "annotate_spotlight" => {
            let a: BoxArgs = serde_json::from_str(args_json)?;
            AgentAction::AnnotateSpotlight {
                x1: a.x1.0,
                y1: a.y1.0,
                x2: a.x2.0,
                y2: a.y2.0,
                label: a.label,
            }
        }
        "annotate_note" => {
            let a: NoteArgs = serde_json::from_str(args_json)?;
            AgentAction::AnnotateNote {
                x: a.x.0,
                y: a.y.0,
                text: a.text,
            }
        }
        "set_overlay_theme" => {
            let a: ThemeArgs = serde_json::from_str(args_json)?;
            AgentAction::SetOverlayTheme {
                bg_hex: a.bg_hex,
                text_hex: a.text_hex,
                accent_hex: a.accent_hex,
            }
        }
        "clear_annotations" => AgentAction::ClearAnnotations,
        "gui_word_doc" => {
            #[derive(Deserialize)]
            struct WordDocArgs {
                action: String,
                #[serde(default)]
                target: Option<String>,
                #[serde(default)]
                query: Option<String>,
                #[serde(default)]
                around_paragraph: Option<FlexI64>,
                #[serde(default)]
                edits: Option<serde_json::Value>,
            }
            let a: WordDocArgs = serde_json::from_str(args_json)?;
            if let Some(t) = a.target.as_deref() {
                let trimmed = t.trim();
                anyhow::ensure!(
                    !trimmed.contains('/')
                        && !trimmed.contains('\\')
                        && !trimmed.contains("..")
                        && trimmed.len() <= 16,
                    "gui_word_doc target 仅接受 inspect 返回的临时引用编号（如 d1），禁止传入文件路径"
                );
            }
            match a.action.trim().to_ascii_lowercase().as_str() {
                "inspect" => AgentAction::WordDocInspect {
                    target: a
                        .target
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty()),
                    query: a
                        .query
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty()),
                    around_paragraph: a
                        .around_paragraph
                        .and_then(|n| (n.0 > 0).then_some(n.0 as usize)),
                },
                "edit" => {
                    let target = a
                        .target
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow::anyhow!("gui_word_doc edit 缺少 target 文档编号"))?;
                    anyhow::ensure!(
                        target.starts_with('d') && target[1..].chars().all(|c| c.is_ascii_digit()),
                        "target 必须为 d1、d2 等已绑定文档编号"
                    );
                    let edits_val = a
                        .edits
                        .ok_or_else(|| anyhow::anyhow!("gui_word_doc edit 缺少 edits 数组"))?;
                    let arr = edits_val
                        .as_array()
                        .ok_or_else(|| anyhow::anyhow!("edits 必须为数组"))?;
                    anyhow::ensure!((1..=32).contains(&arr.len()), "edits 数量须在 1..=32 之间");
                    AgentAction::WordDocEdit {
                        target,
                        edits_json: serde_json::to_string(&edits_val)?,
                    }
                }
                _ => anyhow::bail!(CallIssue::Fields),
            }
        }
        "gui_memory" => {
            #[derive(Deserialize)]
            struct MemoryArgs {
                action: String,
                content: String,
            }
            let a: MemoryArgs = serde_json::from_str(args_json)?;
            let act = a.action.trim().to_ascii_lowercase();
            anyhow::ensure!(
                matches!(act.as_str(), "save" | "forget"),
                "gui_memory action 仅支持 save 或 forget"
            );
            let content = a.content.trim().to_owned();
            anyhow::ensure!(
                !content.is_empty() && content.chars().count() <= 180,
                "gui_memory content 不能为空且不超过 180 字"
            );
            AgentAction::Memory {
                action: act,
                content,
            }
        }
        "present_brief" => {
            let val: serde_json::Value = serde_json::from_str(args_json)?;
            anyhow::ensure!(val.is_object(), "present_brief 参数必须为 JSON 对象");
            AgentAction::PresentBrief {
                payload_json: serde_json::to_string(&val)?,
            }
        }
        "ask_user" => {
            #[derive(Deserialize)]
            struct AskUserArgs {
                question: String,
                #[serde(default)]
                kind: Option<String>,
                #[serde(default)]
                options: Option<serde_json::Value>,
                #[serde(default = "default_true")]
                keep_brief: bool,
            }
            let a: AskUserArgs = serde_json::from_str(args_json)?;
            let question = a.question.trim().to_owned();
            anyhow::ensure!(!question.is_empty(), "ask_user question 不能为空");
            let options_json = match a.options {
                Some(v) if v.is_array() => serde_json::to_string(&v)?,
                _ => "[]".to_owned(),
            };
            AgentAction::AskUser {
                question_kind: a
                    .kind
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "clarify".into()),
                question,
                options_json,
                keep_brief: a.keep_brief,
            }
        }
        "done" => {
            let a: DoneArgs = serde_json::from_str(args_json)?;
            AgentAction::Done { summary: a.summary }
        }
        _ => anyhow::bail!(CallIssue::UnknownTool),
    };
    Ok(action)
}

/// The sole free-form argument on the native product search shortcut. The
/// browser destination and file name are always constructed locally.
pub fn valid_product_term(term: &str) -> bool {
    let normalized = term.to_ascii_lowercase();
    (1..=36).contains(&term.chars().count())
        && term.chars().any(char::is_alphabetic)
        && term
            .chars()
            .all(|c| c.is_alphanumeric() || " -+".contains(c))
        && term.chars().filter(|c| c.is_numeric()).count() <= 9
        && ![
            "https",
            "www",
            "验证码",
            "密码",
            "手机号",
            "口令",
            "身份证",
            "地址",
        ]
        .iter()
        .any(|s| normalized.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordered_edit_is_an_explicit_proposal_and_does_not_parse_other_claims() {
        let proposal =
            serde_json::json!({"field":"e32","changes":[{"find":"old","replacement":"new"}]});
        assert!(matches!(
            parse_tool_call("gui_edit", &proposal.to_string()).unwrap(),
            AgentAction::Edit {
                selection: None,
                ..
            }
        ));
        let parse = |choice| {
            let mut v = proposal.clone();
            v["selection"] = choice;
            parse_tool_call("gui_edit", &v.to_string())
        };
        assert!(matches!(
            parse(serde_json::json!({"order":"ascending","rank":2})).unwrap(),
            AgentAction::Edit {
                selection: Some(EditSelection {
                    order: RecordOrder::Ascending,
                    rank: 2
                }),
                ..
            }
        ));
        for bad in [
            r#"{"order":"descending","rank":0}"#,
            r#"{"order":"unknown","rank":2}"#,
            r#"{"order":"ascending","rank":"1"}"#,
            r#"{"order":"forward","rank":1,"line":3}"#,
        ] {
            assert!(parse(serde_json::from_str(bad).unwrap()).is_err());
        }
    }

    #[test]
    fn do_not_describe_the_whole_postcondition_as_typed_text() {
        let mut inv = ToolInvocation {
            call_id: "123".into(),
            name: "gui_edit".into(),
            arguments_raw: String::new(),
            action: AgentAction::Fill {
                x: 100.,
                y: 200.,
                target: String::new(),
                content: "a\nb\nc".into(),
                replace: true,
            },
        };
        assert_eq!(inv.operation_description(), "按原文定位并修订");
        inv.name = "gui_fill".into();
        assert_eq!(inv.operation_description(), inv.action.short_description());
        assert_ne!(inv.operation_description(), "按原文定位并修订");
    }
    #[test]
    fn literal_copies_accept_only_distinct_destination_ids() {
        let decode = |s| parse_tool_call("gui_copy_fields", s);
        assert!(
            matches!(decode(r#"{"ids":["e18","e2"]}"#),Ok(AgentAction::CopyFields{ids}) if ids==["e18","e2"])
        );
        for s in [
            r#"{"ids":[]}"#,
            r#"{"ids":["e1","e1"]}"#,
            r#"{"ids":["e+4"]}"#,
            r#"{"ids":["e"]}"#,
            r#"{"ids":["e4"],"value":"无法核实的内容"}"#,
            r#"{"ids":["e4"],"after":"发送"}"#,
            r#"{"ids":["e4"],"after":"e1,e3"}"#,
            r#"{"ids":["e1","e2","e3","e4","e5","e6","e7","e8","e9","e10","e11","e12","e13"]}"#,
        ] {
            assert!(decode(s).is_err());
        }
    }
    #[test]
    fn form_uses_typed_distinct_fields() {
        let decode = |s| parse_tool_call("gui_form", s);
        assert!(
            decode(r#"{"fields":[{"id":"e21","value":"02"},{"id":"e8","value":"北京"}]}"#).is_ok()
        );
        for malformed in [
            r#"{"fields":[]}"#,
            r#"{"fields":[{"id":"e5","value":""}]}"#,
            r#"{"fields":[{"id":"e5","value":"v\n"}]}"#,
            r#"{"fields":[{"id":"x5","value":"x"}]}"#,
            r#"{"fields":[{"id":"e5","value":"1"},{"id":"e5","value":"2"}]}"#,
        ] {
            assert!(decode(malformed).is_err());
        }
    }
    #[test]
    fn parses_string_and_numeric_coordinates() {
        let a1 = parse_tool_call(
            "gui_click",
            r#"{"x": "496", "y": "501.5", "target": "Export PDF"}"#,
        )
        .unwrap();
        match a1 {
            AgentAction::Click { x, y, target } => {
                assert!((x - 496.0).abs() < 0.01);
                assert!((y - 501.5).abs() < 0.01);
                assert_eq!(target, "Export PDF");
            }
            _ => panic!("expected Click"),
        }

        let a2 =
            parse_tool_call("gui_click", r#"{"x": 197, "y": 249, "target": "Settings"}"#).unwrap();
        match a2 {
            AgentAction::Click { x, y, .. } => {
                assert_eq!(x, 197.0);
                assert_eq!(y, 249.0);
            }
            _ => panic!("expected Click"),
        }
    }

    #[test]
    fn parses_gui_keys_array_and_string_forms() {
        let a = parse_tool_call(
            "gui_keys",
            r#"{"keys": ["ArrowLeft", "down", "left"], "interval_ms": "60"}"#,
        )
        .unwrap();
        assert_eq!(
            a,
            AgentAction::KeySequence {
                keys: vec!["ArrowLeft".into(), "down".into(), "left".into()],
                interval_ms: 60,
                description: String::new(),
            }
        );

        let b = parse_tool_call("gui_keys", r#"{"keys": "left, down, right"}"#).unwrap();
        assert_eq!(
            b,
            AgentAction::KeySequence {
                keys: vec!["left".into(), "down".into(), "right".into()],
                interval_ms: 45,
                description: String::new(),
            }
        );

        assert!(parse_tool_call("gui_keys", r#"{"keys": []}"#).is_err());
    }

    #[test]
    fn no_default_screen_center_for_a_missing_pointer_target() {
        for args in [
            r#"{}"#,
            r#"{"x":20}"#,
            r#"{"x":1001,"y":20}"#,
            r#"{"x":20,"y":-1}"#,
        ] {
            assert!(parse_tool_call("screen_point", args).is_err());
        }
        assert!(matches!(
            parse_tool_call("screen_point", r#"{"visible":false}"#),
            Ok(AgentAction::PointCursor { visible: false, .. })
        ));
    }

    #[test]
    fn parses_annotate_callout_with_defaults_and_step_options() {
        let a = parse_tool_call(
            "annotate_callout",
            r#"{"x": "420", "y": 180, "target": "e12 设置", "tip": "点这里打开设置", "step_number": 1, "wait_for_user": true, "spotlight": true}"#,
        )
        .unwrap();
        assert_eq!(
            a,
            AgentAction::AnnotateCallout {
                bounds: None,
                x: 420.0,
                y: 180.0,
                target: "e12 设置".into(),
                tip: "点这里打开设置".into(),
                style: "both".into(),
                spotlight: true,
                step_number: Some(1),
                wait_for_user: true,
            }
        );
        assert!(a.is_annotation_action());
        assert!(!a.is_mutating_os_action());

        // Accepts `label` alias and normalizes unknown style cleanly.
        let b = parse_tool_call(
            "annotate_callout",
            r#"{"x": 100, "y": 200, "label": "这里输入关键词", "style": "arrow"}"#,
        )
        .unwrap();
        assert!(matches!(
            b,
            AgentAction::AnnotateCallout {
                ref tip,
                ref style,
                step_number: None,
                wait_for_user: false,
                ..
            } if tip == "这里输入关键词" && style == "arrow"
        ));
    }

    #[test]
    fn parses_gui_long_press_modifier_click_and_hotkey_hold() {
        let lp = parse_tool_call(
            "gui_long_press",
            r#"{"x": 320, "y": "440", "target": "微信图标", "duration_ms": 900, "button": "right"}"#,
        )
        .unwrap();
        assert_eq!(
            lp,
            AgentAction::LongPress {
                x: 320.0,
                y: 440.0,
                duration_ms: 900,
                right_button: true,
                target: "微信图标".into(),
            }
        );
        assert!(lp.is_mutating_os_action());

        let lp_default = parse_tool_call(
            "gui_long_press",
            r#"{"x": 100, "y": 200, "target": "按钮"}"#,
        )
        .unwrap();
        assert_eq!(
            lp_default,
            AgentAction::LongPress {
                x: 100.0,
                y: 200.0,
                duration_ms: 600,
                right_button: false,
                target: "按钮".into(),
            }
        );
        assert!(parse_tool_call(
            "gui_long_press",
            r#"{"x": 100, "y": 200, "target": "按钮", "button": "middle"}"#,
        )
        .is_err());

        let plain_click =
            parse_tool_call("gui_click", r#"{"x": 10, "y": 20, "target": "确定"}"#).unwrap();
        assert!(matches!(plain_click, AgentAction::Click { .. }));

        let mod_click = parse_tool_call(
            "gui_click",
            r#"{"x": 10, "y": 20, "target": "链接", "modifiers": ["cmd", "shift"]}"#,
        )
        .unwrap();
        assert_eq!(
            mod_click,
            AgentAction::ModifierClick {
                x: 10.0,
                y: 20.0,
                modifiers: vec!["cmd".into(), "shift".into()],
                target: "链接".into(),
            }
        );
        assert!(parse_tool_call(
            "gui_click",
            r#"{"x": 10, "y": 20, "target": "链接", "modifiers": ["fn"]}"#,
        )
        .is_err());

        let plain_key = parse_tool_call("gui_hotkey", r#"{"keys": "space"}"#).unwrap();
        assert!(matches!(plain_key, AgentAction::Hotkey { .. }));

        let hold_key = parse_tool_call(
            "gui_hotkey",
            r#"{"keys": "w", "hold_ms": 800, "description": "前进"}"#,
        )
        .unwrap();
        assert_eq!(
            hold_key,
            AgentAction::KeyHold {
                keys: "w".into(),
                hold_ms: 800,
                description: "前进".into(),
            }
        );

        // Short hold_ms (<120ms) and brief cmd shortcuts (<250ms) normalize to plain Hotkey taps.
        assert_eq!(
            parse_tool_call("gui_hotkey", r#"{"keys": "down", "hold_ms": 50}"#).unwrap(),
            AgentAction::Hotkey {
                keys: "down".into(),
                description: String::new(),
            }
        );
        assert_eq!(
            parse_tool_call("gui_hotkey", r#"{"keys": "cmd space", "hold_ms": 200}"#).unwrap(),
            AgentAction::Hotkey {
                keys: "cmd space".into(),
                description: String::new(),
            }
        );
        assert_eq!(
            parse_tool_call("gui_hotkey", r#"{"keys": "w", "hold_ms": 150}"#).unwrap(),
            AgentAction::KeyHold {
                keys: "w".into(),
                hold_ms: 150,
                description: String::new(),
            }
        );
        assert_eq!(
            parse_tool_call("gui_hotkey", r#"{"keys": "cmd+z", "hold_ms": 300}"#).unwrap(),
            AgentAction::KeyHold {
                keys: "cmd+z".into(),
                hold_ms: 300,
                description: String::new(),
            }
        );
    }

    #[test]
    fn record_intent_supports_goal_notes_and_both() {
        assert_eq!(
            parse_tool_call(
                "record_intent",
                r#"{"intent":"打开图书学习各页并交给Antigravity开发"}"#
            )
            .unwrap(),
            AgentAction::RecordIntent {
                intent: "打开图书学习各页并交给Antigravity开发".into(),
                notes: None,
            }
        );
        assert_eq!(
            parse_tool_call("record_intent", r#"{"notes":"书库页含左侧导航与封面网格"}"#).unwrap(),
            AgentAction::RecordIntent {
                intent: String::new(),
                notes: Some("书库页含左侧导航与封面网格".into()),
            }
        );
        assert_eq!(
            parse_tool_call(
                "record_intent",
                r#"{"intent":"探索图书","notes":"阅读页支持深色主题与批注"}"#,
            )
            .unwrap(),
            AgentAction::RecordIntent {
                intent: "探索图书".into(),
                notes: Some("阅读页支持深色主题与批注".into()),
            }
        );
        assert!(parse_tool_call("record_intent", r#"{"intent":"   ","notes":""}"#).is_err());
    }

    #[test]
    fn flex_f64_accepts_clean_numeric_strings_and_rejects_ambiguous_coordinates() {
        assert_eq!(
            serde_json::from_str::<FlexF64>(r#""496""#).unwrap().0,
            496.0
        );
        assert_eq!(
            serde_json::from_str::<FlexF64>(r#"" 496.5 ""#).unwrap().0,
            496.5
        );
        assert!(serde_json::from_str::<FlexF64>(r#""120 920""#).is_err());
        assert!(serde_json::from_str::<FlexF64>(r#""120, 920""#).is_err());
        assert!(parse_tool_call(
            "gui_click",
            r#"{"x": "120 920", "y": 400, "target": "项目"}"#
        )
        .is_err());
    }
}
