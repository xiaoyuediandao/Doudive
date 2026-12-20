//! Data from a prior observation is never a tool call or a new goal. A
//! second, stateless judgment has to agree with the proposed input. Keep
//! the user's original text throughout execution, cancellation and review.
use super::*;
type Checked<T> = std::result::Result<T, &'static str>;
pub(super) enum Outcome {
    Started,
    Ineligible,
    Rejected(&'static str),
}

pub(super) struct Handoff {
    stage: flow::Stage,
    row: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    reference: String,
    value: String,
    display: String,
}

fn integer(v: &str) -> bool {
    (1..=3).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())
}

impl Advice {
    pub(in crate::orchestrator::brain) fn link(
        &mut self,
        stage: Option<flow::Stage>,
        row: Option<String>,
    ) {
        self.handoff = stage.zip(row).and_then(|(mut stage, row)| {
            if !flow::safe_display(&row)
                || row.split_whitespace().filter(|v| integer(v)).count() != 1
                || !policy::positive(&stage.part)
                || forms::matching::restricted_data(&stage.part)
                || forms::matching::sensitive(&row)
            {
                return None;
            }
            if stage.app.is_empty() {
                let names = flow::hints(&stage.part);
                let [name] = &names[..] else { return None };
                stage.app = name.clone();
            }
            Some(Handoff { stage, row })
        });
        if self.handoff.is_some() {
            bridge::append_log("已绑定前一窗口的记录，等待核对后续控件");
        } else {
            bridge::append_log("结果不能直接代入相邻步骤，保留原始回执供模型判断");
        }
    }
}

