//! Conditional plans share the same guarded leaf operations as single
//! tools. No synthetic keystroke, app invocation, hidden API or timer
//! command is part of the plan language.
use super::*;
use doudive_ark::types::FieldEdit;
use doudive_kernel::{Command, Decision, Delivery, Plan};
use serde_json::json;

pub(in crate::orchestrator) fn offer(scene: &desktop::Scene, goal: &str) -> Option<Value> {
    view::Surface::capture(scene)?;
    if !view::has_actions(scene.controls.as_ref()?, goal) {
        return None;
    }
    Some(json!({
        "type":"function","name":"gui_plan",
        "description":"同一窗口里连续操作优先一次完成。steps 按顺序列出 2 到 12 个目标。同一目标不得在计划中重复出现，需重复时按进度逐次判断。target 用当前 AX_TREE id。带 value 表示设置文本、原生下拉选项或勾选状态 on/off。不带 value 表示点击具名 Button 或 Tab。可先设置多项再点按钮。用户依次点名的多个当前按钮可按顺序用 id。需要等待才出现的目标也要列入 steps，target 写用户明确说出的完整名称，客户端负责等待和验证，不能猜测。遇到需要判断、重名、弹层、提交或危险动作就拆开。调用后等待实际结果。",
        "parameters":{"type":"object","additionalProperties":false,"required":["steps"],"properties":{
            "steps":{"type":"array","minItems":2,"maxItems":Plan::LIMIT,"items":{
                "type":"object","additionalProperties":false,"required":["target"],
                "properties":{"target":{"type":"string"},"value":{"type":"string"}}
            }}
        }}
    }))
}

pub(in crate::orchestrator) struct Run<'a> {
    pub scene: Arc<desktop::Scene>,
    pub desktop: &'a mut desktop::Desktop,
    pub review: &'a mut feedback::Review,
    pub visits: &'a mut visits::Visits,
    pub list: &'a desktop::list::Track,
    pub settings: &'a Settings,
    pub context: &'a str,
}

#[derive(Default)]
pub(in crate::orchestrator) struct Report {
    pub applied: bool,
    pub observed: bool,
    pub interrupted: bool,
    pub last: Option<AgentAction>,
    pub records: Vec<String>,
    pub message: String,
}
impl Report {
    fn back(mut self, reason: &str) -> Self {
        #[cfg(feature = "desktop-check")]
        eprintln!("KERNEL stop={reason}");
        self.interrupted = true;
        self.message=format!("后续计划已撤销。{reason} 请检查最新界面和已发出的操作，仅用单步工具继续未完成目标，不重复已生效的操作。");
        self
    }
}

fn press(e: &ReadableElement) -> AgentAction {
    AgentAction::Click {
        x: e.cx as f64,
        y: e.cy as f64,
        target: e.title.clone(),
    }
}

fn low_risk(action: &AgentAction) -> bool {
    let risk = evaluate_local_risk(action);
    !risk.suspicious && !risk.hard_block_confirm
}

/// Validate current action names *before* any writes. Even a high-risk
/// suffix cannot silently inherit consent from the prefix.
fn safe_targets(plan: &Plan, initial: &AxSnapshot) -> bool {
    plan.steps.iter().all(|s| {
        let title = initial
            .elements
            .iter()
            .find(|e| e.id == s.target)
            .map_or(&s.target, |e| &e.title);
        let action = match &s.value {
            Some(content) => AgentAction::Fill {
                x: 0.,
                y: 0.,
                target: title.clone(),
                content: content.clone(),
                replace: true,
            },
            None => AgentAction::Click {
                x: 0.,
                y: 0.,
                target: title.clone(),
            },
        };
        low_risk(&action)
    })
}

