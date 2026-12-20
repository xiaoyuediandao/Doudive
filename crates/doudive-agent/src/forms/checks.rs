//! State-based checkbox and radio edits. A framework may destroy every
//! control after any change. Each subsequent step must use a new AX tree.
use super::*;

#[derive(Debug, Clone)]
pub(super) struct Choice {
    original: ReadableElement,
    desired: bool,
}

// The planner picks control IDs and the desired states. Neither the
// wording of the user's request nor a page's labels identify a no-op.
const NO_DOCUMENT: &str = "当前页面未发现可核对的文档标识。修改选项时禁止 gui_form。仅当用户明确要求修改且状态不符时，使用 gui_click 单击唯一同名选项一次，target 只填完整名称。随后核对状态。";

pub(in crate::orchestrator) fn annotate(hint: &mut String, s: &AxSnapshot) {
    if !s.incomplete
        && s.elements.iter().any(|e| {
            matches!(e.role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch")
                && e.enabled
                && !e.occluded
                && e.checked.is_some()
        })
    {
        hint.push('\n');
        if s.document.is_none() {
            hint.push_str(NO_DOCUMENT);
        }
        hint.push_str("若尚未操作且用户要求的选项状态已全部满足，用 gui_form 传当前 id 和目标 on/off 只读核对，不要点击或直接 done。");
    }
}

/// Keep verified states for this task and document only. A follow-up
/// instruction creates a fresh Execution. Explicit state changes via
/// gui_form are still allowed in the current task.
#[derive(Default)]
pub(crate) struct VerifiedChoices {
    document: Option<Arc<doudive_macos_sys::ax::Document>>,
    items: Vec<Choice>,
}
impl VerifiedChoices {
    fn remember(&mut self, doc: &Arc<doudive_macos_sys::ax::Document>, choice: &Choice) {
        if !self.document.as_ref().is_some_and(|d| d.same_page(doc)) {
            self.document = Some(doc.clone());
            self.items.clear();
        }
        self.items.retain(|v| {
            v.original.role != choice.original.role || label(&v.original) != label(&choice.original)
        });
        if self.items.len() >= 48 {
            self.items.remove(0);
        }
        self.items.push(choice.clone());
    }

    pub(super) fn guarded(&self, s: &AxSnapshot, a: &AgentAction) -> bool {
        let AgentAction::Click { x, y, .. } = a else {
            return false;
        };
        self.guarded_at(s, *x, *y)
    }
    pub(in super::super) fn guarded_at(&self, s: &AxSnapshot, x: f64, y: f64) -> bool {
        if !self
            .document
            .as_ref()
            .zip(s.document.as_ref())
            .is_some_and(|(a, b)| a.same_page(b))
        {
            return false;
        }
        self.matches(s, x, y)
    }

    fn matches(&self, s: &AxSnapshot, x: f64, y: f64) -> bool {
        self.items.iter().any(|v| {
            locate(s, &v.original).is_some_and(|e| {
                e.checked == Some(v.desired)
                    && (e.x1 as f64..=e.x2 as f64).contains(&x)
                    && (e.y1 as f64..=e.y2 as f64).contains(&y)
            })
        })
    }
}

pub(super) fn summary(choices: &[Choice]) -> String {
    if choices.is_empty() {
        return String::new();
    }
    let values = choices
        .iter()
        .map(|c| {
            format!(
                "{:?}={}",
                label(&c.original),
                if c.desired { "on" } else { "off" }
            )
        })
        .collect::<Vec<_>>();
    format!(
        " 已逐项读回并确认 {}，勿再次单击这些控件。",
        values.join(", ")
    )
}

fn label(e: &ReadableElement) -> &str {
    if e.title.is_empty() {
        &e.value
    } else {
        &e.title
    }
}

/// Match both the accessible name and any extra row context. The same
/// full label must still be unique and in the same place. Never infer an
/// option by fuzzy matching or its row number.
fn locate<'a>(s: &'a AxSnapshot, original: &ReadableElement) -> Option<&'a ReadableElement> {
    let mut candidates = s.elements.iter().filter(|e| {
        e.role == original.role && original.title == e.title && original.value == e.value
    });
    let current = candidates.next()?;
    let x = current.cx as f64;
    let y = current.cy as f64;
    (candidates.next().is_none()
        && current.enabled
        && current.checked.is_some()
        && valid_point(x, y)
        && s.web.as_ref().is_none_or(|page| page.contains(x, y))
        && !current.occluded
        && current.value != "[secure]"
        && (current.x1 - original.x1).abs() <= 8
        && (current.x2 - original.x2).abs() <= 8
        && (current.cy - original.cy).abs() <= 8)
        .then_some(current)
}

