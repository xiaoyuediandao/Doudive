//! A proposal has outcome names, never executable arguments. Compile it
//! against the original instruction. Unbound steps invalidate the entire
//! shortcut and no partial plan has permission to run.
use super::policy::{any, output_requested, positive, urls};
use super::*;
use doudive_ark::responses::Role;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub steps: Vec<Step>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Step {
    App { target: String },
    Read { target: String, url: String },
    Visit { target: String, url: String },
    Visible { target: String },
    Press { target: String },
    Field { target: String, value: String },
    Answer {},
    Save {},
}

/// Decides how much planning to request. Never grants execution.
pub(in crate::orchestrator) fn compound(goal: &str) -> bool {
    let t = goal.to_ascii_lowercase();
    output_requested(&t)
        || live::spoken_outcome(&t)
        // Parameter-rich short commands can also contain multiple actions.
        // This only offers planning, it never authorizes use of a control.
        || (t.chars().count()>=7 && t.split(|c:char|!c.is_ascii_digit()).filter(|s|!s.is_empty()).nth(1).is_some())
        || t.matches("https://").count() > 1
        || any(
            &t,
            &[
                "然后",
                "接下来",
                "等待",
                "等到",
                "直到",
                "wait for ",
                "wait until ",
                "再把",
                "之后",
                "最后",
                "分别",
                "任意顺序",
                "in any order",
                "依次",
                "逐个",
                "逐项",
                "对比",
                "比较",
                "整理",
                "汇总",
                "接着",
                "再打开",
                "再点",
                "再到",
                "切换到",
                " then ",
                "after that",
                "compare ",
                "summarize ",
                "each of ",
            ],
        )
        || (t.chars().count() >= 22 && t.contains(['，', ',', '；', ';', '\n', '、']))
        || t.chars().count() >= 48
}
pub(super) fn title_in(goal: &str, label: &str) -> bool {
    !label.trim().is_empty()
        && label.trim() == label
        && label.chars().count() <= 78
        && !label.chars().any(char::is_control)
        && goal.contains(label)
}

// A preservation constraint or a result still to be derived has no
// literal label to find. Do not wait for the words "the result" on screen.
fn asks_to_see(goal: &str, target: &str) -> bool {
    if !title_in(goal, target) {
        return false;
    }
    goal.match_indices(target).any(|(start, _)| {
        let before = goal[..start].trim_end();
        let after = goal[start + target.len()..].trim_start();
        let quoted = [('“', '”'), ('「', '」'), ('"', '"'), ('‘', '’')]
            .into_iter()
            .any(|(l, r)| before.ends_with(l) && after.starts_with(r));
        if quoted {
            return true;
        }
        if matches!(
            target.to_ascii_lowercase().as_str(),
            "结果"
                | "计算结果"
                | "屏幕"
                | "屏幕上"
                | "界面"
                | "当前界面"
                | "输出"
                | "result"
                | "the result"
                | "output"
        ) {
            return false;
        }
        let prefix = before.to_ascii_lowercase();
        [
            "等待",
            "等到",
            "直到",
            "看到",
            "找到",
            "显示",
            "出现",
            "可见",
            "wait for",
            "wait until",
            "show",
            "find",
            "see",
        ]
        .iter()
        .any(|verb| prefix.ends_with(verb))
            || after.starts_with("出现")
            || after.starts_with("可见")
            || after.to_ascii_lowercase().starts_with("appears")
    })
}
pub(super) fn app_name(name: &str) -> bool {
    (2..=48).contains(&name.chars().count())
        && name.chars().next().is_some_and(char::is_alphanumeric)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " -+._".contains(c))
        && !any(
            &name.to_ascii_lowercase(),
            &[
                "终端",
                "terminal",
                "iterm",
                "console",
                "脚本编辑器",
                "script editor",
                "osascript",
                "automator",
                "快捷指令",
                "shortcuts",
            ],
        )
}
fn normalize_words(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !"，。！、,;；!\"“”「」".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}
/// The separate 'use' form is valid only for an explicitly bound stage
/// with work to perform. It never turns a general mention into an open.
pub(super) fn launch_prefix(prefix: &str, allow_use: bool) -> Option<bool> {
    let mut left = normalize_words(prefix);
    let mut verb = false;
    while !left.is_empty() {
        let prefix = [
            "麻烦你",
            "麻烦",
            "请你",
            "请",
            "你帮我",
            "帮我",
            "给我",
            "先",
            "依次",
            "按顺序",
            "分别",
            "任意顺序",
            "inanyorder",
            "应用程序",
            "应用",
            "然后",
            "接下来",
            "接着",
            "最后",
            "再",
            "并",
            "和",
            "与",
            "到",
            "一下",
            "please",
            "first",
            "and",
            "then",
            "finally",
            "使用",
            "用",
            "在",
            "using",
            "use",
            "in",
            "switchto",
            "launch",
            "open",
            "切换到",
            "启动",
            "打开",
        ]
        .into_iter()
        .find(|word| left.starts_with(word))?;
        if matches!(prefix, "使用" | "用" | "在" | "use" | "using" | "in") {
            return (allow_use && left == prefix && !verb).then_some(true);
        }
        verb |= matches!(
            prefix,
            "switchto" | "launch" | "open" | "切换到" | "启动" | "打开"
        );
        left.drain(..prefix.len());
    }
    Some(verb)
}

