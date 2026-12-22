//! A compact proposal saves round trips. It never authorizes a bulk edit.
//! Each write takes the same guarded path as an individual tool call.
#[path = "forms/advance.rs"]
pub(super) mod advance;
#[path = "forms/checks.rs"]
mod checks;
#[path = "forms/confirmation.rs"]
pub(super) mod confirmation;
#[path = "forms/protected.rs"]
pub(super) mod protected;
#[path = "forms/required.rs"]
mod required;
pub(super) use required::{native_options, pickers};
#[path = "forms/entry.rs"]
mod entry;
#[path = "forms/hearing.rs"]
pub(super) mod hearing;
#[path = "forms/literals.rs"]
pub(super) mod literals;
#[path = "forms/lookup.rs"]
pub(super) mod lookup;
#[path = "forms/matching.rs"]
pub(super) mod matching;
#[path = "forms/option.rs"]
pub(super) mod option;
#[path = "forms/reorder.rs"]
pub(super) mod reorder;
#[path = "forms/rows.rs"]
pub(super) mod rows;
#[path = "forms/verbatim.rs"]
pub(super) mod verbatim;
use super::*;
pub(super) use checks::{annotate as annotate_choices, VerifiedChoices};
use doudive_ark::types::FieldEdit;
use doudive_macos_sys::{AxSnapshot, ReadableElement};

#[path = "forms/dictation.rs"]
pub(super) mod dictation;
#[cfg(test)]
use dictation::unverified_dictation;

/// Wait for a dropdown or a newly opened picker to hydrate. Search boxes
/// inside a modal often don't take keyboard focus until the user types.
/// On an ordinary page a nearby, unrelated progress label must not stall us.
pub(super) fn pending_options(s: &AxSnapshot) -> bool {
    let Some(web) = &s.web else {
        return false;
    };
    if s.elements.iter().any(|e| {
        e.enabled
            && (e.role == "AXOption"
                || (web.in_dialog && matches!(e.role.as_str(), "AXRadioButton" | "AXCheckBox")))
    }) {
        return false;
    }
    s.elements.iter().any(|field| {
        (field.focused || (web.in_dialog && web.contains(field.cx as f64, field.cy as f64)))
            && field.enabled
            && matches!(
                field.role.as_str(),
                "AXTextField" | "AXSearchField" | "AXComboBox"
            )
            && s.elements.iter().any(|msg| {
                if msg.role != "AXStaticText"
                    || (msg.cy - field.cy).abs() > 145
                    || (!field.focused && msg.cy < field.cy)
                    || msg.cx < field.x1 - 20
                    || msg.cx > field.x2 + 20
                {
                    return false;
                }
                let text = msg.title.trim().to_ascii_lowercase();
                [
                    "正在加载",
                    "正在查找",
                    "正在查询",
                    "正在搜索",
                    "正在检索",
                    "正在获取",
                    "搜索中",
                    "查询中",
                    "检索中",
                    "加载中",
                    "searching",
                    "loading",
                    "fetching",
                ]
                .iter()
                .any(|m| text.starts_with(m))
            })
    })
}

/// Ask the model to target the bounded interior, not another page or a
/// disabled control. No wheel or click events are generated here.
pub(super) fn scroll_hint(s: &AxSnapshot, frame: &RawFrame) -> Option<String> {
    let page = s.web.as_ref()?;
    let mut pending = s.elements.iter().filter(|e| {
        !e.enabled
            && matches!(e.role.as_str(), "AXButton" | "AXCheckBox")
            && ["滚动", "滚至", "滑动", "滑至", "scroll"]
                .iter()
                .any(|t| e.title.to_lowercase().contains(t))
    });
    let first = pending.next()?;
    if pending.next().is_some() {
        return None;
    }
    let panel = doudive_vision::panel_above(frame, page.bounds, first.cx, first.y1)?;
    Some(format!("\n控件 {} 仍禁用。它正上方有独立内容框，中心坐标 ({:.0},{:.0})，范围 {:.0}×{:.0}。需要阅读时将 gui_scroll 指向框内中心，不要滚外围页面。重新检查状态后再继续，不可绕过限制。",first.id,panel.x,panel.y,panel.width,panel.height))
}

// Keep ID and label separate. A stale ID alone must never move a click.
pub(super) fn without_id(target: &str) -> &str {
    let target = target.trim();
    if let Some((head, name)) = target.split_once(char::is_whitespace) {
        let num = head.trim_matches(['[', ']', ':', '：']).strip_prefix('e');
        if num.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            return name.trim();
        }
    }
    target
}