/// A partial AX snapshot can omit the option or one of its labels while
/// a picker populates. Allow a single read on the same document. Do not
/// wait for a contradictory state or a different visible row to change back.
fn incomplete(s: &AxSnapshot, original: &ReadableElement) -> bool {
    let Some(web) = s.web.as_ref() else {
        return false;
    };
    if !web.contains(original.cx as f64, original.cy as f64) {
        return false;
    }
    !s.elements.iter().any(|e| {
        let at_cell = (e.x1..=e.x2).contains(&original.cx) && (e.y1..=e.y2).contains(&original.cy);
        let same_name = e.role == original.role && label(e) == label(original);
        same_name || (at_cell && (e.role != original.role || !e.enabled || !label(e).is_empty()))
    })
}

pub(super) fn partition(
    s: &AxSnapshot,
    fields: &[FieldEdit],
) -> Result<(Vec<FieldEdit>, Vec<Choice>)> {
    let mut rest = vec![];
    let mut choices = vec![];
    let mut radio = false;
    for edit in fields {
        let Some(e) = s.elements.iter().find(|e| {
            e.id == edit.id
                && matches!(e.role.as_str(), "AXCheckBox" | "AXRadioButton" | "AXSwitch")
        }) else {
            rest.push(edit.clone());
            continue;
        };
        if e.role == "AXSwitch" && !e.enabled && e.occluded {
            return Err(CoveredChoice(AgentAction::Click {
                x: e.cx as f64,
                y: e.cy as f64,
                target: e.value.clone(),
            })
            .into());
        }
        let desired = match edit.value.as_str() {
            "on" => true,
            "off" if matches!(e.role.as_str(), "AXCheckBox" | "AXSwitch") => false,
            _ => anyhow::bail!("目标控件已变化，复选框只能设为 on 或 off，单选只可选一项 on"),
        };
        let name = label(e);
        ensure!(
            !name.trim().is_empty()
                && !name.contains('…')
                && name != "[secure]"
                && locate(s, e).is_some()
                && !(radio && e.role == "AXRadioButton"),
            "目标控件已变化，请逐项核实可见且唯一的选项"
        );
        radio |= e.role == "AXRadioButton";
        choices.push(Choice {
            original: e.clone(),
            desired,
        });
    }
    if !choices.is_empty() && s.document.is_none() {
        // No document identity can authorize a mutation here. A purely
        // observational batch is allowed only if every state already matches.
        ensure!(
            !s.incomplete
                && rest.is_empty()
                && choices
                    .iter()
                    .all(|c| c.original.checked == Some(c.desired)),
            "{NO_DOCUMENT}"
        );
    }
    Ok((rest, choices))
}

