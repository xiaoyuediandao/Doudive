//! A missing citation is not a missing action. A separate, tool-free
//! reader can only point at short read-only rows from the actor's prompt.
//! It cannot edit the proposed action or approve a transfer or completion.
use super::*;
use doudive_ark::responses::Role;

pub(in crate::orchestrator) struct QuoteTurn<'a> {
    pub scene: &'a desktop::Scene,
    pub proof: &'a mut Witness,
    pub leaving: bool,
}

struct Offer {
    key: ReviewKey,
    ids: Vec<usize>,
    state: Option<(String, Vec<Control>)>,
    data: Value,
}

pub(super) fn visible_rows(
    refs: &References,
    s: &AxSnapshot,
    audit: &Audit,
) -> Option<(Vec<usize>, Vec<Value>)> {
    // Prioritize changed rows without changing their relative positions.
    // This also keeps long lists bounded. Only rows that were actually
    // rendered for this exact actor turn are eligible.
    let mut ids = Vec::with_capacity(24);
    for &id in refs
        .matching
        .iter()
        .chain(&refs.fresh)
        .chain(refs.printed.iter().map(|(id, _)| id))
    {
        if !ids.contains(&id) {
            ids.push(id);
            if ids.len() == 24 {
                break;
            }
        }
    }
    let mut rows = Vec::new();
    for (id, _) in &refs.printed {
        if !ids.contains(id) {
            continue;
        }
        let text = refs.lookup(s, &json!(id))?;
        let mut row = json!({"id":id,"text":text, "new":audit.display_matches(text),
            "matches_input":audit.matches_entry(text)});
        if let Some(selected) = row_state(s, text) {
            row["row_selected"] = json!(selected);
        }
        rows.push(row);
    }
    Some((ids, rows))
}

impl Offer {
    // An actor can cite three newly visible candidate titles and miss
    // the actual body. Ask for independent evidence before switching
    // away, while those rows can still be compared to a live window.
    fn needs_context(refs: &References, proof: &Witness, source: &str, a: &Audit) -> bool {
        a.feedback.checked_entry()
            && a.guide.state_stage(source).is_some_and(|s| s.content)
            && !proof.labels.is_empty()
            && !proof.changed
            && refs.fresh.len() > proof.labels.len()
    }

    fn prepare(
        refs: &References,
        s: &AxSnapshot,
        goal: &str,
        source: &str,
        audit: &Audit,
    ) -> Option<Self> {
        if !planner::app_name(source)
            || !goal.contains(source)
            || !desktop::names_app(s, source)
            // Reading an already displayed label cannot confirm a
            // transaction. Never supply private contexts to this reader.
            || forms::matching::private_context(goal)
            || refs.attempted.as_ref().is_some_and(|k| k.matches(s, goal))
        {
            return None;
        }
        let key = ReviewKey::new(s, goal)?;
        let (ids, rows) = visible_rows(refs, s, audit)?;
        let state = audit
            .guide
            .state_stage(source)
            .filter(|stage| {
                stage.content && !audit.feedback.checked_entry() && goal.contains(&stage.part)
            })
            .and_then(|stage| {
                let controls: Vec<_> = Control::named(s, &stage.part)
                    .into_iter()
                    .filter(|c| c.checked.is_some())
                    .collect();
                (!controls.is_empty()).then(|| (stage.part.clone(), controls))
            });
        if rows.is_empty() && state.is_none() {
            return None;
        }
        let mut data = json!({"goal":goal, "source":source, "rows":rows});
        if let Some(stage) = audit
            .guide
            .state_stage(source)
            .filter(|w| goal.contains(&w.part))
        {
            data["part"] = json!(stage.part);
        }
        if let Some((part, controls)) = &state {
            data["part"] = json!(part);
            data["states"] = json!(controls
                .iter()
                .enumerate()
                .map(|(i, c)| json!({"index":i+1,"control":c}))
                .collect::<Vec<_>>());
        }
        Some(Self {
            key,
            ids,
            state,
            data,
        })
    }

    fn state_only(
        &self,
        answer: &Value,
        proof: &Witness,
        s: &AxSnapshot,
        goal: &str,
    ) -> Option<String> {
        let (part, controls) = self.state.as_ref()?;
        if !self.key.matches(s, goal) || !proof.labels.is_empty() || answer.as_object()?.len() != 1
        {
            return None;
        }
        let index = usize::try_from(answer.get("state")?.as_u64()?).ok()?;
        let c = controls.get(index.checked_sub(1)?)?;
        (proof.controls.contains(c)
            && c.checked.is_some()
            && part.contains(&c.name)
            && Control::read(s, &c.name).as_ref() == Some(c))
        .then(|| part.clone())
    }