/// A model can point to the previous scroll position and name a checkbox
/// that is now one row lower. Never click unrelated text or a different
/// record to make that guess work. Use only a unique, complete label.
pub(super) fn choice_for_click<'a>(
    a: &AgentAction,
    s: &'a AxSnapshot,
) -> Result<Option<&'a ReadableElement>> {
    let AgentAction::Click { x, y, target } = a else {
        return Ok(None);
    };
    let Some(page) = &s.web else {
        return Ok(None);
    };
    if !page.contains(*x, *y) || s.elements.iter().any(|e| e.enabled && e.role == "AXOption") {
        return Ok(None);
    }
    let raw = without_id(target);
    let lower = raw.to_ascii_lowercase();
    let roles = [
        "checkbox",
        "radio button",
        "radiobutton",
        "复选框",
        "勾选框",
        "勾选项",
        "单选框",
        "单选按钮",
        "多选框",
        "开关",
        "switch",
    ];
    let key = roles
        .iter()
        .find_map(|r| {
            lower
                .strip_suffix(r)
                .map(|v| raw[..v.trim_end().len()].trim())
        })
        .unwrap_or(raw);
    let explicit = roles.iter().any(|r| lower.contains(r));
    let mut any = false;
    let mut matched = None;
    let mut conflict = false;
    let mut inside_named_button = false;
    for el in &s.elements {
        let inside =
            (el.x1 as f64..=el.x2 as f64).contains(x) && (el.y1 as f64..=el.y2 as f64).contains(y);
        if !matches!(
            el.role.as_str(),
            "AXRadioButton" | "AXCheckBox" | "AXSwitch"
        ) {
            inside_named_button |= inside && el.role == "AXButton" && el.title == raw;
            continue;
        }
        if !page.contains(el.cx as f64, el.cy as f64) {
            continue;
        }
        any = true;
        if el.role == "AXSwitch" && inside && !el.enabled && el.occluded {
            return Err(CoveredChoice(a.clone()).into());
        }
        let name = if el.title.is_empty() {
            &el.value
        } else {
            &el.title
        };
        if name.is_empty() || ![raw, key].contains(&name.as_str()) {
            conflict |= inside;
            continue;
        }
        ensure!(
            matched.is_none() && el.enabled && el.checked.is_some() && !name.contains('…'),
            "目标控件已变化，选项名称重复、不可用或显示不全，请核对整行"
        );
        matched = Some(el);
    }
    if inside_named_button {
        return Ok(None);
    }
    if let Some(el) = matched {
        let near_x = (el.x1 as f64 - 125.0..=el.x2 as f64 + 125.0).contains(x);
        ensure!(
            !conflict && near_x && (el.cy as f64 - y).abs() <= 215.,
            "目标控件已变化，名称与点击位置冲突，未点击。请用 gui_form 指定当前 id 和状态"
        );
        return Ok(Some(el));
    }
    ensure!(!conflict && (!any || !explicit),
        "目标控件已变化，未找到完整同名选项，未点击。请查本轮 AX_TREE 的 CheckBox 或 RadioButton 行，使用 gui_form 指定精确 id 和 on/off");
    Ok(None)
}

/// Prefer an explicit, current id with a matching full name over the
/// model's coordinate estimate. A reading crop never owns a coordinate
/// system. Only correct to a unique visible low-risk button on this page.
/// The resulting ordinary click still goes through all pointer guards.
pub(super) fn locate_button(
    action: &mut AgentAction,
    s: &AxSnapshot,
    enlarged: bool,
) -> Result<()> {
    let AgentAction::Click { x, y, target } = action else {
        return Ok(());
    };
    let Some(page) = s.web.as_ref() else {
        return Ok(());
    };
    if s.incomplete
        || !valid_point(*x, *y)
        || s.elements.iter().any(|e| e.enabled && e.role == "AXOption")
    {
        return Ok(());
    }
    let text = target.trim();
    let name = without_id(text);
    let explicit = (text != name).then(|| {
        text.split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_matches(['[', ']', ':', '：'])
    });
    if name.is_empty() || name.chars().any(char::is_control) {
        return Ok(());
    }
    let mut hits = s
        .elements
        .iter()
        .filter(|e| e.role == "AXButton" && e.title == name);
    let Some(e) = hits.next() else { return Ok(()) };
    let (cx, cy) = (e.cx as f64, e.cy as f64);
    if hits.next().is_some()
        || !e.enabled
        || e.occluded
        || !page.contains(cx, cy)
        || !e.covers(cx, cy)
        || !valid_point(cx, cy)
    {
        return Ok(());
    }
    ensure!(
        explicit.is_none_or(|id| id == e.id),
        "按钮名称已变化，请从当前画面重新核对按钮标识和完整名称"
    );
    let near = page.contains(*x, *y) && (*x - cx).abs() <= 145. && (*y - cy).abs() <= 215.;
    if !near && explicit.is_none() && !enlarged || name.chars().count() < 2 && explicit.is_none() {
        return Ok(());
    }
    let located = AgentAction::Click {
        x: cx,
        y: cy,
        target: e.title.clone(),
    };
    let risk = evaluate_local_risk(&located);
    if !risk.suspicious && !risk.hard_block_confirm {
        *action = located;
    }
    Ok(())
}

/// A button can move after validation adds inline messages. Use only an
/// exact unambiguous name in the same part of the current webpage.
pub(super) fn button_anchor<'a>(a: &AgentAction, s: &'a AxSnapshot) -> Option<&'a ReadableElement> {
    let AgentAction::Click { x, y, target } = a else {
        return None;
    };
    let page = s.web.as_ref()?;
    if !page.contains(*x, *y) {
        return None;
    }
    let name = without_id(target);
    if name.chars().count() < 2 || s.elements.iter().any(|e| e.enabled && e.role == "AXOption") {
        return None;
    }
    let mut buttons = s
        .elements
        .iter()
        .filter(|e| e.enabled && e.role == "AXButton" && e.title == name);
    let el = buttons.next()?;
    if buttons.next().is_some()
        || el.occluded
        || !page.contains(el.cx as f64, el.cy as f64)
        || (*x - el.cx as f64).abs() > 145.
        || (*y - el.cy as f64).abs() > 215.
    {
        return None;
    }
    Some(el)
}

