//! A proposal has outcome names, never executable arguments. Compile it
//! against the original instruction. Unbound steps invalidate the entire
//! shortcut and no partial plan has permission to run.
use super::policy::{any, explicit_save, output_requested, positive, urls};
use super::*;
use doudive_ark::responses::Role;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub steps: Vec<Step>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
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
fn title_in(goal: &str, label: &str) -> bool {
    !label.trim().is_empty()
        && label.trim() == label
        && label.chars().count() <= 78
        && !label.chars().any(char::is_control)
        && goal.contains(label)
}
// A planner may append a common noun to each member of a coordinated
// list. The name must still occur literally in the user's words, and an
// inferred root still needs confirmation before any request.
fn site_name<'a>(goal: &str, label: &'a str) -> Option<&'a str> {
    if title_in(goal, label) {
        return Some(label);
    }
    [
        "官方网站",
        "官网",
        "网站",
        " official website",
        " official site",
    ]
    .into_iter()
    .find_map(|ending| label.strip_suffix(ending).map(str::trim_end))
    .filter(|name| title_in(goal, name))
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
/// A list-only launch request must be covered in full, in order. Do not
/// infer a different bundle name from an alias supplied by the planner.
fn app_list(goal: &str, apps: &[String]) -> bool {
    if apps.is_empty() || apps.len() > 8 || !positive(goal) {
        return false;
    }
    let mut rest = goal.trim().to_ascii_lowercase();
    for app in apps {
        let needle = app.to_ascii_lowercase();
        let Some((prefix, tail)) = rest.split_once(&needle) else {
            return false;
        };
        let mut left = normalize_words(prefix);
        let mut verb = false;
        while !left.is_empty() {
            let Some(prefix) = [
                "麻烦",
                "请",
                "帮我",
                "给我",
                "先",
                "依次",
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
                "switchto",
                "launch",
                "open",
                "切换到",
                "启动",
                "打开",
            ]
            .into_iter()
            .find(|word| left.starts_with(word)) else {
                return false;
            };
            verb |= matches!(
                prefix,
                "switchto" | "launch" | "open" | "切换到" | "启动" | "打开"
            );
            left.drain(..prefix.len());
        }
        if !(verb || (unordered(goal) && apps.first() != Some(app))) || !app_name(app) {
            return false;
        }
        rest = tail.to_owned();
    }
    matches!(
        normalize_words(&rest).as_str(),
        "" | "吧" | "就好" | "即可" | "please" | "." | "任意顺序" | "inanyorder" | "inanyorder."
    )
}