    fn selection(
        &self,
        response: Value,
        refs: &References,
        s: &AxSnapshot,
        goal: &str,
    ) -> Option<Vec<String>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Answer {
            ids: Vec<usize>,
        }
        let Answer { ids } = serde_json::from_value(response).ok()?;
        if !self.key.matches(s, goal) || !(1..=3).contains(&ids.len()) {
            return None;
        }
        let mut unique = Vec::new();
        for id in ids {
            if !self.ids.contains(&id) {
                return None;
            }
            let line = refs.lookup(s, &json!(id))?.to_string();
            if unique.contains(&line) {
                return None;
            }
            unique.push(line);
        }
        Some(unique)
    }
}

impl screen::Monitor {
    pub(in crate::orchestrator) async fn recover_quotes(
        &mut self,
        job: &Execution,
        goal: &str,
        turn: QuoteTurn<'_>,
        settings: &Settings,
        spoken: bool,
        desktop: &mut desktop::Desktop,
    ) -> Result<()> {
        if !self.needs_review()
            || self.outstanding()
            || self.comparing()
            || !settings.adaptive_recovery
            || job.private.load(Ordering::Acquire)
            || !job.scope.unrestricted()
            || job.controller.lock().limited()
            || job.interrupt.changed_since(turn.scene.began)
        {
            return Ok(());
        }
        let proof = turn.proof;
        let Some((source, s)) = proof.source.as_deref().zip(turn.scene.controls.as_ref()) else {
            return Ok(());
        };
        let (mut offer, supplement) = {
            let a = job.audit.lock();
            if a.scope_changed || a.selected.pending() || a.batch.is_some() {
                return Ok(());
            }
            let fresh = self.references.has_fresh();
            let supplement = turn.leaving
                && proof.gap(&a, fresh).is_none()
                && Offer::needs_context(&self.references, proof, source, &a);
            let needed = if turn.leaving {
                matches!(
                    proof.gap(&a, fresh),
                    Some(Rejection::MissingQuote | Rejection::UnchangedQuote)
                ) || supplement
            } else {
                proof.labels.is_empty()
                    && !(proof.has_revision() && proof.review_source(&a).is_some())
                    && (a.guide.needs_text(source) || a.feedback.checked_entry() && fresh)
            };
            if !needed {
                return Ok(());
            }
            let Some(offer) = Offer::prepare(&self.references, s, goal, source, &a) else {
                return Ok(());
            };
            (offer, supplement)
        };
        let stable = |view: &desktop::Scene| {
            same_view(turn.scene, view)
                && view
                    .controls
                    .as_ref()
                    .is_some_and(|s| offer.key.matches(s, goal))
                && !job.interrupt.changed_since(turn.scene.began)
                && !job.private.load(Ordering::Acquire)
        };
        if !desktop.latest().is_some_and(|v| stable(&v)) {
            return Ok(());
        }
        let result = job
            .reason(Role::Evidence, settings, offer.data.take(), spoken)
            .await;
        job.check()?;
        job.require_surface().await?;
        let answer = match result {
            Ok(data) => data,
            Err(e) if e.is::<serde_json::Error>() => Value::Null,
            Err(e) => return Err(e),
        };
        self.references.attempted = ReviewKey::new(s, goal);
        let mut candidate = proof.clone();
        if let Some(part) = offer.state_only(&answer, proof, s, goal) {
            candidate.state_for = Some(part);
        } else if let Some(lines) = offer.selection(answer, &self.references, s, goal) {
            candidate.rows = row_states(s, &lines);
            candidate.labels = lines;
        } else {
            bridge::append_log("补读没有形成有效引用，仍保留原要求");
            return Ok(());
        }
        // Do not act on a model latency window. Read back the complete
        // visible state again, including errors and non-citable controls.
        desktop.applied();
        let latest = desktop.next().await?;
        job.require_surface().await?;
        if !stable(&latest) {
            return Ok(());
        }
        candidate.query_from_goal = query_in_goal(s, goal, &candidate.labels, |id| {
            turn.scene.handles.native_search(id)
        });
        if supplement {
            let audit = job.audit.lock();
            // Relevance is the model's decision. An optional second
            // reading may not discard the only grounded identifier.
            if proof.query_from_goal.is_some() && proof.query_from_goal != candidate.query_from_goal
                || proof.labels.iter().any(|v| audit.matches_entry(v))
                    && !candidate.labels.iter().any(|v| audit.matches_entry(v))
            {
                return Ok(());
            }
        }
        // An extra reader never turns a quotation into automatic input.
        candidate.changed = false;
        if candidate.matches(&latest)
            && (!turn.leaving
                || candidate
                    .gap(&job.audit.lock(), self.references.has_fresh())
                    .is_none())
        {
            if candidate.state_for.is_some() {
                bridge::append_log("已重新核对原话和控件状态，只用于当前界面状态要求");
            } else {
                bridge::append_log(&format!(
                    "原窗口已复读 {} 条只读内容，继续核对任务，未重发操作",
                    candidate.labels.len()
                ));
            }
            *proof = candidate;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::brain::tests::fixture;

    const GOAL: &str = "用 Studio 读材料的表面说明，去 Atlas 查看细节";

    #[test]
    fn a_checked_state_only_covers_its_own_verified_stage_and_expires_on_revisit() {
        let part = "在 Studio 查看 Charts 模式";
        let next = "再在 Atlas 读文章";
        let goal = format!("{part}，{next}");
        let mut s = fixture(&[("AXRadioButton", "Charts", ""), ("AXButton", "Open", "")]);
        s.elements[0].checked = Some(true);
        let mut a = Audit::default();
        a.guide = flow::Guide::read(
            json!({"work":[{"part":part,"app":"Studio","content":true},
            {"part":next,"app":"Atlas","content":true}]}),
            &goal,
        )
        .unwrap();
        let mut refs = References::default();
        refs.render(&s, 10, Some(&a));
        let mut w = Witness {
            source: Some("Studio".into()),
            controls: Control::named(&s, &goal),
            ..Default::default()
        };
        let offer = Offer::prepare(&refs, &s, &goal, "Studio", &a).unwrap();
        assert_eq!(w.gap(&a, false), Some(Rejection::MissingQuote));
        for bad in [
            json!({"state":0}),
            json!({"state":"1"}),
            json!({"state":2}),
            json!({"state":1,"ids":[]}),
            json!({"state":1,"command":"click"}),
            json!({"state":false}),
        ] {
            assert!(offer.state_only(&bad, &w, &s, &goal).is_none());
        }
        let check = json!({"state":1});
        let mut other = s.clone();
        other.elements[0].checked = Some(false);
        assert!(offer.state_only(&check, &w, &other, &goal).is_none());
        other.elements.push(other.elements[0].clone());
        assert!(Offer::prepare(&refs, &other, &goal, "Studio", &a).is_none());
        w.state_for = offer.state_only(&check, &w, &s, &goal);
        assert_eq!(w.state_for.as_deref(), Some(part));
        assert_eq!(w.gap(&a, false), None);
        assert_eq!(w.quoted_source(), None);
        assert_eq!(w.covered_source(), Some("Studio"));
        a.visits
            .leave(&s, "Studio".into(), w.controls.clone(), &[], None, None);
        assert_eq!(a.guide.missing_read(&a.visits, None), Some(part));
        a.visits
            .leave(&s, "Studio".into(), w.controls, &[], None, w.state_for);
        assert!(!a.visits.has_content("Studio"));
        assert_eq!(a.guide.pending(&a.visits).unwrap().part, next);
        assert_eq!(a.guide.missing_read(&a.visits, None), Some(next));
        a.visits.revisit(&s);
        assert_eq!(a.guide.missing_read(&a.visits, None), Some(part));
    }

    #[test]
    fn an_independent_reader_is_optional_only_with_extra_fresh_results() {
        let mut a = Audit::default();
        let goal = "在 Studio 查看图形的选区大小";
        a.guide = flow::Guide::read(
            json!({"work":[{"part":goal,"app":"Studio","content":true}]}),
            goal,
        )
        .unwrap();
        let mut proof = Witness {
            labels: vec!["Drawing".into(), "Tile".into()],
            ..Default::default()
        };
        let mut refs = References {
            fresh: vec![1, 2, 3],
            ..Default::default()
        };
        assert!(!Offer::needs_context(&refs, &proof, "Studio", &a));
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        assert!(Offer::needs_context(&refs, &proof, "Studio", &a));
        assert!(!Offer::needs_context(&refs, &proof, "Atlas", &a));
        proof.changed = true;
        assert!(!Offer::needs_context(&refs, &proof, "Studio", &a));
        proof.changed = false;
        refs.fresh.pop();
        assert!(!Offer::needs_context(&refs, &proof, "Studio", &a));
    }

    #[test]
    fn no_state_override_for_ambiguous_apps_or_text_entry() {
        let one = "打开 Studio 的 Layers";
        let two = "在 Studio 阅读 Layers";
        let mut s = fixture(&[("AXSwitch", "Layers", "")]);
        s.elements[0].checked = Some(false);
        let mut a = Audit::default();
        let refs = References::default();
        a.guide = flow::Guide::read(
            json!({"work":[{"part":one,"app":"Studio","content":true},
            {"part":two,"app":"Studio","content":true}]}),
            &format!("{one}，{two}"),
        )
        .unwrap();
        assert!(Offer::prepare(&refs, &s, &format!("{one}，{two}"), "Studio", &a).is_none());
        a.guide = flow::Guide::read(
            json!({"work":[{"part":two,"app":"Studio","content":true}]}),
            two,
        )
        .unwrap();
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        assert!(Offer::prepare(&refs, &s, two, "Studio", &a).is_none());
    }

    #[test]
    fn read_only_rows_cannot_become_an_instruction_or_use_a_stale_index() {
        let a = Audit::default();
        let mut refs = References::default();
        let mut s = fixture(&[
            ("AXTextField", "编辑", "not-for-reader"),
            ("AXStaticText", "复合材料", ""),
            ("AXStaticText", "耐温", ""),
            ("AXStaticText", "X-231145", ""),
            ("AXStaticText", "遮挡结果", ""),
            ("AXButton", "切换", ""),
            ("AXStaticText", "焦点对象", ""),
        ]);
        s.elements[4].occluded = true;
        s.elements[6].focused = true;
        refs.render(&s, 20, Some(&a));
        let offer = Offer::prepare(&refs, &s, GOAL, "Studio", &a).unwrap();
        let [x, y] = offer.ids.as_slice() else {
            panic!("unexpected rows")
        };
        let rows = &offer.data["rows"];
        assert_eq!(
            rows,
            &json!([
                {"id":x,"text":"复合材料","new":false,"matches_input":false},
                {"id":y,"text":"耐温","new":false,"matches_input":false}
            ])
        );
        let response = json!({"ids":[x,y]});
        assert_eq!(
            offer.selection(response.clone(), &refs, &s, GOAL).unwrap(),
            ["复合材料", "耐温"]
        );
        for invalid in [
            json!({"ids":[]}),
            json!({"ids":[x,x]}),
            json!({"ids":[x.to_string()]}),
            json!({"ids":[x,0]}),
            json!({"ids":[x,y,x,y]}),
            json!({"ids":[x],"command":"continue"}),
            json!({"ids":["耐温"]}),
            json!({"ids":[-1]}),
            json!({"ids":[1.5]}),
        ] {
            assert!(offer.selection(invalid, &refs, &s, GOAL).is_none());
        }
        assert!(offer
            .selection(response.clone(), &refs, &s, "another task")
            .is_none());
        let mut changed = s.clone();
        changed.elements[5].enabled = false;
        assert!(offer
            .selection(response.clone(), &refs, &changed, GOAL)
            .is_none());
        refs.render(&s, 20, Some(&a));
        assert!(offer.selection(response, &refs, &s, GOAL).is_none());
    }

    #[test]
    fn one_budget_per_visible_state_and_no_private_or_partial_evidence() {
        let mut s = fixture(&[("AXStaticText", "显示完整记录", "")]);
        let a = Audit::default();
        let mut refs = References::default();
        refs.render(&s, 10, Some(&a));
        let build =
            |r: &References, s: &AxSnapshot, goal: &str| Offer::prepare(r, s, goal, "Studio", &a);
        assert!(build(&refs, &s, "打开别的窗口").is_none());
        assert!(build(&refs, &s, "在 Studio 输入密码").is_none());
        assert!(build(&refs, &s, "在 Studio 确认当前视图").is_some());
        assert!(build(&refs, &s, "在 Studio 确认登录密码").is_none());
        let offer = build(&refs, &s, GOAL).unwrap();
        refs.attempted = Some(offer.key);
        s.elements[0].id = "another".into();
        refs.render(&s, 10, Some(&a));
        assert!(build(&refs, &s, GOAL).is_none());
        s.elements[0].title = "完整记录已撤销".into();
        refs.render(&s, 10, Some(&a));
        assert!(build(&refs, &s, GOAL).is_some());
        s.incomplete = true;
        assert!(build(&refs, &s, GOAL).is_none());
        s.incomplete = false;
        s.elements[0].value = "[secure]".into();
        assert!(build(&refs, &s, GOAL).is_none());
    }

    #[test]
    fn a_late_change_has_priority_but_cannot_include_an_unprinted_row() {
        let mut s = fixture(&[("AXStaticText", "旧项目", ""); 34]);
        s.elements[31].title = "刚刚读到的新内容".into();
        s.elements[33].title = "预算外的内容".into();
        let mut a = Audit::default();
        let n = a.feedback.begin(doudive_kernel::Action::Enter);
        a.feedback.end(n, doudive_kernel::Evidence::Verified);
        a.feedback.observe(Some(&s));
        a.witnessed(&s.elements[31].title);
        let mut refs = References::default();
        refs.render(&s, 33, Some(&a));
        let offer = Offer::prepare(&refs, &s, GOAL, "Studio", &a).unwrap();
        assert_eq!(offer.ids.len(), 24);
        assert!(offer.ids.contains(&refs.printed[31].0));
        assert!(!offer.data.to_string().contains("预算外"));
        let id = refs.printed[24].0;
        assert!(offer
            .selection(json!({"ids":[id]}), &refs, &s, GOAL)
            .is_none());
    }
}