/// Anchor a named result to a unique nearby item of the open listbox.
/// Labels in the source sheet and ordinary static text are never eligible.
/// A second hit test at dispatch must match the item's app, name and role.
pub(super) fn option_anchor<'a>(a: &AgentAction, s: &'a AxSnapshot) -> Option<&'a ReadableElement> {
    let AgentAction::Click { x, y, target } = a else {
        return None;
    };
    let page = s.web.as_ref()?;
    if !page.contains(*x, *y) {
        return None;
    }
    let target = without_id(target);
    let name = target
        .strip_prefix("Option ")
        .or_else(|| target.strip_prefix("AXOption "))
        .or_else(|| target.strip_prefix("选项 "))
        .or_else(|| target.strip_suffix("选项"))
        .or_else(|| target.strip_suffix(" option"))
        .unwrap_or(target)
        .trim();
    let name = option::qualified(s, target, *x, *y).unwrap_or_else(|| option::unquote(name));
    if name.chars().count() < 2 {
        return None;
    }
    let mut candidates = s.elements.iter().filter(|e| {
        e.role == "AXOption"
            && e.enabled
            && !e.occluded
            && (e.title == target || e.title == name)
            && page.contains(e.cx as f64, e.cy as f64)
    });
    let el = candidates.next()?;
    if candidates.next().is_some()
        || (*x - el.cx as f64).abs() > 175.
        || (*y - el.cy as f64).abs() > 210.
    {
        return None;
    }
    Some(el)
}

/// After a rejected edge hit, reveal the requested button by scrolling
/// the same column, then obtain a new observation. Never retry the click
/// blindly. Interior mismatches and ambiguous labels cannot trigger this.
#[derive(Debug)]
pub(super) struct CoveredChoice(pub(super) AgentAction);
impl std::error::Error for CoveredChoice {}
impl std::fmt::Display for CoveredChoice {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.write_str("目标控件已变化，请重新定位选项方框")
    }
}

pub(super) fn edge_scroll(
    a: &AgentAction,
    s: &AxSnapshot,
    geom: DisplayGeometry,
) -> Option<AgentAction> {
    let page = s.web.as_ref()?;
    let mut matches = s.elements.iter().filter(|e| {
        if !page.contains(e.cx as f64, e.cy as f64) {
            return false;
        }
        match a {
            AgentAction::Click { target, x, y } => {
                let target = without_id(target);
                if matches!(e.role.as_str(), "AXRadioButton" | "AXCheckBox" | "AXSwitch")
                    && (e.enabled || (e.role == "AXSwitch" && e.occluded))
                    && (e.x1 as f64..=e.x2 as f64).contains(x)
                    && (e.y1 as f64..=e.y2 as f64).contains(y)
                {
                    return true;
                }
                e.role == "AXButton" && target.chars().count() >= 2 && e.title == target
            }
            _ => false,
        }
    });
    let e = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let [_, top, _, bottom] = page.bounds;
    let height = bottom - top;
    if height < 210 || s.elements.iter().any(|e| e.enabled && e.role == "AXOption") {
        return None;
    }
    // A nested pane's sticky header can sit well below the page
    // top. Allow a larger offset only after actual button occlusion
    // and a failed attempt at that exact button's center.
    let behind_bar = matches!(e.role.as_str(), "AXButton" | "AXSwitch")
        && matches!(a,AgentAction::Click{x,y,..}
        if (e.x1..=e.x2).contains(&(*x as i32)) && (e.y1..=e.y2).contains(&(*y as i32)));
    let edge = if behind_bar {
        height * 3 / 10
    } else {
        110.min(height / 6)
    };
    let (direction, y) = if bottom - e.cy <= edge {
        ("down", bottom - height / 3)
    } else if e.cy - top <= edge {
        ("up", top + height * 9 / 20)
    } else {
        return None;
    };
    Some(AgentAction::Scroll {
        x: e.cx as f64,
        y: y as f64,
        direction: direction.into(),
        amount: ((f64::from(height) * geom.logical_height * 0.00042).round() as i64).clamp(75, 560),
    })
}

fn resolve_fields(
    snapshot: &AxSnapshot,
    fields: &[FieldEdit],
) -> Result<Vec<(ReadableElement, AgentAction)>> {
    let mut out = Vec::with_capacity(fields.len());
    for edit in fields {
        let el = snapshot
            .elements
            .iter()
            .find(|e| e.id == edit.id)
            .context("无障碍控件已失效，请使用最新画面的 id")?;
        let (x, y) = (el.cx as f64, el.cy as f64);
        ensure!(
            el.enabled
                && el.value != "[secure]"
                && valid_point(x, y)
                && snapshot.web.as_ref().is_none_or(|w| w.contains(x, y)),
            "目标控件已变化或不允许批量写入"
        );
        let target = if el.title.is_empty() {
            el.id.clone()
        } else {
            el.title.clone()
        };
        let action = match el.role.as_str() {
            "AXSlider" => AgentAction::Fill {
                x,
                y,
                target,
                replace: true,
                content: kernel::edit::slider_value(snapshot, el, &edit.value)?.to_string(),
            },
            "AXPopUpButton" => AgentAction::Select {
                x,
                y,
                target,
                option: edit.value.clone(),
            },
            "AXTextField" | "AXTextArea" | "AXSearchField" | "AXIncrementor" => AgentAction::Fill {
                x,
                y,
                target,
                content: edit.value.clone(),
                replace: true,
            },
            _ => anyhow::bail!("目标控件已变化，批量操作限独立文本框、原生下拉框或滑块"),
        };
        out.push((el.clone(), action));
    }
    Ok(out)
}

