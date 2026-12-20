//! An activation gap is not an image of a usable desktop. The planner
//! can select a starting application already named by the user. It gets
//! no pixels, handles, arbitrary launch arguments or installed-app list.
use super::*;
use doudive_ark::responses::Role;
use serde_json::{json, Value};

// The user can ask to work *in* a program and later prohibit a
// particular action. This can nominate one app for a separate read of
// the full request, never a shortcut. Keep mention/quote boundaries
// and the first-stage binding independent of the model's answer.
fn entry_hint<'a>(lead: &str, apps: &'a [String], first: Option<&flow::Stage>) -> Option<&'a str> {
    if !policy::positive(lead) || forms::matching::restricted_data(lead) {
        return None;
    }
    let mut named = apps.iter().filter(|name| lead.contains(name.as_str()));
    let name = named.next()?;
    if named.next().is_some() {
        return None;
    }
    let (start, end) = lead.split_once(name)?;
    // A separately grounded first stage can nominate an app even for
    // unfamiliar phrasing. It still cannot authorize a switch on its own.
    let nominated = first.is_some_and(|s| {
        s.app == *name && s.part.trim().starts_with(lead.trim()) && s.part.trim() != name
    });
    if end.starts_with(|c: char| c.is_ascii_alphanumeric() || "_-./".contains(c))
        || start.contains(['“', '「', '"', '《', '`'])
        || !nominated && planner::launch_prefix(start, true) != Some(true)
    {
        return None;
    }
    Some(name)
}

fn candidates(goal: &str, first: Option<&flow::Stage>, names: Vec<String>) -> Vec<String> {
    if !policy::unconditional(&goal.to_ascii_lowercase()) || forms::matching::private_context(goal)
    {
        return vec![];
    }
    let part = first.map_or(goal, |s| s.part.as_str());
    let apps = names
        .into_iter()
        .filter(|name| {
            planner::app_name(name)
                && goal.contains(name)
                && part.contains(name)
                && first.is_none_or(|s| s.app.is_empty() || s.app == *name)
        })
        .collect::<Vec<_>>();
    if !policy::positive(goal) {
        // A limitation can refer to another action or withdraw this one.
        // The first clause can only nominate a candidate. A separate
        // model decision on the COMPLETE request is still mandatory.
        let Some((lead, rest)) = goal.split_once(['，', '。', '；', ';', ',', '！', '!', '\n'])
        else {
            return vec![];
        };
        let Some(name) = entry_hint(lead, &apps, first) else {
            return vec![];
        };
        if rest.to_lowercase().contains(&name.to_lowercase()) {
            return vec![];
        }
        return vec![name.to_owned()];
    }
    // Checking a state and approving an action can share the same
    // vocabulary. This list only nominates an application, never a button.
    // For a restricted request do not give the model unrelated choices.
    if forms::matching::sensitive(goal) {
        let Some(first) = first.filter(|w| !w.app.is_empty()) else {
            return vec![];
        };
        let Some(name) = entry_hint(&first.part, &apps, Some(first)) else {
            return vec![];
        };
        return vec![name.to_owned()];
    }
    apps
}

fn shortcut(goal: &str, first: Option<flow::Stage>, apps: &[String]) -> Option<String> {
    if !policy::positive(goal) || forms::matching::sensitive(goal) {
        return None;
    }
    first
        .filter(|s| s.requests_open() && apps.contains(&s.app))
        .or_else(|| flow::Stage::explicit(goal, apps))
        .map(|s| s.app)
}

fn selection(reply: &Value, apps: &[String]) -> Option<String> {
    let answer = reply.as_object()?;
    if answer.len() != 1 {
        return None;
    }
    let id = usize::try_from(answer.get("id")?.as_u64()?).ok()?;
    apps.get(id.checked_sub(1)?).cloned()
}

