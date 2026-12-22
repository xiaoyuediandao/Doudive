//! One speculative, text-only plan during the quiet tail of a spoken
//! request. No actions or observations belong to this object. The normal
//! planner consumes the result only for its first identical request.
use super::*;
use doudive_ark::responses::{Role, Suggestion};
use serde_json::{json, Value};
use tokio::task::JoinSet;

pub(in crate::orchestrator) struct VoicePlan {
    scope: policy::ScopeKey,
    epoch: std::sync::Weak<()>,
    began: Instant,
    goal: String,
    request: JoinSet<(Value, Result<Suggestion>)>,
}

fn words(goal: &str) -> &str {
    // Only unquoted, non-entry requests may reach this path. Never
    // normalize a numeral, letter case, internal spacing or a qualifier.
    goal.trim().trim_end_matches('。')
}

fn matches_payload(draft: &Value, final_input: &Value) -> bool {
    let (Some(a), Some(b)) = (draft["goal"].as_str(), final_input["goal"].as_str()) else {
        return false;
    };
    if words(a) != words(b) || a.is_empty() {
        return false;
    }
    let mut check = draft.clone();
    check["goal"] = Value::String(b.to_owned());
    &check == final_input
}

impl VoicePlan {
    pub fn start(runtime: &DoudiveRuntime, goal: &str) -> Option<Self> {
        if !compound(goal)
            || goal.chars().count() > 320
            || policy::explicit_save(goal)
            || policy::sensitive(goal)
            || grounding::entry_requested(goal)
            || policy::urls(goal).is_none_or(|urls| !urls.is_empty())
            || goal.contains(['@', '/', '"', '“', '「', '《'])
            || runtime.has_fixture()
            || runtime.api_key.read().0.is_empty()
            || runtime.editing_command.load(Ordering::Acquire)
        {
            return None;
        }
        let settings = runtime.settings.read().clone();
        if !desktop::can_prepare(&settings)
            || !settings.parallel_speech
            || !policy::enabled(&settings, goal)
            || Plan::catalog(goal).is_some()
            || !matches!(search::Request::read(goal), Ok(None))
            || sequence::Sequence::read(goal, &settings).is_some()
        {
            return None;
        }
        let client = runtime.ark.read().clone();
        let scope = policy::ScopeKey::new(&settings);
        let epoch = client.credential_epoch();
        let mut request = JoinSet::new();
        let text = goal.to_owned();
        let began = Instant::now();
        let probe = runtime.diagnostic();
        measure!(
            probe,
            "voice_plan_start",
            chars = live::recognized_chars(goal)
        );
        request.spawn(async move {
            let mentions = tokio::task::spawn_blocking({
                let text = text.clone();
                move || flow::hints(&text)
            })
            .await
            .unwrap_or_default();
            let input =
                json!({"goal":text,"revision":0,"application_mentions":mentions,"constraint":""});
            let result = client
                .suggest(
                    Role::Plan,
                    settings.effective_action_model(),
                    settings.model_speed,
                    &input,
                )
                .await;
            (input, result)
        });
        Some(Self {
            scope,
            epoch,
            began,
            goal: words(goal).to_owned(),
            request,
        })
    }
    pub fn applies(&self, goal: &str) -> bool {
        self.goal == words(goal) && self.began.elapsed() < Duration::from_secs(3)
    }
    pub(super) async fn consume(
        mut self,
        job: &Execution,
        settings: &Settings,
        input: &Value,
    ) -> Option<Result<Suggestion>> {
        if !self.applies(input["goal"].as_str()?)
            || !settings.parallel_speech
            || !desktop::can_prepare(settings)
            || self.scope != policy::ScopeKey::new(settings)
            || !self.epoch.ptr_eq(&job.ark.read().credential_epoch())
            || input["revision"].as_u64() != Some(0)
        {
            return None;
        }
        let ahead = self.began.elapsed();
        let (sent, result) = self.request.join_next().await?.ok()?;
        if !matches_payload(&sent, input) {
            return None;
        }
        measure!(
            job.diagnostic(),
            "voice_plan_reused",
            lead_ms = ahead.as_millis(),
            ok = result.is_ok()
        );
        Some(result)
    }
}