pub(super) struct Observation<'a> {
    pub desktop: Option<&'a mut desktop::Desktop>,
    pub geom: DisplayGeometry,
    pub jpeg: &'a [u8],
    pub audio: Option<&'a [u8]>,
    pub context: &'a str,
    pub settings: &'a Settings,
    pub research: Option<&'a research::Research>,
    pub copies: &'a [verbatim::Binding],
}
impl Execution {
    pub(super) async fn execute_proposal(
        &self,
        inv: &ToolInvocation,
        review: &mut feedback::Review,
        bound: Option<Binding<'_>>,
        step: Observation<'_>,
    ) -> Result<(String, bool, bool, Option<f64>)> {
        let Observation {
            geom,
            jpeg,
            audio,
            context,
            settings,
            ..
        } = step;
        protected::guard(self.observation.lock().as_ref(), context, &inv.action)?;
        if let AgentAction::SiteSearch { x, y } = inv.action {
            return self.search_in_page(x, y, step).await;
        }
        let AgentAction::Form { fields } = &inv.action else {
            review.guard(&inv.action, self.observation.lock().as_ref())?;
            if self
                .observation
                .lock()
                .as_ref()
                .is_some_and(|s| self.verified_choices.lock().guarded(s, &inv.action))
            {
                anyhow::bail!("目标控件已变化，当前状态已经读回正确，未重复切换。若确需改正，用 gui_form 明确指定新的 on/off 状态");
            }
            return self
                .execute_bound((inv, bound), geom, jpeg, audio, context, settings)
                .await;
        };
        ensure!(
            settings.operating_mode == OperatingMode::Live && settings.enable_ax_tree,
            "当前页面未发现可用的表单树，请通过坐标填写"
        );
        let (plan, choices) = {
            let view = self.observation.lock();
            let s = view
                .as_ref()
                .context("当前页面未发现可用的表单树，请通过坐标填写")?;
            let (rest, choices) = checks::partition(s, fields)?;
            rows::guard(s, &rest)?;
            let plan = resolve_fields(s, &rest)?;
            for (element, action) in &plan {
                if element.role == "AXSlider" {
                    ensure!(
                        self.scope.unrestricted()
                            && step.copies.is_empty()
                            && self.marked.is_none(),
                        "本次操作不允许调节滑块"
                    );
                    kernel::edit::Assignment::bind_slider(&self.ax, s, action)?;
                }
                review.guard(action, Some(s))?;
            }
            (plan, choices)
        };
        #[cfg(feature = "desktop-check")]
        eprintln!("FORM {} fields {} choices", plan.len(), choices.len());
        let _form_priority = self.ax.prioritize_input();
        let mut done = Vec::with_capacity(plan.len());
        let mut protected = Vec::new();
        for (el, action) in plan {
            self.check()?;
            // The flat form protocol contains independent fields. A
            // protected field has no receipt and does not consume an input.
            if let Err(error) = self
                .watch
                .protect(self.observation.lock().as_ref(), &action)
            {
                if !error.is::<continuity::Attention>() {
                    return Err(error);
                }
                protected.push(
                    if !el.title.is_empty()
                        && el.title.chars().count() <= 32
                        && context.contains(&el.title)
                        && !brain::sensitive(&el.title)
                    {
                        format!("「{}」", el.title)
                    } else {
                        format!("第 {} 个字段", done.len() + protected.len() + 1)
                    },
                );
                continue;
            }
            let (x, y) = geom.norm_to_logical(el.cx as f64, el.cy as f64);
            let id = el.id.clone();
            let scalar = el.role == "AXSlider";
            let binding = step.copies.iter().find(|b| b.id() == el.id).cloned();
            let ax = self.ax.clone();
            let token = self.token.clone();
            let matches = tokio::task::spawn_blocking(move || {
                let _pass = bridge::PillPassThrough::acquire();
                ax.check_field_for_edit(&el, x, y, &token)?;
                if binding.is_some_and(|b| !b.validates(geom)) {
                    return Err("原文位置或内容已变化");
                }
                Ok(())
            })
            .await?;
            if let Err(why) = matches {
                // Recheck the window before reacquiring a covered field.
                let cover = tokio::task::spawn_blocking(move || {
                    let _pass = bridge::PillPassThrough::acquire();
                    doudive_macos_sys::hit_test(x, y).map(|h| h.pid)
                })
                .await?;
                if let Some(pid) = cover {
                    self.guard_cover(pid, x, y).await?;
                }
                anyhow::bail!("目标控件刚刚移动或被遮挡 ({id} · {why})，已核对 {:?}。请先检查弹窗或滚动位置，只继续未完成项",done);
            }
            let item = ToolInvocation {
                call_id: inv.call_id.clone(),
                name: if scalar {
                    "gui_form_range"
                } else if matches!(action, AgentAction::Select { .. }) {
                    "gui_select"
                } else {
                    "gui_fill"
                }
                .into(),
                arguments_raw: String::new(),
                action,
            };
            let result = self
                .execute_bound(
                    (
                        &item,
                        step.copies.iter().find(|b| b.id() == id).map(Binding::Copy),
                    ),
                    geom,
                    jpeg,
                    audio,
                    context,
                    settings,
                )
                .await;
            let result = match result {
                Err(err) if err.is::<doudive_macos_sys::input::SelectionCovered>() => {
                    if step.research.is_none() {
                        review.record(&item.action);
                    }
                    done.push(id);
                    return Err(err.context(format!(
                        "已核对 {:?}，最后一项选中后被遮挡。先核实新画面并处理弹窗，不得重放。",
                        done
                    )));
                }
                other => other?,
            };
            if result.0.starts_with("Opened dropdown") {
                return Ok((
                    format!("{} Confirmed ids: {:?}", result.0, done),
                    false,
                    true,
                    result.3,
                ));
            }
            // A later field can move or open a modal. Preserve only
            // successfully executed edits, including this batch's prefix.
            if result.2 && step.research.is_none() {
                review.record(&item.action);
            }
            done.push(id);
        }
        self.execute_choices(inv, step, &choices, &mut done).await?;
        if !protected.is_empty() {
            bridge::append_log(&format!(
                "已核对 {} 项，跳过保留项：{}",
                done.len(),
                protected.join("、")
            ));
        }
        Ok((
            format!(
                "Verified {} fields: {}. Check updated screen before continuing.{}",
                done.len(),
                done.join(","),
                checks::summary(&choices)
            ),
            false,
            true,
            None,
        ))
    }
}