impl Execution {
    pub(in crate::orchestrator) async fn drive(
        &self,
        plan: &Plan,
        input: Run<'_>,
    ) -> Result<Report> {
        let Run {
            mut scene,
            desktop,
            review,
            visits,
            list,
            settings,
            context,
        } = input;
        let mut report = Report::default();
        let Some(scope) = view::Surface::capture(&scene).map(Arc::new) else {
            return Ok(report.back("原窗口控件信息不完整。"));
        };
        let initial = scene.controls.as_ref().context("无法确认原窗口")?;
        if !safe_targets(plan, initial) {
            return Ok(report.back("需要单独检查动作风险。"));
        }
        let mut tracker = view::Tracker::default();
        let first = tracker.read(initial, &scene.handles, scene.number, plan);
        let mut cursor = match plan.bind(context, &first) {
            Ok(cursor) => cursor,
            Err(_why) => {
                #[cfg(feature = "desktop-check")]
                eprintln!(
                    "KERNEL rejected={_why:?} kinds={:?}",
                    plan.steps
                        .iter()
                        .map(|step| (
                            step.value.is_some(),
                            first
                                .controls
                                .iter()
                                .find(|c| c.id == step.target)
                                .map(|c| (c.kind, c.enabled)),
                            first.controls.iter().any(|c| c.label == step.target),
                            context.contains(&step.target)
                        ))
                        .collect::<Vec<_>>()
                );
                return Ok(report.back("原控件、类型或后续目标不能唯一绑定。"));
            }
        };
        let mut snapshot = first;
        let mut before = scene.clone();
        let mut changed = false;
        let mut started = Instant::now();
        let mut probes = 0;
        let mut first = true;
        loop {
            self.check()?;
            let decision = match cursor.decide(&snapshot, changed) {
                Ok(d) => d,
                Err(_fault) => {
                    #[cfg(feature = "desktop-check")]
                    eprintln!("KERNEL cursor rejected={_fault} at={}", cursor.observed());
                    return Ok(report.back("目标已被替换或原值不符。"));
                }
            };
            match decision {
                Decision::Exhausted => {
                    report.observed = true;
                    report.message=format!("这批 {}/{} 项已执行，设置已逐项读回，点击后已观察到变化。对照当前界面核实最终目标，若无剩余事项请立即 done。",cursor.observed(),cursor.length());
                    return Ok(report);
                }
                Decision::Observe => {
                    let budget = Duration::from_millis(720);
                    let remaining = budget.saturating_sub(started.elapsed());
                    if remaining.is_zero() || probes >= 10 {
                        return Ok(report.back("没有可靠证据表明上一步已产生预期结果。"));
                    }
                    let next = tokio::time::timeout(
                        remaining,
                        desktop.on_change(
                            Duration::from_millis(if probes == 0 { 18 } else { 58 }),
                            probes > 1,
                        ),
                    )
                    .await;
                    probes += 1;
                    let Ok(next) = next else {
                        return Ok(report.back("等候界面更新超时。"));
                    };
                    scene = next?;
                    let Some(s) = scene.controls.as_ref().filter(|s| !s.incomplete) else {
                        continue;
                    };
                    if !scope.contains(&scene) || !view::eligible(s) {
                        self.require_surface().await?;
                        return Ok(report.back("窗口、页面或弹层已改变。"));
                    }
                    changed = before
                        .controls
                        .as_ref()
                        .is_some_and(|a| desktop::revision::compare(a, s).is_some());
                    snapshot = tracker.read(s, &scene.handles, scene.number, plan);
                    continue;
                }
                Decision::Dispatch(command) => {
                    self.require_surface().await?;
                    let s = scene.controls.as_ref().context("目标信息已变化")?;
                    let geom = scene.frame.geometry;
                    if !first {
                        if !scope.contains(&scene) || !self.ax.adopt(&scene.handles) {
                            return Ok(report.back("控件引用已失效。"));
                        }
                        self.layer_history
                            .lock()
                            .changed(self.observation.lock().as_ref(), Some(s));
                        self.adopt_observation(Some(s.clone()));
                        *self.decision_frame.lock() = Some(scene.frame.clone());
                    }
                    first = false;
                    let (name, action, proof) = match command {
                        Command::Set(fields) => {
                            let fields = fields
                                .into_iter()
                                .map(|v| {
                                    Ok(FieldEdit {
                                        id: v.target,
                                        value: v.value.context("缺少期望值")?,
                                    })
                                })
                                .collect::<Result<Vec<_>>>()?;
                            ("gui_form", AgentAction::Form { fields }, None)
                        }
                        Command::Press(id) => {
                            let Some(el) = s.elements.iter().find(|e| e.id == id) else {
                                return Ok(report.back("目标已消失。"));
                            };
                            let a = press(el);
                            // Do not bypass specialized evidence for rows or
                            // a missing result. A plan cannot weaken a guard.
                            if !low_risk(&a)
                                || desktop::list::needs_row(s, context, &a)
                                || !matches!(
                                    desktop::list::bind(s, &self.ax, context, &a, list),
                                    Ok(None)
                                )
                                || grounding::site_search_click(context, &a)
                            {
                                return Ok(report.back("需单独定位并核对当前目标。"));
                            }
                            let Some(bound) =
                                view::Press::bind(scope.clone(), s, el, &self.ax, &snapshot)
                            else {
                                return Ok(report.back("按钮不可见或有同名目标。"));
                            };
                            ("gui_click", a, Some(Binding::Advance(Box::new(bound))))
                        }
                    };
                    let visit = visits::Visits::mark(&action, s);
                    if visit.is_some_and(|m| visits.repeating(m) || visits.ineffective(m, true)) {
                        return Ok(report.back("已尝试相同目标。"));
                    }
                    let inv = ToolInvocation {
                        action,
                        name: name.into(),
                        call_id: String::new(),
                        arguments_raw: String::new(),
                    };
                    let image = scene.frame.jpeg(
                        settings.model_speed.max_image_width(),
                        settings.model_speed.jpeg_quality(),
                    )?;
                    #[cfg(feature = "desktop-check")]
                    let serial = self.controller.lock().serial();
                    let sent = self.controller.lock().delivered();
                    let result = self
                        .execute_proposal(
                            &inv,
                            review,
                            proof,
                            forms::Observation {
                                desktop: Some(desktop),
                                geom,
                                jpeg: &image,
                                audio: None,
                                context,
                                settings,
                                research: None,
                                copies: &[],
                            },
                        )
                        .await;
                    self.check()?;
                    let summary = inv.action.short_description();
                    #[cfg(feature = "desktop-check")]
                    eprintln!(
                        "KERNEL cmd={name} index={} scene={} consumed={} ok={}",
                        cursor.observed(),
                        scene.number,
                        self.controller.lock().serial() - serial,
                        result.is_ok()
                    );
                    match result {
                        Ok((msg, _, true, _)) => {
                            if let Some(mark) = visit {
                                visits.applied(mark);
                            }
                            report.records.push(summary);
                            report.applied = true;
                            report.last = Some(inv.action);
                            if msg.starts_with("Opened dropdown") {
                                return Ok(report.back("下拉列表已打开，尚未核实选择。"));
                            }
                            cursor.receipt(Delivery::Issued)?;
                            desktop.applied();
                            before = scene.clone();
                            changed = false;
                            probes = 0;
                            started = Instant::now();
                        }
                        Ok(_) => {
                            cursor.receipt(Delivery::Rejected)?;
                            return Ok(report.back("没有发出操作。"));
                        }
                        Err(e)
                            if e.is::<doudive_macos_sys::input::StaleClick>()
                                || can_reobserve(&e.to_string())
                                || e.is::<doudive_macos_sys::input::SelectionCovered>() =>
                        {
                            #[cfg(feature = "desktop-check")]
                            eprintln!("KERNEL leaf rejected={e}");
                            cursor.receipt(Delivery::Rejected)?;
                            if self.controller.lock().delivered() > sent {
                                report.applied = true;
                                desktop.applied();
                                report.records.push(format!(
                                    "{summary} 中途停止，部分输入可能已生效，核对此处。"
                                ));
                            }
                            return Ok(report.back("控件失效或被遮挡。"));
                        }
                        Err(e) => {
                            cursor.receipt(Delivery::Uncertain)?;
                            return Err(e);
                        }
                    }
                }
            }
        }
    }
}