/// Keep the model's text subject to the normal verbatim coverage check.
/// Only rearrange checklist boundaries. These stages have no input tools.
pub(super) fn stages(mut value: Value, goal: &str) -> Value {
    let Some(list) = value["work"].as_array_mut() else {
        return value;
    };
    // A follow-on stage sometimes repeats the app from the previous
    // stage even though it does not mention an application at all. It
    // must not justify a new launch or a predicted button sequence.
    let mut previous = None::<String>;
    for stage in list.iter_mut() {
        let app = stage["app"].as_str().unwrap_or("");
        let part = stage["part"].as_str().unwrap_or("");
        if !app.is_empty() && part.contains(app) {
            previous = Some(app.to_owned());
        } else if !app.is_empty()
            && previous.as_deref() == Some(app)
            && stage["buttons"].as_bool() == Some(false)
            && stage["display"].as_str() == Some("")
        {
            stage["app"] = json!("");
        } else {
            previous = None;
        }
    }
    if list.len() != 1
        || list[0]["app"].as_str().is_none()
        || list[0]["buttons"].as_bool() != Some(false)
        || list[0]["display"].as_str() != Some("")
        || list[0]["part"].as_str().map(words) != Some(words(goal))
        || list[0].as_object().is_none_or(|obj| obj.len() != 4)
        || goal.contains(['“', '”', '「', '」', '"', '\'', '《', '》', '@', '/'])
        || grounding::entry_requested(goal)
        || !live::spoken_outcome(goal)
    {
        return value;
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, c) in goal.char_indices() {
        if !"，。；,;".contains(c) {
            continue;
        }
        let next = i + c.len_utf8();
        let rest = goal[next..].trim_start();
        if ![
            "然后",
            "接着",
            "先按",
            "先找出",
            "再核对",
            "再比较",
            "如果",
            "预算",
            "请帮我",
            "你帮我",
            "再把",
            "再查",
            "最后",
            "找出",
            "筛出",
            "比较",
            "对比",
            "按价格",
            "按票价",
            "按时间",
            "按距离",
            "排序",
            "列出",
            "把结论",
            "把结果",
            "把搜索结果",
            "整理成",
            "要求",
            "我需要",
            "只看",
            "只要",
            "先不要",
            "不要",
            "不能",
            "then ",
            "finally ",
            "sort by ",
            "compare ",
        ]
        .iter()
        .any(|v| rest.starts_with(v))
        {
            continue;
        }
        if live::recognized_chars(&goal[start..next]) < 4 || live::recognized_chars(rest) < 3 {
            continue;
        }
        parts.push(&goal[start..next]);
        start = next;
    }
    parts.push(&goal[start..]);
    if (2..=12).contains(&parts.len()) {
        // An explicit application may only stay with its single
        // occurrence. Never infer a new app from a clause boundary.
        let app = list[0]["app"].as_str().unwrap_or_default();
        if !app.is_empty() && parts.iter().filter(|part| part.contains(app)).count() != 1 {
            return value;
        }
        *list = parts
            .into_iter()
            .map(|part| {
                let app = if part.contains(app) { app } else { "" };
                json!({"app":app,"buttons":false,"display":"","part":part})
            })
            .collect();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preparation_never_survives_qualifier_target_or_context_changes() {
        let initial = json!({"revision":0,"goal":"请打开地图，然后打开日历","application_mentions":["地图","日历"],"constraint":""});
        let mut end = initial.clone();
        end["goal"] = json!("请打开地图，然后打开日历。");
        assert!(matches_payload(&initial, &end));
        for change in [
            json!({"goal":"请打开地图，然后不要打开日历"}),
            json!({"goal":"请打开地图，然后打开日历，再打开备忘录"}),
            json!({"goal":"请打开日历，然后打开地图"}),
            json!({"application_mentions":["日历"]}),
            json!({"revision":1}),
            json!({"constraint":"重新核对"}),
        ] {
            let mut other = end.clone();
            other
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            assert!(!matches_payload(&initial, &other));
        }
    }
}

#[cfg(test)]
mod checklist_tests {
    use super::*;
    fn stage(text: &str, app: &str) -> Value {
        json!({"part":text,"app":app,"display":"","buttons":false})
    }
    #[test]
    fn a_final_stop_can_be_absent_but_a_budget_cannot() {
        let goal="我打算周六出差，你帮我打开浏览器找出三家酒店，预算是每晚600元，先按距离排好，最后列出名称和价格，先不要下单。";
        let draft = json!({"work":[stage(words(goal),"浏览器")]});
        let checklist = stages(draft, goal);
        assert_eq!(checklist["work"][1]["app"], "浏览器");
        assert_eq!(checklist["work"][0]["app"], "");
        assert_eq!(flow::Guide::read(checklist, goal).unwrap().len(), 6);
        let no_budget = words(goal).replace("预算是每晚600元，", "");
        let result = stages(json!({"work":[stage(&no_budget,"浏览器")]}), goal);
        assert!(flow::Guide::read(result, goal).is_none());
    }

    #[test]
    fn fallback_checklist_cannot_omit_reorder_or_invent_user_qualifiers() {
        let goal =
            "请帮我找出三家酒店，要求每晚不能超过600元，按价格排序，最后列出距离，先不要下单。";
        let one = json!({"work":[stage(goal,"")]});
        let result = stages(one, goal);
        let all = result["work"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["part"].as_str().unwrap())
            .collect::<String>();
        assert_eq!(all, goal);
        assert_eq!(flow::Guide::read(result, goal).unwrap().len(), 5);
        for altered in [
            goal.replace("600", "900"),
            goal.replace("不要", "立即"),
            goal.replace("列出距离", ""),
        ] {
            let altered = json!({"work":[stage(&altered,"")]});
            assert!(flow::Guide::read(stages(altered, goal), goal).is_none());
        }
        let quoted = "打开备忘录，输入“找出三家酒店，按价格排序，先不要下单”。";
        let one = json!({"work":[stage(quoted,"")]});
        assert_eq!(stages(one.clone(), quoted), one);
    }
    #[test]
    fn repeated_app_on_a_follow_up_can_only_be_removed_without_a_button_or_display() {
        let goal = "打开日历，然后打开计算器，最后留在屏幕上。";
        let work = json!({"work":[stage("打开日历","日历"),stage("然后打开计算器","计算器"),stage("最后留在屏幕上","计算器")]});
        let result = stages(work.clone(), goal);
        assert_eq!(result["work"][2]["app"], "");
        assert_eq!(flow::Guide::read(result, goal).unwrap().len(), 3);
        for (key, value) in [
            ("buttons", json!(true)),
            ("display", json!("540")),
            ("app", json!("地图")),
        ] {
            let mut changed = work.clone();
            changed["work"][2][key] = value;
            assert!(flow::Guide::read(stages(changed, goal), goal).is_none());
        }
    }
    #[test]
    fn ordered_polite_launch_sequence_requires_all_targets() {
        let goal = "请你先打开日历，然后打开地图，最后帮我打开计算器。";
        let apps = vec!["日历".to_owned(), "地图".to_owned(), "计算器".to_owned()];
        assert!(planner::app_list(goal, &apps));
        assert!(!planner::app_list(goal, &apps[..2]));
        assert!(!planner::app_list(
            "请你先打开日历，然后别打开地图，最后帮我打开计算器。",
            &apps
        ));
        assert!(compound("找出三款最便宜的咖啡豆"));
    }
}