pub(super) struct Removal {
    pub(super) key: ReadableElement,
    // A clear description of the actual row, shown only to the user.
    #[allow(dead_code)]
    pub(super) consent: Option<String>,
}
fn is_removal(s: &str) -> bool {
    ["移除", "删掉", "删除", "delete", "remove"]
        .iter()
        .any(|t| s.to_lowercase().contains(t))
}

fn is_row(s: &str) -> bool {
    (s.contains('行') && !s.contains("执行")) || s.to_ascii_lowercase().contains("row")
}
fn removal_clauses(goal: &str) -> Vec<&str> {
    goal.split(['。', '；', ';', '，', ',', '\n', '!', '！'])
        .filter(|s| {
            let lower = s.to_ascii_lowercase();
            is_removal(s)
                && ![
                    "不要", "别", "不可", "无需", "勿", "不许", "不能", "禁止", "不得", "do not",
                    "don't", "never",
                ]
                .iter()
                .any(|p| lower.contains(p))
        })
        .collect()
}
/// A row button often has the same label and screen position as the next
/// row after deletion. A name match alone must never authorize a second
/// click. Bind it to a distinct value on this row and the requested clause.
pub(super) fn row_removal(
    snapshot: &AxSnapshot,
    action: &AgentAction,
    hit: Option<&doudive_macos_sys::HitTarget>,
    goal: &str,
) -> Result<Option<Removal>> {
    let (x, y, target) = match action {
        AgentAction::Click { x, y, target } | AgentAction::DoubleClick { x, y, target } => {
            (*x, *y, target)
        }
        _ => return Ok(None),
    };
    let label = hit.map(|h| h.label.as_str()).unwrap_or("");
    if !is_removal(target) && !is_removal(label) {
        return Ok(None);
    }
    let mut buttons = snapshot
        .elements
        .iter()
        .filter(|e| e.enabled && e.role == "AXButton" && is_removal(&e.title));
    if !is_row(label) && !is_row(target) && !buttons.clone().any(|e| is_row(&e.title)) {
        return Ok(None);
    }
    let Some(button) = buttons.find(|e| {
        (e.x1 as f64..=e.x2 as f64).contains(&x) && (e.y1 as f64..=e.y2 as f64).contains(&y)
    }) else {
        anyhow::bail!("目标控件已变化，移除位置不在当前表格按钮内。请按可见行标识重新核对")
    };
    ensure!(
        matches!(action, AgentAction::Click { .. })
            && hit.is_some_and(|h| h.pid == snapshot.app_pid
                && h.role == "AXButton"
                && h.matches_name(&button.title)),
        "目标控件已变化，未确认该行的移除按钮"
    );
    let relevant = removal_clauses(goal);
    let ask = relevant.is_empty()
        && !is_removal(goal)
        && source_pane::requested(goal)
        && ![
            "只读",
            "不修改",
            "只填空",
            "不可",
            "不要改动",
            "不允许",
            "保留全部",
            "保留所有",
            "禁止",
            "leave all",
            "no changes",
        ]
        .iter()
        .any(|s| goal.contains(s));
    ensure!(ask || !relevant.is_empty(), "未指定要移除的行，已停止");
    let mut keys = snapshot.elements.iter().filter(|e| {
        if !e.enabled
            || !matches!(
                e.role.as_str(),
                "AXTextField" | "AXTextArea" | "AXPopUpButton"
            )
            || (e.cy - button.cy).abs() > 10
            || e.value == "[secure]"
            || e.value.chars().count() < 3
        {
            return false;
        }
        let name = e.value.trim();
        name.chars().any(|c| c.is_alphabetic())
            && if ask {
                // A webpage is not authorization. It can identify the
                // proposed record for an explicit confirmation, but only
                // when a visible source line refers to that unique record.
                (3..=32).contains(&name.chars().count())
                    && !name.chars().any(|c| {
                        c.is_control()
                            || ['…', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}'].contains(&c)
                    })
                    && snapshot.elements.iter().any(|line| {
                        line.role == "AXStaticText"
                            && line.title.contains(name)
                            && is_removal(&line.title)
                            && ![
                                "不要移除",
                                "不要删除",
                                "不得",
                                "不许",
                                "禁止",
                                "别移除",
                                "不可",
                                "无需",
                                "切勿",
                                "不要删",
                            ]
                            .iter()
                            .any(|w| line.title.contains(w))
                    })
            } else {
                relevant.iter().any(|clause| clause.contains(name))
            }
            && snapshot
                .elements
                .iter()
                .filter(|f| f.role == e.role && f.value == e.value)
                .count()
                == 1
    });
    let key = keys.next().context(
        "目标控件已变化，当前行与要移除的记录不符。若原记录已消失不要再点，请继续其他操作",
    )?;
    // For goals mentioning several records, a key explicitly associated
    // with the proposed removal may not belong to a different visible row.
    let mismatch = snapshot.elements.iter().any(|e| {
        e.role == "AXTextField"
            && (e.cy - button.cy).abs() > 10
            && e.value.chars().count() >= 3
            && e.value.chars().any(char::is_alphabetic)
            && target.contains(&e.value)
    });
    ensure!(!mismatch, "目标控件已变化，行标识与按钮不在同一行");
    Ok(Some(Removal {
        consent: ask.then(|| format!("「{}」", key.value.trim())),
        key: key.clone(),
    }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    pub(crate) fn control(role: &str, title: &str, cx: i32, cy: i32) -> ReadableElement {
        ReadableElement {
            occluded: false,
            id: format!("e{cx}{cy}"),
            role: role.into(),
            title: title.into(),
            value: String::new(),
            enabled: true,
            focused: false,
            checked: None,
            cx,
            cy,
            x1: cx - 40,
            x2: cx + 40,
            y1: cy - 10,
            y2: cy + 10,
        }
    }
    pub(crate) fn view(elements: Vec<ReadableElement>) -> AxSnapshot {
        AxSnapshot {
            app_pid: 13,
            app_name: "Test".into(),
            elements,
            web: Some(doudive_macos_sys::WebPage {
                in_dialog: false,
                origin: "https://example.com".into(),
                title: "Test".into(),
                bounds: [0, 100, 1000, 1000],
            }),
            document: None,
            incomplete: false,
            elapsed_ms: 0.,
        }
    }
    #[test]
    fn tag_structure_is_evidence_only_with_both_live_observations() {
        let mut field = control("AXTextField", "Add tags", 320, 250);
        field.x1 = 220;
        field.x2 = 700;
        field.id = "f".into();
        let target = "+ Partner License";
        let button = control("AXButton", target, 345, 308);
        let mut s = view(vec![
            field,
            button.clone(),
            control("AXButton", "+ Local Service", 504, 306),
        ]);
        let check = |s: &AxSnapshot, label: &str| {
            let a = AgentAction::Click {
                x: 345.,
                y: 307.,
                target: target.into(),
            };
            crate::safety::tag_editor(
                &a,
                &doudive_macos_sys::HitTarget {
                    role: "AXButton".into(),
                    pid: s.app_pid,
                    label: label.into(),
                },
                s,
            )
        };
        assert!(check(&s, target));
        assert!(!check(&s, "+ Grant permission"));
        s.elements[1].occluded = true;
        assert!(!check(&s, target));
        s.elements[1].occluded = false;
        s.elements[0].title = "Full access".into();
        assert!(!check(&s, target));
        s.elements[0].title = "选择标签".into();
        assert!(check(&s, target));
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(!check(&s, target));
        s.web.as_mut().unwrap().in_dialog = false;
        s.elements.push(button);
        assert!(!check(&s, target));
    }
    #[test]
    fn spoken_fill_uses_visible_fields_and_rejects_partial_or_crossed_batches() {
        let scene = view(vec![
            control("AXTextField", "收件人", 100, 280),
            control("AXStaticText", "地址", 160, 360),
            control("AXTextField", "所在城市", 100, 510),
            control("AXTextArea", "摘要", 620, 650),
            control("AXButton", "核对", 830, 780),
        ]);
        let raw = "请把收件人写成林溪，小溪的溪，所在城市改为南京，摘要写尽快核对地址";
        let full = [
            ("收件人输入框", "林溪"),
            ("所在城市", "南京"),
            ("摘要", "尽快核对地址"),
        ];
        assert!(unverified_dictation(&view(vec![]), raw, &full));
        assert!(!unverified_dictation(&scene, raw, &full));
        assert!(unverified_dictation(&scene, raw, &full[1..]));
        assert!(unverified_dictation(
            &scene,
            raw,
            &[full[0], full[1], full[2], full[0]]
        ));
        assert!(unverified_dictation(
            &scene,
            raw,
            &[("收件人", "林希"), full[1], full[2]]
        ));
        assert!(unverified_dictation(
            &scene,
            raw,
            &[("收件人", "南京"), ("所在城市", "林溪"), full[2]]
        ));
        assert!(!unverified_dictation(&scene, "收件人填林溪", &full[..1]));
        assert!(!unverified_dictation(
            &scene,
            "摘要写编号三零七",
            &[("摘要", "307")]
        ));
        assert!(!unverified_dictation(&scene, "在这里写林溪", &full[..1]));
        assert!(unverified_dictation(
            &scene,
            "收件人填林溪，摘要保持不动",
            &full[..1]
        ));
    }
    #[test]
    fn checkbox_label_never_targets_the_previous_row_or_blank_space() {
        let mut item = control("AXCheckBox", "包括差旅交通", 620, 820);
        item.checked = Some(false);
        item.x1 = 380;
        item.x2 = 860;
        let mut other = control("AXCheckBox", "", 500, 610);
        other.checked = Some(false);
        other.value = "发票清单.pdf".into();
        let mut s = view(vec![item.clone(), other]);
        let click = |target: &str, y: f64| AgentAction::Click {
            x: 500.,
            y,
            target: target.into(),
        };
        assert_eq!(
            choice_for_click(&click("包括差旅交通 CheckBox", 645.), &s)
                .unwrap()
                .unwrap()
                .cy,
            820
        );
        assert!(choice_for_click(&click("包括差旅交通", 610.), &s).is_err());
        assert!(choice_for_click(&click("交通勾选框", 610.), &s).is_err());
        assert!(choice_for_click(&click("发票", 610.), &s).is_err());
        assert!(choice_for_click(&click("不同文件.pdf", 610.), &s).is_err());
        assert!(choice_for_click(&click("包括差旅交通", 240.), &s).is_err());
        assert!(choice_for_click(&click("查看详情", 650.), &s)
            .unwrap()
            .is_none());
        assert_eq!(
            choice_for_click(&click("发票清单.pdf", 609.), &s)
                .unwrap()
                .unwrap()
                .cy,
            610
        );
        s.elements.push(item);
        assert!(choice_for_click(&click("包括差旅交通", 820.), &s).is_err());
    }

    #[test]
    fn switch_under_a_header_needs_a_new_screen_before_clicking() {
        let mut item = control("AXSwitch", "", 908, 271);
        item.value = "使用独立账户".into();
        item.checked = Some(false);
        let mut s = view(vec![item.clone()]);
        let click = AgentAction::Click {
            x: 908.,
            y: 271.,
            target: "使用独立账户 开关".into(),
        };
        assert!(choice_for_click(&click, &s).unwrap().is_some());
        s.elements[0].enabled = false;
        s.elements[0].occluded = true;
        assert!(choice_for_click(&click, &s).is_err());
        let geom = DisplayGeometry {
            logical_width: 1230.,
            logical_height: 840.,
            ..Default::default()
        };
        assert!(
            matches!(edge_scroll(&click,&s,geom),Some(AgentAction::Scroll{direction,..}) if direction=="up")
        );
    }
    #[test]
    fn prefer_current_named_button_even_after_magnification() {
        let mut s = view(vec![control("AXButton", "偏好设置", 740, 790)]);
        let at = |name: &str| AgentAction::Click {
            x: 150.,
            y: 230.,
            target: name.into(),
        };
        let mut a = at("偏好设置");
        locate_button(&mut a, &s, false).unwrap();
        assert_eq!(a, at("偏好设置"));
        locate_button(&mut a, &s, true).unwrap();
        assert!(matches!(
            a,
            AgentAction::Click {
                x: 740.,
                y: 790.,
                ..
            }
        ));
        let mut named = at("e740790 偏好设置");
        locate_button(&mut named, &s, false).unwrap();
        assert_eq!(a, named);
        assert!(locate_button(&mut at("e34 偏好设置"), &s, true).is_err());
        s.elements[0].occluded = true;
        let mut b = at("偏好设置");
        locate_button(&mut b, &s, true).unwrap();
        assert_eq!(b, at("偏好设置"));
        s.elements[0].occluded = false;
        s.elements.push(control("AXButton", "偏好设置", 800, 550));
        locate_button(&mut b, &s, true).unwrap();
        assert_eq!(b, at("偏好设置"));
    }
    #[test]
    fn never_move_to_an_ambiguous_or_partial_button_label() {
        let mut v = view(vec![control("AXButton", "下一步", 700, 720)]);
        let click = |t: &str| AgentAction::Click {
            x: 689.,
            y: 540.,
            target: t.into(),
        };
        assert!(button_anchor(&click("e777 下一步"), &v).is_some());
        assert!(button_anchor(&click("e777"), &v).is_none());
        assert!(button_anchor(&click("下一"), &v).is_none());
        v.elements.push(control("AXButton", "下一步", 700, 880));
        assert!(button_anchor(&click("下一步"), &v).is_none());
    }
    #[test]
    fn reveal_only_the_obstructed_edge_of_the_requested_column() {
        let mut v = view(vec![control("AXButton", "下一页", 860, 967)]);
        let a = AgentAction::Click {
            x: 860.,
            y: 967.,
            target: "下一页".into(),
        };
        let g = DisplayGeometry {
            logical_height: 900.,
            ..Default::default()
        };
        assert!(
            matches!(edge_scroll(&a,&v,g),Some(AgentAction::Scroll{x,y,direction,..}) if x==860. && y<800. && direction=="down")
        );
        v.elements[0].cy = 680;
        assert!(edge_scroll(&a, &v, g).is_none());
    }
    #[test]
    fn recover_at_a_sticky_header_without_retargeting_another_column() {
        let mut button = control("AXButton", "新建包裹", 470, 261);
        button.occluded = true;
        button.enabled = false;
        let v = view(vec![button]);
        let click = |x| AgentAction::Click {
            x,
            y: 261.,
            target: "新建包裹".into(),
        };
        let geom = DisplayGeometry::default();
        assert!(
            matches!(edge_scroll(&click(470.),&v,geom),Some(AgentAction::Scroll{direction,x,y,..}) if direction=="up" && x==470. && y>350.)
        );
        assert!(edge_scroll(&click(755.), &v, geom).is_none());
    }

    #[test]
    fn unfocused_search_waits_only_for_its_modal_results() {
        let mut s = view(vec![
            control("AXTextField", "按名称查找", 510, 427),
            control("AXStaticText", "正在查询目录…", 510, 532),
        ]);
        assert!(!pending_options(&s));
        s.web.as_mut().unwrap().in_dialog = true;
        assert!(pending_options(&s));
        s.elements[1].cy = 340;
        assert!(!pending_options(&s));
        s.elements[1].cy = 532;
        s.elements
            .push(control("AXRadioButton", "候选项", 390, 525));
        assert!(!pending_options(&s));
    }

    #[test]
    fn observe_pending_menu_then_bind_exact_unique_option() {
        let mut filter = control("AXTextField", "筛选城市", 420, 360);
        filter.focused = true;
        let mut v = view(vec![
            filter,
            control("AXStaticText", "正在查询…", 430, 410),
            control("AXStaticText", "南安", 220, 500),
        ]);
        assert!(pending_options(&v));
        v.elements[1].cx = 650;
        assert!(!pending_options(&v));
        let click = AgentAction::Click {
            x: 390.,
            y: 333.,
            target: "南安选项".into(),
        };
        assert!(option_anchor(&click, &v).is_none());
        v.elements[1].cx = 420;
        v.elements.push(control("AXOption", "南安新区", 430, 410));
        assert!(!pending_options(&v));
        assert!(option_anchor(&click, &v).is_none());
        v.elements.push(control("AXOption", "南安", 430, 460));
        assert_eq!(option_anchor(&click, &v).unwrap().cy, 460);
        v.elements.push(control("AXOption", "南安", 431, 490));
        assert!(option_anchor(&click, &v).is_none());
        v.elements.pop();
        v.elements.last_mut().unwrap().cy = 800;
        assert!(option_anchor(&click, &v).is_none());
        v.elements.last_mut().unwrap().cy = 80;
        assert!(option_anchor(&click, &v).is_none());
    }
    #[test]
    fn removal_needs_live_identity_and_a_unique_requested_row() {
        let mut key = control("AXPopUpButton", "类别", 310, 340);
        key.value = "例行盘点".into();
        let mut other = control("AXTextField", "标题", 310, 400);
        other.value = "保留记录".into();
        let mut v = view(vec![
            key,
            other,
            control("AXButton", "移除本行", 880, 338),
            control("AXButton", "移除本行", 880, 399),
        ]);
        let mut hit = doudive_macos_sys::HitTarget {
            pid: 13,
            role: "AXButton".into(),
            label: "移除本行".into(),
        };
        let action = AgentAction::Click {
            x: 880.,
            y: 338.,
            target: "移除本行".into(),
        };
        let goal = "移除例行盘点这条记录，保留另一个";
        assert!(row_removal(&v, &action, Some(&hit), goal)
            .unwrap()
            .is_some());
        assert!(row_removal(&v, &action, Some(&hit), "不要移除例行盘点").is_err());
        assert!(row_removal(&v, &action, Some(&hit), "移除保留记录").is_err());
        hit.pid += 1;
        assert!(row_removal(&v, &action, Some(&hit), goal).is_err());
        hit.pid -= 1;
        v.elements[1].value = "例行盘点".into();
        v.elements[1].role = "AXPopUpButton".into();
        assert!(row_removal(&v, &action, Some(&hit), goal).is_err());
    }
    #[test]
    fn source_data_can_request_a_confirmation_but_never_grant_removal() {
        let mut key = control("AXTextField", "名称", 420, 455);
        key.value = "节日物资配送".into();
        let mut s = view(vec![
            key,
            control("AXButton", "移除本行", 880, 455),
            control("AXStaticText", "移除节日物资配送", 148, 370),
        ]);
        let action = AgentAction::Click {
            x: 880.,
            y: 455.,
            target: "移除本行".into(),
        };
        let h = doudive_macos_sys::HitTarget {
            pid: 13,
            role: "AXButton".into(),
            label: "移除本行".into(),
        };
        let goal = "照左侧资料填写右侧清单";
        let check = |s: &AxSnapshot, g: &str| row_removal(s, &action, Some(&h), g);
        let pending = check(&s, goal).unwrap().unwrap();
        assert_eq!(pending.consent.as_deref(), Some("「节日物资配送」"));
        assert!(check(&s, "根据资料填写，不要移除").is_err());
        assert!(check(&s, "填写这份表单").is_err());
        assert!(check(&s, "按照资料只填空白").is_err());
        s.elements[2].title = "不要移除节日物资配送".into();
        assert!(check(&s, goal).is_err());
        s.elements[2].title = "移除办公物资配送".into();
        assert!(check(&s, goal).is_err());
    }
    #[test]
    fn fields_bind_to_current_editors_only() {
        let mut s = AxSnapshot {
            app_pid: 1,
            app_name: "Test".into(),
            elements: vec![ReadableElement {
                occluded: false,
                id: "e75".into(),
                role: "AXTextField".into(),
                title: "编号".into(),
                value: "旧".into(),
                enabled: true,
                focused: false,
                checked: None,
                cx: 112,
                cy: 220,
                x1: 100,
                x2: 124,
                y1: 210,
                y2: 230,
            }],
            web: None,
            document: None,
            incomplete: false,
            elapsed_ms: 0.,
        };
        let fields = vec![FieldEdit {
            id: "e75".into(),
            value: "123".into(),
        }];
        assert!(matches!(
            resolve_fields(&s, &fields).unwrap()[0].1,
            AgentAction::Fill { replace: true, .. }
        ));
        s.elements[0].role = "AXPopUpButton".into();
        assert!(matches!(
            resolve_fields(&s, &fields).unwrap()[0].1,
            AgentAction::Select { .. }
        ));
        s.elements[0].role = "AXButton".into();
        assert!(resolve_fields(&s, &fields).is_err());
        s.elements[0].role = "AXTextField".into();
        s.elements[0].value = "[secure]".into();
        assert!(resolve_fields(&s, &fields).is_err());
        s.elements[0].value = String::new();
        s.elements[0].id = "e81".into();
        assert!(resolve_fields(&s, &fields).is_err());
    }
}
