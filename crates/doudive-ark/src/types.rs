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
            serde_json::Value::String(s) => s
                .trim()
                .parse::<f64>()
                .map(FlexF64)
                .map_err(|e| serde::de::Error::custom(format!("invalid numeric string: {e}"))),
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
    /// A terminal step needs no extra screenshot / inference round trip.
    pub fn finishes_turn(&self) -> bool {
        self.action.is_mutating_os_action()
            && serde_json::from_str::<serde_json::Value>(&self.arguments_raw)
                .ok()
                .and_then(|a| a.get("final")?.as_bool())
                .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallReady(ToolInvocation),
    InvalidCall(String),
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
    OpenApp {
        app_name: String,
    },
    OpenUrl {
        url: String,
        browser: Option<String>,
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
                | Self::Hover { .. }
                | Self::Drag { .. }
                | Self::Scroll { .. }
                | Self::Form { .. }
                | Self::CopyFields { .. }
                | Self::Fill { .. }
                | Self::Select { .. }
                | Self::TypeText { .. }
                | Self::Hotkey { .. }
                | Self::OpenApp { .. }
                | Self::OpenUrl { .. }
                | Self::AxPress { .. }
                | Self::AxSetValue { .. }
        )
    }

    pub fn is_annotation_action(&self) -> bool {
        matches!(
            self,
            Self::AnnotateCircle { .. }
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
            Self::Edit { edit } => format!("修订 {} 处文本", edit.changes.len()),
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
            Self::Hotkey { keys, .. } => format!("快捷键 {}", keys),
            Self::OpenUrl { url, .. } => format!("浏览网页 {url}"),
            Self::OpenApp { app_name } => format!("打开应用 {}", app_name),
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
            Self::AnnotateCircle { label, .. } => format!("标注圆圈 {}", label),
            Self::AnnotateBox { label, .. } => format!("标注高亮框 {}", label),
            Self::AnnotateArrow { label, .. } => format!("标注箭头 {}", label),
            Self::AnnotateSpotlight { label, .. } => format!("聚光灯提示 {}", label),
            Self::AnnotateNote { text, .. } => format!("悬浮提示卡「{}」", text),
            Self::SetOverlayTheme { bg_hex, .. } => format!("切换标注配色 {}", bg_hex),
            Self::ClearAnnotations => "清空屏幕标注".to_string(),
            Self::Done { .. } => "任务结束".to_string(),
        }
    }
}

/// Parse a Responses API function call name + JSON arguments string into an `AgentAction`.
pub fn parse_tool_call(name: &str, args_json: &str) -> anyhow::Result<AgentAction> {
    #[derive(Deserialize)]
    struct PointArgs {
        x: FlexF64,
        y: FlexF64,
        #[serde(default)]
        target: String,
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
    }

    let action = match name {
        "gui_click" | "click" => {
            let a: PointArgs = serde_json::from_str(args_json)?;
            AgentAction::Click {
                x: a.x.0,
                y: a.y.0,
                target: a.target,
            }
        }
        "gui_edit" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct EditArgs {
                field: String,
                changes: Vec<doudive_kernel::Replacement>,
                #[serde(default, rename = "final")]
                _terminal: bool,
            }
            let EditArgs { field, changes, .. } = serde_json::from_str(args_json)?;
            let edit = doudive_kernel::Edit { field, changes };
            edit.validate()?;
            AgentAction::Edit { edit }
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
            AgentAction::Hotkey {
                keys: a.keys,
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
        "done" => {
            let a: DoneArgs = serde_json::from_str(args_json)?;
            AgentAction::Done { summary: a.summary }
        }
        other => anyhow::bail!("unknown tool name: {other}"),
    };
    Ok(action)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