/// A list-only launch request must be covered in full, in order. Do not
/// infer a different bundle name from an alias supplied by the planner.
pub(super) fn app_list(goal: &str, apps: &[String]) -> bool {
    if apps.is_empty() || apps.len() > 8 || !positive(goal) {
        return false;
    }
    let mut rest = goal.trim().to_ascii_lowercase();
    for app in apps {
        let needle = app.to_ascii_lowercase();
        let Some((prefix, tail)) = rest.split_once(&needle) else {
            return false;
        };
        let Some(verb) = launch_prefix(prefix, false) else {
            return false;
        };
        let listed = apps.first() != Some(app)
            && (unordered(goal) || any(goal, &["依次", "按顺序"]))
            && (prefix.contains(['、', '，', ','])
                || any(prefix, &["和", "与", "然后", "再", "接着", "and "]));
        if !(verb || listed) || !app_name(app) {
            return false;
        }
        rest = tail.to_owned();
    }
    matches!(
        normalize_words(&rest).as_str(),
        "" | "吧" | "就好" | "即可" | "please" | "." | "任意顺序" | "inanyorder" | "inanyorder."
    )
}

pub(super) fn unordered(goal: &str) -> bool {
    let goal = goal.to_ascii_lowercase();
    any(&goal, &["分别", "任意顺序", "in any order"])
        && !any(
            &goal,
            &[
                "先",
                "依次",
                "按顺序",
                "然后",
                "再",
                "接着",
                "最后",
                "first ",
                "then ",
                "finally ",
            ],
        )
}

impl Plan {
    pub(in crate::orchestrator) fn independent_request(
        goal: &str,
        settings: &Settings,
    ) -> Option<Self> {
        if settings.require_wake_word || !policy::enabled(settings, goal) {
            return None;
        }
        Self::catalog(goal).filter(Self::independent)
    }