fn unordered(goal: &str) -> bool {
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
    /// A known catalog only supplies resources. It does not own a loop,
    /// retry counter, provider call, cancellation path or file writer.
    pub(in crate::orchestrator) fn catalog(goal: &str) -> Option<Self> {
        let catalog = briefing::Brief::read(goal)?;
        if catalog.save && !explicit_save(goal) {
            return None;
        }
        let mut plan = Self {
            browser: catalog.browser.clone(),
            ..Default::default()
        };
        for source in catalog.sources() {
            plan.visit(
                Page {
                    label: format!("{} · {}", source.vendor.name(), source.topic.label()),
                    address: source.address.to_owned(),
                    original: Some(source),
                },
                true,
                catalog.visit,
            );
        }
        plan.finish_reading(catalog.save);
        Some(plan)
    }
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
        let mut plan = Self::default();
        let t = goal.to_ascii_lowercase();
        let urls = urls(goal)?;
        let mut apps = vec![];
        let mut next_label = 0;
        let mut web = Vec::new();
        let mut read = None;
        let mut after = None;
        let mut answer = false;
        let mut save = false;
        let mut seen = Vec::new();
        for step in &draft.steps {
            if save || (answer && !matches!(step, Step::Save {})) {
                return None;
            }
            let check = match step {
                Step::Read { target, url } | Step::Visit { target, url } => {
                    let target = site_name(goal, target)?;
                    let extract = matches!(step, Step::Read { .. });
                    if read.is_some_and(|prior| prior != extract) || !positive(goal) {
                        return None;
                    }
                    let page = policy::explicit_page(url)?;
                    if urls.is_empty() {
                        if !any(
                            &t,
                            &["官网", "官方网站", "official site", "official website"],
                        ) || !policy::named_root(&page, target)
                            || web.contains(&page.address)
                            || web.len() >= 8
                        {
                            return None;
                        }
                        let pos = goal[next_label..].find(target)?;
                        next_label += pos + target.len();
                        plan.proposed_hosts.push(page.label.clone());
                    } else if urls.get(web.len()) != Some(&page) || !goal.contains(url) {
                        return None;
                    }
                    web.push(page.address.clone());
                    read = Some(extract);
                    plan.visit(page, extract, true);
                    continue;
                }
                Step::App { target } => {
                    if !title_in(goal, target) || !app_name(target) {
                        return None;
                    }
                    apps.push(target.clone());
                    Signal::App(target.clone())
                }
                Step::Visible { target } if title_in(goal, target) => {
                    Signal::Visible(target.clone())
                }
                Step::Press { target }
                    if title_in(goal, target)
                        && any(&t, &["点击", "按下", "点开", "点一下", "click ", "press "]) =>
                {
                    Signal::Press(target.clone())
                }
                Step::Field { target, value }
                    if title_in(goal, target) && title_in(goal, value) && target != value =>
                {
                    Signal::Field(target.clone(), value.clone())
                }
                Step::Answer {} if read == Some(true) => {
                    answer = true;
                    continue;
                }
                Step::Save {} if answer && explicit_save(goal) => {
                    save = true;
                    continue;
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
        if web.len() != urls.len() + plan.proposed_hosts.len() || save != output_requested(goal) {
            return None;
        }
        if !web.is_empty() {
            if !seen.is_empty()
                || answer != read?
                || !any(
                    &t,
                    &[
                        "打开", "查阅", "查看", "阅读", "浏览", "访问", "对比", "比较", "open ",
                        "visit ", "read ", "compare ",
                    ],
                )
                || any(
                    &t,
                    &[
                        "输入", "提交", "点击", "付款", "复制", "粘贴", "表单", "登录", "上传",
                        "转发", "发送", "编辑", "删除", "click ", "type ", "submit ", "upload ",
                        "send ", "edit ",
                    ],
                )
                || (!answer
                    && (grounding::wants_reply(goal)
                        || any(
                            &t,
                            &[
                                "对比",
                                "总结",
                                "提取",
                                "比较",
                                "整理",
                                "汇总",
                                "compare ",
                                "summarize ",
                            ],
                        )))
            {
                return None;
            }
            plan.browser = research::requested_browser(goal, "")?;
            if unordered(goal) {
                for step in &mut plan.steps {
                    if matches!(step.criterion, Goal::Visit(_)) {
                        step.after.clear();
                    }
                }
            }
            if answer {
                plan.finish_reading(save);
            }
        } else if apps.len() == seen.len() {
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
        } else if seen.len() < 2 || !positive(goal) || !urls.is_empty() {
            return None;
        }
        (!plan.steps.is_empty()).then_some(plan)
    }
}

impl Execution {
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
            Role::Repair => 2,
            Role::Compose => 3,
            Role::Review => 4,
            Role::Rank => 5,
        };
        measure!(probe, "strategy_start", kind = kind, voice = spoken);
        let result = client
            .suggest(role, &settings.active_model, settings.model_speed, &payload)
            .await;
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
        Ok(result?.data)
    }

    pub(super) async fn propose(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Option<Journey>> {
        if let Some(plan) = Plan::catalog(goal) {
            return Ok(Some(Journey::new(plan, settings, false, false)?));
        }
        if !compound(goal)
            || policy::sensitive(goal)
            || sequence::Sequence::read(goal, settings).is_some()
        {
            return Ok(None);
        }
        let cached = self.skills.lock().lookup(goal);
        if let Some(plan) = cached.and_then(|d| Plan::compile(goal, &d)) {
            return Ok(Some(Journey::new(plan, settings, true, false)?));
        }
        bridge::set_status(PillStatusCode::Thinking, "拆解目标");
        for round in 0..2 {
            let payload = json!({"goal":goal,"revision":round,"constraint":if round==1 {"上一份清单没有覆盖原文，核对全部对象、精确值和交付物，不能增加额外要求。"}else{""}});
            let value = match self.reason(Role::Plan, settings, payload, spoken).await {
                Ok(v) => v,
                Err(e) if e.downcast_ref::<serde_json::Error>().is_some() => continue,
                Err(e) => return Err(e),
            };
            let Ok(draft) = serde_json::from_value::<Proposal>(value) else {
                continue;
            };
            if draft.steps.is_empty() {
                break;
            }
            if let Some(plan) = Plan::compile(goal, &draft) {
                let cacheable = plan.proposed_hosts.is_empty();
                let mut j = Journey::new(plan, settings, false, true)?;
                j.recipe = cacheable.then_some(draft);
                return Ok(Some(j));
            }
        }
        Ok(None)
    }
}
