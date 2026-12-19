//! A server may emit several question IDs for one uninterrupted local
//! utterance. Never hand its orphan last clauses to an open-ended planner.
use super::*;

pub(in crate::orchestrator) enum Decision {
    Forward,
    Reject,
    Verify(Repeated),
}

pub(in crate::orchestrator) struct Repeated {
    head: Vec<String>,
    tail: Sequence,
}

fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !"，。！？、,.!?：:;；".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn first(s: &str) -> Option<&str> {
    let s = s.trim();
    let s = prefix(s, &["请帮我", "请", "帮我", "please "]).unwrap_or(s);
    let s = prefix(s, &["先", "依次", "逐个", "按顺序", "first "])?;
    let name = prefix(
        s,
        &[
            "点击一下",
            "点一下",
            "点击",
            "点开",
            "点",
            "click on ",
            "click ",
        ],
    )?;
    let name = name
        .split(['，', ',', '。', '、', '；', ';'])
        .next()?
        .trim();
    (!name.is_empty()).then_some(name)
}

pub(in crate::orchestrator) fn classify(
    prefix_seen: &str,
    caption: &str,
    settings: &Settings,
) -> Decision {
    let s = caption.trim().to_ascii_lowercase();
    let leader = prefix_seen.trim().to_ascii_lowercase();
    let Some((at, link)) = [
        "然后点",
        "接着点",
        "再点",
        "最后点",
        "then click ",
        "finally click ",
    ]
    .into_iter()
    .filter_map(|link| s.find(link).map(|i| (i, link)))
    .min_by_key(|p| p.0) else {
        return Decision::Forward;
    };
    let before = s[..at].trim_end_matches(['，', ',', ' ', '。', '、', '；', ';']);
    let started = first(&leader);
    let same_head = !leader.is_empty() && clean(&s).starts_with(&clean(&leader));
    let leading_action = [
        "请",
        "帮",
        "把",
        "在",
        "打开",
        "用",
        "点击",
        "点",
        "先",
        "依次",
        "按顺序",
        "please ",
        "click ",
        "first ",
    ]
    .iter()
    .any(|prefix| before.starts_with(prefix));
    let orphan = !leading_action
        && before.chars().count() <= 6
        && !before.contains(['，', ',', '。', '、', '；', ';']);
    if !orphan && (started.is_none() || same_head) {
        return Decision::Forward;
    }
    // An initial portion of the same local utterance must have been
    // heard separately. Never splice two voice turns together.
    let Some(name) = started else {
        return Decision::Reject;
    };
    if !safe(name) || !orphan && first(&s).is_some() {
        return Decision::Reject;
    }
    let tail = if orphan {
        let suffix = &s[at..];
        if link.ends_with("click ") {
            suffix
                .trim_start_matches("then ")
                .trim_start_matches("finally ")
        } else {
            let Some(click) = suffix.find('点') else {
                return Decision::Reject;
            };
            &suffix[click..]
        }
    } else {
        &s
    };
    let Some(tail) = Sequence::read(tail, settings) else {
        return Decision::Reject;
    };
    Decision::Verify(Repeated {
        head: Sequence::read(&leader, settings)
            .map(|p| p.0)
            .unwrap_or_else(|| vec![name.into()]),
        tail,
    })
}

impl Repeated {
    pub(in crate::orchestrator) fn verified(
        &self,
        heard: &str,
        settings: &Settings,
    ) -> Option<Sequence> {
        let program = Sequence::read(heard, settings)?;
        // Both ends are independent evidence. Require two or more
        // matching trailing labels, in order. Never infer extra steps.
        if !program.0.starts_with(&self.head)
            || !program.0.ends_with(&self.tail.0)
            || program.0.len() != self.head.len() + self.tail.0.len()
        {
            return None;
        }
        Some(program)
    }
}

impl Execution {
    pub(in crate::orchestrator) async fn run_reheard(
        &self,
        program: Sequence,
        context: String,
        surface: focus::Surface,
    ) -> Result<()> {
        self.check()?;
        let settings = self.settings.read().clone();
        ensure!(
            Sequence::read(&context, &settings).is_some_and(|x| x.0 == program.0),
            "指令偏好已变"
        );
        self.bind_surface(Some(surface))?;
        self.require_surface().await?;
        let mut desktop = Desktop::start(self, &settings, 168);
        let opening = desktop
            .observe(desktop::readiness::Expectation {
                step: 1,
                visit: None,
                web_pid: None,
                previous: None,
                progress: None,
                preview: None,
                program: Some(&program),
                choices: false,
                scan: None,
                selected: None,
            })
            .await?
            .view;
        self.require_surface().await?;
        ensure!(self.ax.adopt(&opening.handles), "窗口已变化");
        ensure!(
            self.drive_sequence(&program, &mut desktop, opening, &context, &settings, None)
                .await?,
            "未找到第一步，请重新说一次"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragment_cannot_authorize_an_open_ended_task() {
        let cfg = Settings::default();
        let suffix = "岛，再点击应用页，再点击月报，再点击详情";
        for input in [
            suffix,
            "然后点击新闻",
            "报，再点击删除",
            "表，最后点确认",
            "tab, then click Next",
        ] {
            assert!(
                matches!(classify("", input, &cfg), Decision::Reject),
                "{input}"
            );
        }
        let lead = "请先点击日历，再点击向导";
        let Decision::Verify(guard) = classify(lead, suffix, &cfg) else {
            panic!()
        };
        assert!(guard
            .verified(
                "先点击日历，再点击向导，再点击应用页，再点击月报，再点击详情。",
                &cfg
            )
            .is_some());
        for bad in [
            "先点击日历，再点击向导，再点击用途，再点击应用页，再点击月报，再点击详情",
            "先点击日历，再点击向导，再点击月报，再点击应用页，再点击详情",
            "先点击日历，再点击向导，再点击应用页，再点击日报，再点击详情",
            "先点击入口，再点击向导，再点击应用页，再点击月报，再点击详情",
            "先点击日历，再点击栏目，再点击选项，再点击向导，再点击应用页，再点击月报，再点击详情",
            "先点击日历，别点击应用页，再点击月报，再点击详情",
            "先点击日历，再点击转账，再点击应用页，再点击月报，再点击详情",
        ] {
            assert!(guard.verified(bad, &cfg).is_none(), "{bad}");
        }
        for ok in [
            "请先点击日历，再点击月报",
            "打开聊天再点击新闻",
            "点击新的选项，再点击详情",
            "请进入项目，再点搜索",
            "First click File, then click Tools",
        ] {
            assert!(matches!(classify("", ok, &cfg), Decision::Forward), "{ok}");
        }
        assert!(matches!(
            classify("请先点击日历", "请先点击日历，再点击操作，再点击图表", &cfg),
            Decision::Forward
        ));
        assert!(matches!(
            classify(lead, "点击应用页，再点击月报，再点击详情", &cfg),
            Decision::Verify(_)
        ));
        assert!(matches!(
            classify("先点击日历", "先点击新的目标，再点击月报，再点击详情", &cfg),
            Decision::Reject
        ));
    }
}