    pub(super) fn compile(goal: &str, draft: &Proposal) -> Option<Self> {
        use screen::Signal;
        if draft.steps.is_empty() || draft.steps.len() > 16 || policy::sensitive(goal) {
            return None;
        }
        if matches!(
            draft.steps.first(),
            Some(Step::Read { .. } | Step::Visit { .. })
        ) {
            return sources::WebRequest::new(goal).ok()?.compile(&draft.steps);
        }
        if output_requested(goal) || !urls(goal)?.is_empty() {
            return None;
        }
        let mut plan = Self::default();
        let t = goal.to_ascii_lowercase();
        let mut apps = vec![];
        let mut after = None;
        let mut seen = Vec::new();
        for step in &draft.steps {
            let check = match step {
                Step::App { target } => {
                    if !title_in(goal, target) || !app_name(target) {
                        return None;
                    }
                    apps.push(target.clone());
                    Signal::App(target.clone())
                }
                Step::Visible { target } if asks_to_see(goal, target) => {
                    Signal::Visible(target.clone())
                }
                Step::Press { target }
                    if title_in(goal, target)
                        && any(&t, &["点击", "按下", "点开", "点一下", "click ", "press "]) =>
                {
                    Signal::Press(target.clone())
                }
                Step::Field { target, value }
                    if any(
                        &t,
                        &[
                            "填写",
                            "填入",
                            "填上",
                            "输入",
                            "改为",
                            "改成",
                            "设置为",
                            "设为",
                            "写入",
                            "写到",
                            "填到",
                            "fill ",
                            "type ",
                            "enter ",
                            "set ",
                            "change ",
                            "write ",
                        ],
                    ) && title_in(goal, target)
                        && title_in(goal, value)
                        && target != value =>
                {
                    Signal::Field(target.clone(), value.clone())
                }
                _ => return None,
            };
            if seen.contains(&check) {
                return None;
            }
            seen.push(check.clone());
            // Fields in the same form need not be filled in model order.
            // Later effects must wait for all preceding fields.
            let parents = if matches!(check, Signal::Field(..)) {
                after.into_iter().collect()
            } else {
                (0..plan.steps.len()).collect()
            };
            let field = matches!(check, Signal::Field(..));
            let i = plan.add(Goal::Screen(check), parents);
            if !field {
                after = Some(i);
            }
        }
        if apps.len() == seen.len() {
            if !app_list(goal, &apps) {
                return None;
            }
            plan.steps.clear();
            for app in apps {
                let parents = plan
                    .steps
                    .len()
                    .checked_sub(1)
                    .filter(|_| !unordered(goal))
                    .into_iter()
                    .collect();
                plan.add(Goal::Foreground(app), parents);
            }
        } else if seen.len() < 2 || !positive(goal) {
            return None;
        }
        (!plan.steps.is_empty()).then_some(plan)
    }
}

fn numbered(pieces: &[&str]) -> Value {
    json!(pieces
        .iter()
        .enumerate()
        .map(|(i, s)| (i + 1, s))
        .collect::<Vec<_>>())
}

// This path can only return a description of the original request.
// Keep proposal compilation, raw controls and action privileges out.
fn checklist(
    goal: &str,
    value: Value,
    pieces: &[&str],
    names: &[String],
    spoken: bool,
) -> Result<flow::Guide, &'static str> {
    let value = if spoken && pieces.is_empty() {
        voice_plan::stages(value, goal)
    } else {
        value
    };
    let value = flow::Guide::materialize(value, pieces, names)
        .ok_or("清单分段未能覆盖原要求，未采用这份计划")?;
    let mut guide =
        flow::Guide::read(value, goal).ok_or("分段原文或应用无法逐项对应，未采用这份计划")?;
    if !guide.separates(names) {
        return Err("不同应用合在了同一阶段，重新核对分段");
    }
    guide.bind_openings(names);
    Ok(guide)
}

impl Execution {
    pub(super) async fn repair_entry_guide(
        &self,
        goal: &str,
        settings: &Settings,
        names: &[String],
    ) -> Result<()> {
        if !self.audit.lock().can_repair_entry()
            || self.private.load(Ordering::Acquire)
            || self.voice_origin.is_some()
            || !settings.enable_ax_tree
            || policy::sensitive(goal)
            || forms::matching::private_context(goal)
        {
            return Ok(());
        }
        let pieces = flow::Guide::retry_pieces(goal, names);
        if pieces.is_empty() {
            return Ok(());
        }
        bridge::append_log("上次未能核对清单且尚未操作，按原话编号重新核对");
        let payload = json!({"goal":goal, "revision":2,"application_mentions":names,
            "pieces":numbered(&pieces)});
        let reply = self.reason(Role::Plan, settings, payload, false).await;
        self.check()?;
        let value = match reply {
            Ok(value) => value,
            Err(e) if e.is::<serde_json::Error>() => return Ok(()),
            Err(e) => return Err(e),
        };
        match checklist(goal, value, &pieces, names, false) {
            Ok(guide) => {
                let mut audit = self.audit.lock();
                if audit.can_repair_entry() && !self.private.load(Ordering::Acquire) {
                    audit.guide = guide;
                    audit.rejected_checklist = false;
                    drop(audit);
                    bridge::append_log("已恢复完整要求，仍需核对工作窗口");
                }
            }
            Err(reason) => bridge::append_log(reason),
        }
        Ok(())
    }