impl Handoff {
    // Replace only a single digit-free referent in an ephemeral copy.
    // Require equality of complete tokens, every digit in order, and an
    // independently predicted terminal value. No evaluation of expressions.
    fn validate(&self, binding: Binding, plan: Proposal, buttons: &[&str]) -> Checked<Proposal> {
        let Binding {
            reference,
            value,
            display,
        } = binding;
        let part = &self.stage.part;
        if !integer(&value) || self.row.split_whitespace().filter(|w| *w == value).count() != 1 {
            return Err("数据来源不匹配，需要上一窗口原文中唯一独立的完整数值");
        }
        if !(2..=48).contains(&reference.chars().count())
            || !flow::safe_display(&reference)
            || !flow::safe_display(&display)
            || !digits(&reference).is_empty()
            || reference.contains(&self.stage.app)
            || reference.contains(['。', '，', ',', ';', '；', '\n'])
            || part.matches(&reference).count() != 1
        {
            return Err("引用应逐字覆盖完整指代及修饰语，不得含应用名、数值或其他要求");
        }
        let (left, right) = part.split_once(&reference).ok_or("引用不在原文中")?;
        if left.ends_with(|c: char| c.is_ascii_digit())
            || right.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err("数值与相邻文字存在歧义，不能拼接数字");
        }
        let stage = flow::Stage {
            part: format!("{left}{value}{right}"),
            app: self.stage.app.clone(),
            display,
            buttons: true,
            content: false,
            revision: false,
        };
        // A reference can describe a confirmed value. Do not relax
        // the prohibition on actual confirmation actions or sensitive data.
        if forms::matching::restricted_data(part) || forms::matching::sensitive(&stage.part) {
            return Err("引用不完整或涉及受限操作，禁止代为确认或附加操作");
        }
        let plan = plan.candidate(&stage.part, buttons)?;
        plan.check_steps(&stage, buttons)?;
        Ok(plan)
    }
    fn decision(&self, binding: Value, panel: Value, choices: &[&str]) -> Checked<Proposal> {
        let data = serde_json::from_value::<Binding>(binding)
            .map_err(|_| "没有获得可核对的完整指代、来源值和独立预测")?;
        let keys = Proposal::from_model(panel)?;
        self.validate(data, keys, choices)
    }
    pub(super) async fn plan(
        self,
        job: &Execution,
        scene: &desktop::Scene,
        settings: &Settings,
        spoken: bool,
        remaining: usize,
    ) -> Result<Outcome> {
        let Some(s) = scene.controls.as_ref() else {
            return Ok(Outcome::Ineligible);
        };
        if !desktop::names_app(s, &self.stage.app)
            || !s
                .elements
                .iter()
                .any(|e| e.role == "AXStaticText" && !e.occluded)
            || s.elements.iter().any(|e| e.value == "[secure]")
        {
            return Ok(Outcome::Ineligible);
        }
        let choices = names(s);
        if choices.len() > 40 || !(0..=9).all(|n| choices.contains(&n.to_string().as_str())) {
            bridge::append_log("当前面板缺少一组唯一且完整的数字按键，按现场逐步判断");
            return Ok(Outcome::Ineligible);
        }
        let response = |r: Result<Value>| match r {
            Err(e) if e.is::<serde_json::Error>() => Ok(Value::Null),
            other => other,
        };
        // At most one repair round. Only the local failure class is
        // shared. Never give either judge the other judge's answer.
        let mut issue = "";
        for _ in 0..2 {
            let mut data = json!({"goal":self.stage.part,"observed":self.row,"correction":issue});
            let binding = job.reason(Role::Bind, settings, data.clone(), spoken);
            data["buttons"] = json!(choices);
            let panel = job.reason(Role::Panel, settings, data, spoken);
            let (binding, panel) = tokio::join!(binding, panel);
            job.check()?;
            job.require_surface().await?;
            let (binding, panel) = (response(binding)?, response(panel)?);
            if [&binding, &panel]
                .iter()
                .all(|v| v.as_object().is_some_and(|o| o.is_empty()))
            {
                return Ok(Outcome::Ineligible);
            }
            let plan = match self.decision(binding, panel, &choices) {
                Ok(p) => p,
                Err(reason) => {
                    issue = reason;
                    bridge::append_log(&format!("跨窗口计划未执行 · {reason}"));
                    continue;
                }
            };
            let count = plan.keys.len();
            if count >= remaining
                || !job
                    .audit
                    .lock()
                    .start_batch(plan, self.stage.part, scene, settings)
            {
                return Ok(Outcome::Rejected("剩余步骤或当前窗口不足以持续回读"));
            }
            bridge::append_log(&format!(
                "已核对上一窗口的整项数值和当前面板，逐步验证 {count} 个按键"
            ));
            return Ok(Outcome::Started);
        }
        Ok(Outcome::Rejected(issue))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEYS: &[&str] = &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "合", "出"];
    fn handoff(row: &str) -> Handoff {
        Handoff {
            stage: flow::Stage {
                part: "用仪表将刚才的读数与 9 合并".into(),
                app: "仪表".into(),
                display: String::new(),
                buttons: false,
                content: false,
                revision: false,
            },
            row: row.to_owned(),
        }
    }
    fn binding() -> Binding {
        Binding {
            reference: "刚才的读数".into(),
            value: "32".into(),
            display: "41".into(),
        }
    }
    fn proposal() -> Proposal {
        Proposal {
            keys: ["3", "2", "合", "9", "出"].map(String::from).to_vec(),
            after: ["3", "32", "32+", "32+9", "41"].map(String::from).to_vec(),
            expected: "41".into(),
        }
    }
    #[test]
    fn an_unverified_or_ambiguous_reference_has_no_executable_plan() {
        let h = handoff("档位 32");
        let err = h.decision(json!({}), json!({}), KEYS).err().unwrap();
        assert!(err.contains("指代"));
        let issue = h
            .validate(binding(), proposal(), &KEYS[..10])
            .err()
            .unwrap();
        assert!(issue.contains("按钮名称") && !issue.contains("32"));
        let mut a = Advice::default();
        a.link(Some(h.stage.clone()), Some("第 9 页 共 32 页".into()));
        assert!(a.handoff.is_none());
        a.link(Some(h.stage), Some("剩余 32".into()));
        assert!(a.handoff.is_some());
    }
    #[test]
    fn a_confirmed_measurement_is_data_and_never_authorizes_confirmation() {
        let mut h = handoff("Q18 可用 32 cm");
        h.stage.part = "在仪表把已确认的读数与 9 合并".into();
        let read = || Binding {
            reference: "已确认的读数".into(),
            ..binding()
        };
        assert!(h.validate(read(), proposal(), KEYS).is_ok());
        h.stage.part.push_str("并确认");
        assert!(h.validate(read(), proposal(), KEYS).is_err());
        h.stage.part = "在仪表把已确认的付款金额与 9 合并".into();
        let pay = Binding {
            reference: "已确认的付款金额".into(),
            ..binding()
        };
        assert!(h.validate(pay, proposal(), KEYS).is_err());
        assert!(forms::matching::sensitive("确认"));
    }
    #[test]
    fn a_result_requires_a_whole_unique_token_in_the_corroborated_record() {
        let h = handoff("Q18 可用 32 cm");
        assert!(h.validate(binding(), proposal(), KEYS).is_ok());
        assert_eq!(h.stage.part, "用仪表将刚才的读数与 9 合并");
        for s in [
            "Q32 可用 7 cm",
            "32.0 cm",
            "-32 cm",
            "132 cm",
            "旧 32 新 32",
            "3 2 cm",
            "32cm",
            "已占用 3200",
        ] {
            assert!(
                handoff(s).validate(binding(), proposal(), KEYS).is_err(),
                "{s}"
            );
        }
    }
    #[test]
    fn an_untrusted_reference_cannot_rewrite_the_task_or_skip_a_key() {
        let h = handoff("Q18 可用 32 cm");
        for reference in ["读", "以前的读数", "仪表将刚才的读数", "刚才的读数与 9", ""]
        {
            let mut b = binding();
            b.reference = reference.into();
            assert!(h.validate(b, proposal(), KEYS).is_err(), "{reference}");
        }
        let mut b = binding();
        b.display = "42".into();
        assert!(h.validate(b, proposal(), KEYS).is_err());
        let mut p = proposal();
        p.keys.swap(0, 1);
        assert!(h.validate(binding(), p, KEYS).is_err());
        assert!(h.validate(binding(), proposal(), &KEYS[0..10]).is_err());
    }
}