impl Execution {
    /// Dismiss no dialogs and never click twice to compensate for lag.
    /// Check actual state again even when the model asks for a no-op.
    pub(super) async fn execute_choices(
        &self,
        inv: &ToolInvocation,
        step: Observation<'_>,
        choices: &[Choice],
        done: &mut Vec<String>,
    ) -> Result<()> {
        if choices.is_empty() {
            return Ok(());
        }
        if self
            .observation
            .lock()
            .as_ref()
            .is_some_and(|s| s.document.is_none())
        {
            // Revalidate retained objects and actual hit positions without
            // moving the pointer. Never fall through to the input path.
            self.require_surface().await?;
            let ax = self.ax.clone();
            let controls = choices.to_vec();
            let geom = step.geom;
            let current = tokio::task::spawn_blocking(move || {
                controls.iter().all(|c| {
                    let e = &c.original;
                    let (x, y) = geom.norm_to_logical(e.cx as f64, e.cy as f64);
                    e.checked == Some(c.desired) && ax.toggle_at(e, x, y)
                })
            })
            .await?;
            self.check()?;
            self.require_surface().await?;
            ensure!(current, "目标控件已变化，未能核对选项状态，未点击");
            done.extend(choices.iter().map(|c| c.original.id.clone()));
            return Ok(());
        }
        let (pid, doc, dialog) = self
            .observation
            .lock()
            .as_ref()
            .and_then(|s| Some((s.app_pid, s.document.clone()?, s.web.as_ref()?.in_dialog)))
            .context("当前页面未发现可核对的网页")?;
        let current_doc = &doc;
        let refresh = |retry: bool| async move {
            self.check()?;
            let ax = self.ax.clone();
            let geom = step.geom;
            let snapshot = tokio::task::spawn_blocking(move || {
                let (app, name) = bridge::frontmost_app_info()?;
                (app == pid).then(|| {
                    if retry {
                        ax.retry_frontmost_with_hint(Some(pid), Some(&name), geom, 260)
                    } else {
                        ax.capture_frontmost_with_hint(Some(pid), Some(&name), geom, 260)
                    }
                })
            })
            .await?
            .context("网页已变化，窗口切换后停止勾选")?;
            ensure!(
                snapshot.app_pid == pid
                    && snapshot.web.as_ref().map(|p| p.in_dialog) == Some(dialog)
                    && snapshot
                        .document
                        .as_ref()
                        .is_some_and(|d| d.same_page(current_doc)),
                "网页已变化，请检查新页面"
            );
            self.adopt_observation(Some(snapshot));
            Ok::<_, anyhow::Error>(())
        };
        refresh(false).await?;
        for (index, choice) in choices.iter().enumerate() {
            self.check()?;
            let missing = self
                .observation
                .lock()
                .as_ref()
                .is_some_and(|s| incomplete(s, &choice.original));
            if missing {
                tokio::time::sleep(Duration::from_millis(30)).await;
                refresh(true).await?;
                #[cfg(feature = "desktop-check")]
                eprintln!("CHOICE reread missing label");
            }
            let current = {
                let view = self.observation.lock();
                let s = view.as_ref().context("网页已变化，请检查新页面")?;
                // Previously verified options must not have changed as a side effect.
                for previous in &choices[..index] {
                    ensure!(
                        locate(s, &previous.original).and_then(|el| el.checked)
                            == Some(previous.desired),
                        "目标控件已变化，选项有联动，请重新核对"
                    );
                }
                locate(s, &choice.original)
                    .context("目标控件已变化，请检查选项名称、位置和弹窗")?
                    .clone()
            };
            if current.checked != Some(choice.desired) {
                let (x, y) = (current.cx as f64, current.cy as f64);
                let target = label(&current).to_owned();
                let action = AgentAction::Click { x, y, target };
                let item = ToolInvocation {
                    call_id: inv.call_id.clone(),
                    name: "gui_form_choice".into(),
                    arguments_raw: String::new(),
                    action,
                };
                self.execute_invocation(
                    &item,
                    step.geom,
                    step.jpeg,
                    step.audio,
                    step.context,
                    step.settings,
                )
                .await?;
                let start = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(
                        if step.settings.action_speed == ActionSpeed::Fast {
                            16
                        } else {
                            42
                        },
                    ))
                    .await;
                    refresh(false).await?;
                    let ok = self
                        .observation
                        .lock()
                        .as_ref()
                        .and_then(|s| locate(s, &choice.original))
                        .and_then(|el| el.checked)
                        == Some(choice.desired);
                    if ok {
                        break;
                    }
                    ensure!(
                        start.elapsed() < Duration::from_millis(490),
                        "目标控件已变化，无法核对勾选结果。请先查看当前状态，不要重复点击"
                    );
                }
            }
            self.verified_choices.lock().remember(&doc, choice);
            done.push(choice.original.id.clone());
        }
        // A last change can affect a preceding checkbox too.
        ensure!(
            self.observation
                .lock()
                .as_ref()
                .is_some_and(|s| choices
                    .iter()
                    .all(|c| locate(s, &c.original).and_then(|el| el.checked) == Some(c.desired))),
            "目标控件已变化，部分选项有联动，请核对"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;

    #[test]
    fn missing_document_permits_only_verified_state_reads() {
        for (role, state) in [
            ("AXCheckBox", false),
            ("AXSwitch", true),
            ("AXRadioButton", true),
        ] {
            let mut item = control(role, "Δ / 层 37", 210, 340);
            item.checked = Some(state);
            let mut page = view(vec![item.clone()]);
            let edit = FieldEdit {
                id: item.id.clone(),
                value: if state { "on" } else { "off" }.into(),
            };
            for web in [page.web.clone(), None] {
                page.web = web;
                assert!(partition(&page, std::slice::from_ref(&edit)).is_ok());
                page.incomplete = true;
                assert!(partition(&page, std::slice::from_ref(&edit)).is_err());
                page.incomplete = false;
                page.elements[0].checked = Some(!state);
                assert!(partition(&page, std::slice::from_ref(&edit)).is_err());
                page.elements[0].checked = Some(state);
                page.elements[0].occluded = true;
                assert!(partition(&page, std::slice::from_ref(&edit)).is_err());
                page.elements[0].occluded = false;
                page.elements.push(item.clone());
                assert!(partition(&page, std::slice::from_ref(&edit)).is_err());
                page.elements.pop();
                assert!(partition(
                    &page,
                    &[
                        edit.clone(),
                        FieldEdit {
                            id: "another".into(),
                            value: "notes".into()
                        }
                    ]
                )
                .is_err());
            }
        }
    }

    #[test]
    fn unidentified_pages_do_not_offer_batch_toggles() {
        let mut item = control("AXCheckBox", "同步", 110, 620);
        item.checked = Some(false);
        let mut page = view(vec![item]);
        let mut hint = String::new();
        annotate(&mut hint, &page);
        assert!(hint.contains(NO_DOCUMENT));
        let edit = FieldEdit {
            id: page.elements[0].id.clone(),
            value: "on".into(),
        };
        assert!(partition(&page, &[edit]).is_err());
        hint.clear();
        page.incomplete = true;
        annotate(&mut hint, &page);
        assert!(hint.is_empty());
        page.incomplete = false;
        page.elements[0].occluded = true;
        annotate(&mut hint, &page);
        assert!(hint.is_empty());
    }

    #[test]
    fn incomplete_rows_allow_observation_only_when_evidence_is_missing() {
        let mut row = control("AXRadioButton", "", 200, 400);
        row.value = "C19 · 林森 · 乙组".into();
        row.checked = Some(false);
        let mut s = view(vec![row.clone()]);
        assert!(!incomplete(&s, &row));
        s.elements[0].value = "C18 · 林森 · 甲组".into();
        assert!(!incomplete(&s, &row));
        s.elements[0].value.clear();
        assert!(incomplete(&s, &row));
        s.elements[0].enabled = false;
        assert!(!incomplete(&s, &row));
        s.elements.clear();
        assert!(incomplete(&s, &row));
        s.elements.push(control("AXButton", "其他", 200, 400));
        assert!(!incomplete(&s, &row));
    }

    #[test]
    fn rerendered_choice_needs_unique_stable_name_and_visible_state() {
        let mut e = control("AXCheckBox", "", 470, 415);
        e.value = "服务 · C-021".into();
        e.checked = Some(false);
        let mut s = view(vec![e.clone()]);
        s.elements[0].id = "e137".into();
        s.elements[0].checked = Some(true);
        assert_eq!(locate(&s, &e).unwrap().checked, Some(true));
        s.elements.push(e.clone());
        assert!(locate(&s, &e).is_none());
        s.elements.pop();
        s.elements[0].cy += 32;
        assert!(locate(&s, &e).is_none());
        s.elements[0].cy -= 32;
        s.elements[0].enabled = false;
        assert!(locate(&s, &e).is_none());
        s.elements[0].enabled = true;
        s.elements[0].value = "服务 · C-022".into();
        assert!(locate(&s, &e).is_none());
        s.elements[0].value = e.value.clone();
        s.elements[0].checked = None;
        assert!(locate(&s, &e).is_none());
    }

    #[test]
    fn guard_only_when_the_same_field_is_still_verified() {
        let mut item = control("AXCheckBox", "声卡", 110, 620);
        item.checked = Some(true);
        let checks = VerifiedChoices {
            document: None,
            items: vec![Choice {
                original: item.clone(),
                desired: true,
            }],
        };
        let mut page = view(vec![item]);
        assert!(checks.matches(&page, 110., 620.));
        assert!(!checks.matches(&page, 110., 490.));
        page.elements[0].checked = Some(false);
        assert!(!checks.matches(&page, 110., 620.));
        page.elements[0].checked = Some(true);
        page.elements[0].title = "网卡".into();
        assert!(!checks.matches(&page, 110., 620.));
    }
    #[test]
    fn no_implicit_toggle_or_unchecking_a_radio() {
        let mut e = control("AXRadioButton", "选项", 400, 420);
        e.checked = Some(true);
        let s = view(vec![e.clone()]);
        for state in ["off", "toggle", "0", "false", ""] {
            let edit = FieldEdit {
                id: e.id.clone(),
                value: state.into(),
            };
            assert!(partition(&s, &[edit])
                .unwrap_err()
                .to_string()
                .contains("on"));
        }
    }
}