    pub(in crate::orchestrator) async fn locate_edit(
        &self,
        goal: &str,
        scope: &kernel::edit::Scope,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Value> {
        if self.private.load(Ordering::Acquire) || self.audit.lock().scope_changed {
            return Ok(Value::Null);
        }
        let mut input = scope.request(goal);
        if self.audit.lock().feedback.rule_format_issue() {
            input["format_reminder"] = json!("上次格式或原话摘录无效。reference 必须是 goal 中不包含新旧词的连续原文，不概括改写。replacement 只给原话中的新词。不确定仍返回空对象。");
        }
        let answer = self.reason(Role::LocateEdit, settings, input, spoken).await;
        self.check()?;
        self.require_surface().await?;
        match answer {
            Err(e) if e.is::<serde_json::Error>() => Ok(Value::Null),
            other => other,
        }
    }
    pub(super) async fn reason(
        &self,
        role: Role,
        settings: &Settings,
        payload: Value,
        spoken: bool,
    ) -> Result<Value> {
        self.check()?;
        let client = self.ark.read().clone();
        let started = Instant::now();
        let probe = self.diagnostic();
        let kind = match role {
            Role::Plan => 1,
            Role::Compose => 3,
            Role::Review => 4,
            Role::Rank => 5,
            Role::Sources => 6,
            Role::Queries => 7,
            Role::Research => 8,
            Role::Select => 9,
            Role::Refine => 10,
            Role::Panel => 11,
            Role::Compare => 12,
            Role::Bind => 13,
            Role::Dependency => 14,
            Role::InitialApp => 15,
            Role::Evidence => 16,
            Role::Limits => 17,
            Role::Status => 18,
            Role::LocateEdit => 19,
        };
        measure!(probe, "strategy_start", kind = kind, voice = spoken);
        let prepared = if spoken && matches!(role, Role::Plan) {
            let draft = self.voice_plan.lock().take();
            match draft {
                Some(draft) => draft.consume(self, settings, &payload).await,
                None => None,
            }
        } else {
            None
        };
        let result = match prepared {
            Some(result) => result,
            None => {
                client
                    .suggest(
                        role,
                        settings.effective_action_model(),
                        settings.model_speed,
                        &payload,
                    )
                    .await
            }
        };
        self.check()?;
        ensure!(
            client
                .credential_epoch()
                .ptr_eq(&self.ark.read().credential_epoch())
                && policy::ScopeKey::new(settings) == policy::ScopeKey::new(&self.settings.read()),
            "规划期间设置已变更"
        );
        measure!(
            probe,
            "strategy_finish",
            kind = kind,
            ok = result.is_ok(),
            receipt = result.as_ref().is_ok_and(|s| s.receipt),
            elapsed_ms = started.elapsed().as_millis()
        );
        if matches!(
            role,
            Role::Plan
                | Role::Panel
                | Role::Review
                | Role::Compare
                | Role::Bind
                | Role::Dependency
                | Role::InitialApp
                | Role::Evidence
                | Role::Limits
                | Role::Status
                | Role::LocateEdit
        ) {
            let phase = match role {
                Role::Plan => "目标拆解",
                Role::Panel => "按键规划",
                Role::Compare => "候选比较",
                Role::Bind => "跨窗口数据核对",
                Role::Dependency => "核对阶段依赖",
                Role::InitialApp => "核对首个目标应用",
                Role::Evidence => "补读本帧结果",
                Role::Limits => "核对限制范围",
                Role::Status => "核对界面反馈",
                Role::LocateEdit => "核对原始选择条件",
                _ => "结果复核",
            };
            let status = match &result {
                Ok(r) if r.receipt => "收到响应",
                Ok(_) => "收到结果",
                Err(_) => "未得到有效结果",
            };
            let model = settings.effective_action_model();
            bridge::append_log(&format!(
                "{model} · {phase} · {status} · {} ms",
                started.elapsed().as_millis()
            ));
        }
        Ok(result?.data)
    }

    pub(super) async fn propose(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
        local: Option<Plan>,
        mentions: Vec<String>,
    ) -> Result<Option<Journey>> {
        if let Some(plan) = local {
            return Ok(Some(Journey::new(plan, settings, false, false)?));
        }
        if let Some(request) = search::Request::read(goal)? {
            let plan = request.resolve(self, settings, spoken).await?;
            return Ok(Some(Journey::new(plan, settings, false, true)?));
        }
        // The file requirement already has a local owner. Ask only for
        // unresolved public sources, never for an executable save step.
        if policy::explicit_save(goal) {
            let request = sources::WebRequest::new(goal)?;
            if let Some(plan) = request.literal_plan() {
                return Ok(Some(Journey::new(plan, settings, false, false)?));
            }
            let (plan, recipe) = request.resolve(self, settings, spoken).await?;
            let mut j = Journey::new(plan, settings, false, true)?;
            j.recipe = Some(recipe);
            return Ok(Some(j));
        }
        if policy::sensitive(goal) || sequence::Sequence::read(goal, settings).is_some() {
            return Ok(None);
        }
        let cached = self.skills.lock().lookup(goal);
        if let Some(plan) = cached.as_ref().and_then(|d| Plan::compile(goal, d)) {
            let mut j = Journey::new(plan, settings, true, false)?;
            j.recipe = cached;
            return Ok(Some(j));
        }
        bridge::set_status(PillStatusCode::Thinking, "拆解目标");
        // A complete list of explicit, locally identified app launches
        // has no missing operand for the planner to infer.
        if spoken && mentions.len() >= 2 && app_list(goal, &mentions) {
            let draft = Proposal {
                steps: mentions
                    .iter()
                    .map(|target| Step::App {
                        target: target.clone(),
                    })
                    .collect(),
            };
            if let Some(plan) = Plan::compile(goal, &draft) {
                return Ok(Some(Journey::new(plan, settings, false, false)?));
            }
        }
        let mut constraint = "";
        let mut pieces = if mentions.len() >= 2 && !app_list(goal, &mentions) {
            flow::Guide::pieces(goal)
        } else {
            Vec::new()
        };
        let mut rejected = false;
        for round in 0..2 {
            let mut payload = json!({"goal":goal,"revision":round,"application_mentions":mentions,"constraint":constraint});
            let indexed = !pieces.is_empty() && (round > 0 || !spoken);
            if indexed {
                payload["pieces"] = numbered(&pieces);
            }
            constraint="上一份清单没有覆盖原文，核对全部对象、精确值和交付物，不能增加额外要求。需推导的结果用 work，保留每段对应的应用名和可预测的独立阶段。";
            let value = match self.reason(Role::Plan, settings, payload, spoken).await {
                Ok(v) => v,
                Err(e) if e.downcast_ref::<serde_json::Error>().is_some() => continue,
                Err(e) => return Err(e),
            };
            if value.get("work").is_some() {
                match checklist(
                    goal,
                    value,
                    if indexed { &pieces } else { &[] },
                    &mentions,
                    spoken,
                ) {
                    Ok(guide) => {
                        bridge::append_log(&format!(
                            "模型拆解了 {} 段原始要求 · 可按步回读 {} 段 · 其余看现场",
                            guide.len(),
                            guide.predictable()
                        ));
                        self.audit.lock().guide = guide;
                        return Ok(None);
                    }
                    Err(reason) => {
                        rejected = true;
                        bridge::append_log(reason);
                        constraint="上份清单未能逐段核实。切换应用时分段，完整保留原文和限制，按段独立判断操作和显示值。";
                        if round == 0 && pieces.is_empty() {
                            pieces = flow::Guide::retry_pieces(goal, &mentions);
                            if !pieces.is_empty() {
                                bridge::append_log("改用原话编号核对，保留原始文字和限制");
                            }
                        }
                    }
                }
                continue;
            }
            let Ok(draft) = serde_json::from_value::<Proposal>(value) else {
                continue;
            };
            if draft.steps.is_empty() {
                continue;
            }
            if let Some(plan) = Plan::compile(goal, &draft) {
                let mut j = Journey::new(plan, settings, false, true)?;
                j.recipe = Some(draft);
                return Ok(Some(j));
            }
        }
        self.audit.lock().rejected_checklist = rejected;
        bridge::append_log("清单无法完整核对，保留全部原话，按当前界面规划");
        Ok(None)
    }
}

#[cfg(test)]
mod checklist_tests {
    use super::*;