impl Execution {
    pub(in crate::orchestrator) async fn initial_app(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Option<String>> {
        if self.private.load(Ordering::Acquire)
            || !self.scope.unrestricted()
            || self.controller.lock().limited()
            || self.voice_origin.is_some()
            || !settings.enable_ax_tree
            || settings.operating_mode != OperatingMode::Live
            || self.active_task.lock().surface.is_some()
        {
            return Ok(None);
        }
        let first = {
            let mut audit = self.audit.lock();
            if !audit.may_enter(self.resumed.is_some()) {
                return Ok(None);
            }
            audit.wait_for_entry();
            audit.guide.first().cloned()
        };
        let apps = candidates(goal, first.as_ref(), flow::hints(goal));
        if apps.is_empty() {
            bridge::append_log("首个应用候选未通过范围或身份检查，未发出切换");
            return Ok(None);
        }
        if let Some(name) = shortcut(goal, first, &apps) {
            return Ok(Some(name));
        }
        let numbered = apps
            .iter()
            .enumerate()
            .map(|(i, name)| json!({"id":i+1,"app":name}))
            .collect::<Vec<_>>();
        let request = json!({"goal":goal, "applications":numbered});
        let answer = self
            .reason(Role::InitialApp, settings, request, spoken)
            .await;
        self.check()?;
        match answer {
            Ok(reply) => {
                let app = selection(&reply, &apps);
                if app.is_none() {
                    bridge::append_log(if reply == json!({"id":0}) {
                        "模型未确认可以切到首个应用，未发出切换"
                    } else {
                        "首个应用的回复没有有效编号，未发出切换"
                    });
                }
                Ok(app)
            }
            Err(e) if e.is::<serde_json::Error>() => {
                bridge::append_log("首个应用的回复格式异常，未发出切换");
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_window_only_allows_a_number_from_the_original_first_stage() {
        let first = flow::Stage {
            part: "在 Ember 里找到蓝色样张".into(),
            app: "Ember".into(),
            display: String::new(),
            buttons: false,
            content: true,
            revision: false,
        };
        let goal = "在 Ember 里找到蓝色样张，再用 Aspen 查看编号";
        let names = vec!["Aspen".into(), "Ember".into(), "Unrelated".into()];
        let allowed = candidates(goal, Some(&first), names);
        assert_eq!(allowed, ["Ember"]);
        assert_eq!(
            selection(&json!({"id":1}), &allowed).as_deref(),
            Some("Ember")
        );
        for bad in [
            json!({"id":0}),
            json!({"id":2}),
            json!({"id":-1}),
            json!({"id":"1"}),
            json!({"id":1,"click":[100,200]}),
            json!({"app":"Ember"}),
            json!(true),
            Value::Null,
        ] {
            assert_eq!(selection(&bad, &allowed), None);
        }
    }

    #[test]
    fn a_later_limit_never_authorizes_a_prefix_on_its_own() {
        for request in [
            "先打开 Aspen 看看图层，不要改变顺序。再去 Ember 看图例",
            "Open Aspen, do not edit the layout, then view Ember",
        ] {
            let apps = candidates(request, None, vec!["Ember".into(), "Aspen".into()]);
            assert_eq!(apps, ["Aspen"]);
            let lead = flow::Stage::explicit("Open Aspen", &apps);
            assert!(lead.is_some());
            assert_eq!(shortcut(request, lead, &apps), None);
        }
    }

    #[test]
    fn work_in_a_program_with_a_later_limit_still_needs_full_review() {
        let names = vec!["Ember".into(), "Aspen".into()];
        for goal in [
            "请在 Ember 中检查每一行，不要排序",
            "用 Ember 浏览刚才的清单，别点击里面的链接",
            "In Ember, review the selected items without changing the view",
            "Use Ember to compare the labels, do not open Aspen",
        ] {
            let apps = candidates(goal, None, names.clone());
            assert_eq!(apps, ["Ember"], "{goal}");
            assert_eq!(shortcut(goal, None, &apps), None);
        }
        for goal in [
            "在 Ember 或 Aspen 里面看，别点按钮",
            "我在 Ember 里看到一行文字，不要执行",
            "在 Ember 里不要检查，再读这条消息",
            "把「在 Ember 中核对」写下来，别打开应用",
            "Use Ember.zip, do not change anything",
            "Use Ember, don't use EMBER after all",
            "在 Ember 里检查，算了",
        ] {
            assert!(candidates(goal, None, names.clone()).is_empty(), "{goal}");
        }
    }

    #[test]
    fn a_bound_leading_phrase_still_needs_a_separate_decision() {
        let first = flow::Stage {
            part: "把颜色交给 Canvas 来预览".to_owned(),
            app: "Canvas".to_owned(),
            display: String::new(),
            buttons: false,
            content: true,
            revision: false,
        };
        let goal = format!("{}，然后去 Paper 确定名称，别提交", first.part);
        let apps = vec!["Canvas".into(), "Paper".into()];
        assert!(candidates(&goal, None, apps.clone()).is_empty());
        let a = candidates(&goal, Some(&first), apps.clone());
        assert_eq!(a, ["Canvas"]);
        assert_eq!(shortcut(&goal, Some(first.clone()), &a), None);
        let sensitive = goal.replace("确定名称", "查看密码");
        assert!(candidates(&sensitive, Some(&first), apps).is_empty());
    }

    #[test]
    fn a_request_to_check_a_state_is_not_permission_to_confirm_an_action() {
        let goal = "请到 Alpine 确认当前视图，然后用 Forest 查阅目录";
        let plan = flow::Guide::read(
            json!({"work":[
                {"app":"Alpine","part":"请到 Alpine 确认当前视图"},
                {"app":"Forest","part":"然后用 Forest 查阅目录","content":true}
            ]}),
            goal,
        )
        .unwrap();
        let names = vec!["Alpine".into(), "Forest".into()];
        let first = plan.first().unwrap();
        let possible = candidates(goal, Some(first), names.clone());
        assert_eq!(possible, ["Alpine"]);
        assert!(forms::matching::sensitive(goal));
        assert!(shortcut(goal, Some(first.clone()), &possible).is_none());
        assert!(candidates(goal, None, names.clone()).is_empty());
        assert!(candidates(
            &goal.replace("目录", "登录密码"),
            Some(first),
            names.clone()
        )
        .is_empty());
        assert!(candidates(
            &goal.replace("当前视图", "当前视图，如果出现提示"),
            Some(first),
            names.clone()
        )
        .is_empty());
        let mut changed = first.clone();
        changed.part = "在 Alpine 确认提交更改".into();
        assert!(candidates(&changed.part, Some(&changed), names).is_empty());
    }
    #[test]
    fn no_window_never_promotes_an_unnamed_conditional_or_restricted_target() {
        for goal in [
            "看看这个表格",
            "如果看见表格，打开 Aspen",
            "不要打开 Aspen",
            "不要打开 Aspen，先看这张表",
            "打开 Aspen，还是算了，不用做了",
            "打开 Aspen，如果没有弹窗的话",
            "打开 Aspen，别打开 Aspen",
            "Open Aspen, don't edit it unless asked",
            "Open Aspen, do not open ASPEN",
            "打开 Aspen，不用填写验证码",
            "请启动 Terminal",
        ] {
            assert!(candidates(goal, None, vec!["Aspen".into(), "Terminal".into()]).is_empty());
        }
        assert!(candidates("找到三月的记录", None, vec![]).is_empty());
    }
}
