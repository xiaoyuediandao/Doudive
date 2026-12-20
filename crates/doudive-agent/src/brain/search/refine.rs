//! A broad search can discover better terminology as it reads. Rebuild
//! only the unfinished suffix, re-accept every earlier receipt by index, and
//! use the original request to authorize all follow-up queries.
use super::*;

impl Journey {
    pub(crate) fn research_ready(&self) -> bool {
        self.agenda.ready().any(|i| {
            matches!(
                self.plan.steps[i].criterion,
                Goal::Describe {
                    format: report::Format::Research,
                    ..
                }
            )
        })
    }
    fn remaining_research(&self, settings: &Settings) -> usize {
        settings.max_steps_per_turn.saturating_sub(
            self.plan.effects()
                + self
                    .agenda
                    .entries()
                    .filter_map(|(_, _, p)| match p {
                        Some(Proof::Read(e)) => Some(e.survey.actions()),
                        _ => None,
                    })
                    .sum::<usize>(),
        )
    }
    fn rebuild_sources(&mut self, plan: Plan, exclude: Option<usize>) -> Result<()> {
        ensure!(
            self.research_ready()
                && plan.browser == self.plan.browser
                && plan.saves() == self.plan.saves()
                && self.agenda.unverified_effect().is_none(),
            "检索范围或交付要求改变"
        );
        let mut updated = Agenda::new(plan.steps.clone(), 3)?;
        for (i, (goal, _, proof)) in self.agenda.entries().enumerate() {
            if let Some(receipt) = proof {
                ensure!(
                    plan.steps
                        .get(i)
                        .is_some_and(|step| &step.criterion == goal),
                    "已读来源不能被替换"
                );
                if Some(i) != exclude {
                    let a = updated.begin(i)?;
                    updated.verify(a, receipt.clone())?;
                }
            }
        }
        self.plan = plan;
        self.agenda = updated;
        Ok(())
    }

    fn repair_details(&mut self, settings: &Settings) -> Result<bool> {
        let allowance = self.remaining_research(settings);
        let next = self
            .agenda
            .entries()
            .enumerate()
            .find_map(|(i, (_, _, p))| {
                let Some(Proof::Read(e)) = p else { return None };
                if e.survey.inspected > allowance
                    || e.hits.is_empty()
                    || e.hits.iter().any(|h| h.detail.is_some())
                {
                    return None;
                }
                let mut next = e.clone();
                next.survey.retry_unmatched().then_some((i, next))
            });
        if let Some((index, e)) = next {
            self.rebuild_sources(self.plan.clone(), Some(index))?;
            self.extracts.retain(|prior| prior.address != e.address);
            self.extracts.push(e);
            return Ok(true);
        }
        Ok(false)
    }

    fn add_queries(
        &mut self,
        request: &Request<'_>,
        proposed: Vec<Query>,
        limit: usize,
    ) -> Result<usize> {
        let mut all = self
            .plan
            .steps
            .iter()
            .filter_map(|s| match &s.criterion {
                Goal::Read(p) => p.query.clone(),
                _ => None,
            })
            .collect::<Vec<_>>();
        let before = all.len();
        let key = |s: &str| {
            s.split_whitespace()
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>()
                .join(" ")
        };
        for q in proposed {
            if all.len() >= 6 || all.len() - before >= limit {
                break;
            }
            if request.valid(&q) && !all.iter().any(|a| key(&a.terms) == key(&q.terms)) {
                all.push(q)
            }
        }
        if all.len() > before {
            let mut plan = request.expanded_plan(&all)?;
            // A mid-task withdrawal is authoritative, even if the user
            // originally requested a file and a model was still thinking.
            if !self.plan.saves() && plan.saves() {
                plan.steps.pop();
            }
            self.rebuild_sources(plan, None)?;
        }
        self.expanded = true;
        Ok(all.len() - before)
    }
}