    #[test]
    fn label_the_original_instead_of_having_a_model_retype_a_failed_quote() {
        let names = ["Ember".into()];
        let goal = "检查 Ember 中的插图。请把「蓝色，细线」改成「略粗」，不要发布。";
        let retry = flow::Guide::retry_pieces(goal, &names);
        assert_eq!(numbered(&retry), json!([[1, goal]]));
        let proposal = json!({"work":[{"through":1,"app":"Ember","revision":true}]});
        let read = |v| checklist(goal, v, &retry, &names, false);
        let g = read(proposal.clone()).unwrap();
        assert_eq!(g.first().unwrap().part, goal.trim_end_matches('。'));
        assert!(g.review_edit("Ember"));
        assert_eq!(g.predictable(), 0);
        for (k, v) in [
            ("through", json!(0)),
            ("through", json!(2)),
            ("app", json!("Other")),
            ("part", json!("检查 Ember 中的插图")),
            ("press", json!("yes")),
        ] {
            let mut bad = proposal.clone();
            bad["work"][0][k] = v;
            assert!(read(bad).is_err());
        }
        assert!(read(json!({"steps":[{"kind":"app","target":"Ember"}]})).is_err());
        assert!(read(json!({"work":[], "steps":[]})).is_err());
        assert!(flow::Guide::retry_pieces(goal, &[]).is_empty());
        assert!(flow::Guide::retry_pieces(goal, &["Ember".into(), "Moss".into()]).is_empty());
        // A second app in an unquoted span must remain a separate stage.
        let both = "Read Ember, then go to Moss, leave it unchanged";
        let apps = ["Ember".into(), "Moss".into()];
        let p = flow::Guide::retry_pieces(both, &apps);
        assert_eq!(p.concat(), both);
        assert!(checklist(
            both,
            json!({"work":[{"through":3,"app":"Ember"}]}),
            &p,
            &apps,
            false
        )
        .is_err());
    }

    #[test]
    fn verbatim_qualifiers_cannot_retarget_a_stage_or_lose_their_limit() {
        let names = ["Harbor".into()];
        let goal = "Inspect Harbor, keep the left pane open without sorting";
        let original = json!({"work":[
            {"part":"Inspect Harbor","app":"Harbor","content":true},
            {"part":"keep the left pane open without sorting","app":"Harbor","display":"","buttons":false}
        ]});
        let read = |v| checklist(goal, v, &[], &names, false);
        let g = read(original.clone()).unwrap();
        assert_eq!(g.summary()[1]["app"], "");
        assert!(g.needs_text("Harbor"));
        for (k, v) in [
            ("part", json!("keep the left pane open")),
            ("app", json!("Grove")),
            ("buttons", json!(true)),
            ("display", json!("23")),
            ("through", json!(1)),
        ] {
            let mut bad = original.clone();
            bad["work"][1][k] = v;
            assert!(read(bad).is_err());
        }
    }

    #[test]
    fn an_unplanned_entry_is_not_an_invitation_to_replan_after_an_action() {
        let mut a = Audit::default();
        a.wait_for_entry();
        assert!(!a.can_repair_entry());
        a.rejected_checklist = true;
        assert!(a.can_repair_entry());
        assert!(!a.restrictions().can_repair_entry());
        a.scope_changed = true;
        assert!(!a.can_repair_entry());
        a.scope_changed = false;
        let active = crate::orchestrator::brain::tests::fixture(&[("AXStaticText", "Sun", "")]);
        a.visits.leave_reading(&active, "Harbor", &["Sun".into()]);
        assert!(!a.can_repair_entry());
        a.visits = Default::default();
        assert!(a.can_repair_entry());
        a.begin_feedback(doudive_kernel::Action::Enter);
        assert!(!a.can_repair_entry());
        a.wait_for_entry();
        a.rejected_checklist = true;
        assert!(!a.can_repair_entry());
    }
}