impl Execution {
    pub(crate) async fn refine_search(
        &self,
        goal: &str,
        settings: &Settings,
        spoken: bool,
    ) -> Result<()> {
        if self.journey(|j| j.repair_details(settings))?? {
            bridge::append_log("有一组原帖没有匹配到正文，保留已读列表，仅补核原帖");
            return self.save_progress();
        }
        let (ready, limit) =
            self.journey(|j| (!j.expanded, (j.remaining_research(settings) / 14).min(2)))?;
        if !ready || limit == 0 || !traverse::broad(goal) {
            return Ok(());
        }
        let Some(request) = Request::read(goal)? else {
            return Ok(());
        };
        if request.engine != Engine::X
            || any(
                &goal.to_ascii_lowercase(),
                &["仅", "只查", "只看", "只搜", "from:", "only ", "禁止"],
            )
        {
            return Ok(());
        }
        let facts = self.journey(|j| j.facts())?;
        let observed=facts.iter().map(|e|json!({
            "focus":e.label,"terms":e.text,"count":e.hits.len(),
            "read":e.hits.iter().filter_map(|h|Some(json!({"author":h.url.split('/').nth(3),"text":h.detail.as_ref()?.chars().take(500).collect::<String>()}))).collect::<Vec<_>>()
        })).collect::<Vec<_>>();
        bridge::set_status(PillStatusCode::Thinking, "核对问题，查找还缺的证据");
        let result=self.reason(Role::Refine,settings,json!({"goal":goal,"date":doudive_macos_sys::local_date(),"observed":observed,"limit":limit}),spoken).await;
        let mut queries = match result {
            Ok(value) => serde_json::from_value::<Queries>(value)
                .map(|r| r.queries)
                .unwrap_or_default(),
            Err(e) if e.is::<serde_json::Error>() => Vec::new(),
            Err(e) => return Err(e),
        };
        for e in facts
            .iter()
            .filter(|e| e.hits.is_empty() && e.text.contains("from:"))
        {
            let broader = Query {
                focus: e.label.clone(),
                terms: e
                    .text
                    .split_whitespace()
                    .filter(|w| !w.starts_with("from:"))
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            // Retry an empty comparison outside the publisher filter
            // when there is room for both a comparison and a primary source.
            if limit > 1 && broader.terms.split_whitespace().count() >= 2 {
                queries.insert(0, broader);
            } else {
                queries.push(broader);
            }
        }
        let count = self.journey(|j| j.add_queries(&request, queries, limit))??;
        if count > 0 {
            let (done, total) = self.journey(|j| j.status())?;
            self.feed.progress(done, total);
            bridge::append_log(&format!(
                "根据已读资料补查 {count} 组 · 原有 {done} 项仍已核实"
            ));
        }
        self.save_progress()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_original_reopens_only_its_detail_once_and_keeps_other_queries() {
        let goal = "用 Safari 在推特搜一下极地冰川观测的最新进展，尽量详细地整理";
        let r = Request::read(goal).unwrap().unwrap();
        let q = |terms: &str| Query {
            focus: "极地冰川观测".into(),
            terms: terms.into(),
        };
        let settings = Settings::default();
        let plan = r.plan(&[q("冰川观测"), q("极地 冰川")]).unwrap();
        let mut j = Journey::new(plan, &settings, false, true).unwrap();
        for i in 0..2 {
            let (a, Goal::Visit(p)) = j.next(None).unwrap().unwrap() else {
                panic!()
            };
            j.agenda.issue(&a).unwrap();
            j.agenda
                .verify(a, Proof::Visited(p.address.clone()))
                .unwrap();
            let (a, Goal::Read(_)) = j.next(None).unwrap().unwrap() else {
                panic!()
            };
            let link = Url::parse(&format!("https://x.com/polar/status/12345{i}")).unwrap();
            let text = "A polar glacier survey has published field measurements.";
            let mut e = extract(&p, text, &[(0, link)]).unwrap();
            e.survey = serde_json::from_value(json!({"initial":1,"scrolls":5,
                "stagnant":0,"moving":false,"picks":[0],"inspected":1,
                "issued":null,"finished":true}))
            .unwrap();
            if i == 1 {
                e.hits[0].detail = Some(text.to_owned());
            }
            j.agenda.verify(a, Proof::Read(e)).unwrap();
        }
        assert!(j.repair_details(&settings).unwrap());
        assert_eq!(j.status(), (3, 5));
        assert_eq!(j.facts()[0].text, "极地 冰川");
        let (a, Goal::Read(p)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(p.query.unwrap().terms, "冰川观测");
        let mut prior = j.extracts[0].clone();
        assert_eq!(prior.survey.scrolls, 5);
        assert_eq!(prior.survey.retried, 1);
        assert_eq!(prior.survey.inspected, 0);
        prior.survey.inspected = 1;
        prior.survey.finished = true;
        j.agenda.verify(a, Proof::Read(prior)).unwrap();
        assert!(j.research_ready());
        assert!(!j.repair_details(&settings).unwrap());
        assert_eq!(j.facts().len(), 2);
    }

    #[test]
    fn new_keywords_preserve_all_receipts_and_cannot_reinstate_a_withdrawn_file() {
        let goal =
            "请用 Safari 在推特搜一下海洋塑料回收项目，尽量完整，在下载目录创建 Markdown 文件";
        let r = Request::read(goal).unwrap().unwrap();
        let q = |terms: &str| Query {
            focus: "海洋塑料回收项目".into(),
            terms: terms.into(),
        };
        let mut plan = r.plan(&[q("海洋塑料回收")]).unwrap();
        assert!(plan.saves());
        plan.steps.pop();
        let mut j = Journey::new(plan, &Settings::default(), false, true).unwrap();
        let (a, Goal::Visit(page)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        j.agenda.issue(&a).unwrap();
        j.agenda
            .verify(a, Proof::Visited(page.address.clone()))
            .unwrap();
        let (a, Goal::Read(_)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        let mut e = extract(&page, "没有关于“海洋塑料回收”的结果", &[]).unwrap();
        e.survey=serde_json::from_value(json!({"initial":0,"scrolls":0,"stagnant":0,"moving":false,"picks":[],"inspected":0,"issued":null,"finished":true})).unwrap();
        j.agenda.verify(a, Proof::Read(e)).unwrap();
        assert!(j.research_ready());
        assert_eq!(
            j.add_queries(
                &r,
                vec![
                    q("海洋塑料回收"),
                    q("https://x.com/"),
                    q("海洋 回收 公告"),
                    q("其他主题")
                ],
                2
            )
            .unwrap(),
            1
        );
        assert_eq!(j.status(), (2, 5));
        assert!(!j.plan.saves() && j.expanded);
        assert_eq!(j.facts().len(), 1);
        let (_, Goal::Visit(p)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(p.query.unwrap().terms, "海洋 回收 公告");
    }
}
