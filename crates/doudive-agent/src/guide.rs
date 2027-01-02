//! A location question is handled on a read-only path even in Live mode.
//! Prefer one named, visible accessibility element. If the name is absent
//! or ambiguous, ask the visual model about the current frame, without
//! exposing an input or navigation tool.
use super::*;
use crate::openai_live_runner::SceneDrift;
use crate::presentation::target::same_region;
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use serde::Deserialize;
#[path = "guide/follow.rs"]
pub(super) mod follow;
#[path = "guide/visual.rs"]
mod visual;

pub(super) use crate::presentation::MarkerStyle as Style;

pub(crate) use crate::presentation::intent::{
    clear_requested, clip_label, has, instruction, literal_instruction, quoted, quoted_tip,
    requested,
};

// Includes waiting for capture, AX, a possible remote request, and a
// visible receipt. A transport's own timeout covers only one of these.
pub(super) const MARKER_LIMIT: Duration = Duration::from_secs(10);

/// Bound at admission, before waiting for the inspector, screen or
/// provider. An old worker must not borrow the next turn's fresh grant.
struct MarkerRequest<'a> {
    ids: (u64, u64, u64),
    epoch: u64,
    share_epoch: u64,
    owner: Option<&'a AtomicBool>,
    local_probe: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    #[serde(default)]
    id: String,
    #[serde(default, rename = "box")]
    bounds: Option<[f64; 4]>,
    #[serde(default)]
    tip: String,
}
#[derive(Debug)]
struct Target {
    /// A visual estimate can be displayed, but never promoted to a
    /// retained control just because its box overlaps a real button.
    id: Option<String>,
    rect: [f64; 4],
    tip: String,
}

fn allowed(view: &AxSnapshot, rect: [f64; 4]) -> bool {
    let [l, t, r, b] = rect;
    if !valid_point(l, t)
        || !valid_point(r, b)
        || r - l < 2.
        || b - t < 2.
        || (r - l) * (b - t) > 350000.
    {
        return false;
    }
    let (x, y) = ((l + r) * 0.5, (t + b) * 0.5);
    if view.web.as_ref().is_some_and(|web| !web.contains(x, y)) {
        return false;
    }
    !view.elements.iter().any(|e| {
        e.value == "[secure]"
            && (e.x1 as f64..=e.x2 as f64).contains(&x)
            && (e.y1 as f64..=e.y2 as f64).contains(&y)
    })
}

fn box_for(el: &ReadableElement) -> [f64; 4] {
    [el.x1, el.y1, el.x2, el.y2].map(f64::from)
}
fn describe(el: &ReadableElement) -> String {
    let label = clip_label(&el.title);
    if label.is_empty() {
        return "这里".into();
    }
    if label.chars().count() > 14 {
        return label;
    }
    match el.role.as_str() {
        "AXTextArea" | "AXTextField" | "AXSearchField" => format!("在这里填写{label}"),
        "AXCheckBox" if el.checked == Some(false) => format!("在这里勾选{label}"),
        "AXCheckBox" if el.checked == Some(true) => format!("{label}已勾选"),
        "AXCheckBox" | "AXSwitch" => format!("在这里切换{label}"),
        _ => label,
    }
}

fn first_line_request(question: &str) -> bool {
    let plain = instruction(question);
    if quoted(&plain).is_some() {
        return false;
    }
    let plain = plain
        .split_whitespace()
        .collect::<String>()
        .to_ascii_lowercase();
    let head = plain
        .split(['，', ',', '。', '；', ';'])
        .next()
        .unwrap_or("");
    ["指向", "指出", "标出", "标记", "圈出", "指一下", "标一下"]
        .iter()
        .any(|v| {
            head.rsplit_once(v).is_some_and(|(_, target)| {
                matches!(
                    target,
                    "第一行"
                        | "首行"
                        | "文稿第一行"
                        | "文稿的第一行"
                        | "第一行文字"
                        | "第一行文本"
                        | "当前文稿第一行"
                        | "当前文稿的第一行"
                        | "textedit第一行"
                        | "textedit的第一行"
                )
            })
        })
}

fn named(question: &str, view: &AxSnapshot) -> Option<Target> {
    let text = instruction(question).to_lowercase();
    let explicit = match quoted(&text) {
        Some((_, name, rest)) if quoted(rest).is_none() => Some(name.trim()),
        Some(_) => return None,
        None => crate::presentation::target::location_name(&text),
    };
    let mut found = view.elements.iter().filter(|e| {
        let name = e.title.trim();
        !e.occluded
            && e.value != "[secure]"
            && !name.is_empty()
            && !name.contains('…')
            && match explicit {
                Some(exact) => name.to_lowercase() == exact,
                None => {
                    (2..=50).contains(&name.chars().count()) && text.contains(&name.to_lowercase())
                }
            }
            && !matches!(e.role.as_str(), "AXStaticText" | "AXGroup" | "AXWindow")
            && allowed(view, box_for(e))
    });
    let one = found.next()?;
    if found.next().is_some() {
        return None;
    }
    Some(Target {
        id: Some(one.id.clone()),
        rect: box_for(one),
        tip: quoted_tip(question).unwrap_or_else(|| describe(one)),
    })
}

fn needs_retry(view: &AxSnapshot, question: &str) -> bool {
    // WebKit can expose just the window title during its first AX walk.
    // Even that static text has an id. Let the renderer wake before paying
    // for a visual request, without blocking on every healthy observation.
    grounding::address_only(view)
        || view.incomplete
        || (view.web.is_none()
            || view.elements.iter().all(|el| el.role == "AXStaticText")
            || view.elapsed_ms > 110.0)
            && named(question, view).is_none()
}

fn resolve(value: Value, question: &str, view: &AxSnapshot) -> Option<Target> {
    let answer: Answer = serde_json::from_value(value).ok()?;
    let element = if answer.id.is_empty() {
        None
    } else {
        let mut all = view.elements.iter().filter(|e| e.id == answer.id);
        let one = all.next()?;
        if all.next().is_some() || one.occluded || one.value == "[secure]" {
            return None;
        }
        Some(one)
    };
    let rect = element.map(box_for).or(answer.bounds)?;
    if !allowed(view, rect) {
        return None;
    }
    let hint = clip_label(&answer.tip);
    Some(Target {
        id: element.map(|e| e.id.clone()),
        rect,
        tip: quoted_tip(question).unwrap_or_else(|| {
            if !hint.is_empty() {
                hint
            } else {
                element.map(describe).unwrap_or_else(|| "这里".into())
            }
        }),
    })
}

impl DoudiveRuntime {
    pub(super) fn clear_marks(&self) {
        self.clear_marker(None);
    }
    fn clear_mark_if_current(&self, epoch: u64) {
        self.clear_marker(Some(epoch));
    }
    fn clear_marker(&self, expected: Option<u64>) {
        let mut state = self.guide_anchor.lock();
        if expected.is_some_and(|id| id != self.current_guide_epoch()) {
            return;
        }
        self.guide_epoch.fetch_add(1, Ordering::AcqRel);
        state.take();
        #[cfg(test)]
        self.test_visible_marker.store(0, Ordering::Release);
        bridge::overlay_clear();
        bridge::ink_clear();
        bridge::agent_cursor_hide();
    }

    /// Resolve a single control or an unambiguous visual cue locally.
    /// Mixed instructions stay in the shared Responses loop.
    pub(crate) async fn try_native_marker(
        self: &Arc<Self>,
        question: &str,
        ids: (u64, u64, u64),
        share_epoch: u64,
        token: &AtomicBool,
    ) -> bool {
        let Some(style) = requested(question) else {
            return false;
        };
        if cfg!(test) {
            return false;
        }
        let epoch = self.guide_epoch.load(Ordering::Acquire);
        let result = self
            .locate(
                question.to_owned(),
                style,
                MarkerRequest {
                    ids,
                    epoch,
                    share_epoch,
                    owner: Some(token),
                    local_probe: true,
                },
            )
            .await;
        #[cfg(feature = "desktop-check")]
        if let Err(e) = &result {
            eprintln!("MARK verify failed: {e}");
        }
        if result.is_err() {
            self.clear_mark_if_current(epoch);
            return false;
        }
        self.guide_epoch.load(Ordering::Acquire) == epoch
            && self.marker_visible(epoch)
            && self.task_ledger.current_ids() == ids
    }

    pub(super) fn mark_request(
        self: &Arc<Self>,
        question: String,
        style: Style,
        stamp: focus::Stamp,
        session: Option<&AtomicBool>,
    ) {
        if stamp.occupied || stamp.paused {
            // An explicit side question can inspect, never interrupt or
            // redirect, a running task. Only display it if the goal and
            // screen under inspection are still current.
            self.clear_marks();
            let id = self.guide_epoch.load(Ordering::Acquire);
            let me = self.clone();
            let request = MarkerRequest {
                ids: self.task_ledger.current_ids(),
                epoch: id,
                share_epoch: self.task_ledger.share_epoch(),
                owner: None,
                local_probe: false,
            };
            self.rt_handle.spawn(async move {
                let deadline = tokio::time::Instant::now() + MARKER_LIMIT;
                let Ok(_guard) = tokio::time::timeout_at(deadline, me.inspection.lock()).await
                else {
                    if me.stamp() == stamp && me.current_guide_epoch() == id {
                        me.record_tip_quietly("标注等待超时，请稍后重试");
                    }
                    return;
                };
                if me.stamp() == stamp && me.guide_epoch.load(Ordering::Acquire) == id {
                    if stamp.paused {
                        me.ensure_capture();
                    }
                    let result =
                        tokio::time::timeout_at(deadline, me.locate(question, style, request))
                            .await
                            .unwrap_or_else(|_| {
                                Err(anyhow::anyhow!("标注超时，请检查画面或网络连接"))
                            });
                    if let Err(err) = result {
                        if me.stamp() == stamp && me.current_guide_epoch() == id {
                            me.clear_mark_if_current(id);
                            me.record_tip_quietly(&format!("未能标注 · {err}"));
                        }
                    }
                    if stamp.paused {
                        let slot = me.active_task.lock();
                        if !slot.stamp().occupied && me.voice_mode.lock().is_none() {
                            me.release_capture();
                        }
                    }
                }
            });
            return;
        }
        let origin = session.map_or(Origin::Typed, |s| Origin::Voice(s, stamp));
        self.start_work(
            origin,
            Some(question.clone()),
            move |job| async move {
                job.check()?;
                // A standalone locator owns a new, strictly read-only task.
                // Side questions above borrow the current task without
                // resetting a pause, a veto, or any sharing permission.
                let (task, rev) =
                    job.task_ledger
                        .begin_execution(&question, OperatingMode::Guide, &job.token)?;
                let ids = (task, rev, 1);
                let share_epoch = job.task_ledger.share_epoch();
                job.check()?;
                job.task_ledger
                    .set_working_stage(crate::task_ledger::SanitizedStage::Guiding);
                let id = job.current_guide_epoch();
                job.runtime
                    .locate(
                        question,
                        style,
                        MarkerRequest {
                            ids,
                            epoch: id,
                            share_epoch,
                            owner: Some(&job.token),
                            local_probe: false,
                        },
                    )
                    .await?;
                job.check()?;
                ensure!(
                    job.current_guide_epoch() == id
                        && job.marker_visible(id)
                        && job
                            .task_ledger
                            .finish_native_point(ids, share_epoch, &job.token),
                    "未确认当前标注已显示"
                );
                Ok(())
            },
            false,
        );
    }

    fn marker_visible(&self, epoch: u64) -> bool {
        #[cfg(test)]
        if self.test_ax_override.lock().is_some() {
            return self.test_visible_marker.load(Ordering::Acquire) == epoch;
        }
        bridge::visible_marker() == epoch
    }

    async fn locate(
        self: &Arc<Self>,
        question: String,
        style: Style,
        request: MarkerRequest<'_>,
    ) -> Result<()> {
        let MarkerRequest {
            ids,
            epoch,
            share_epoch,
            owner,
            local_probe,
        } = request;
        let remember = owner.is_some();
        let current = || {
            !owner.is_some_and(|token| token.load(Ordering::Acquire))
                && self.current_guide_epoch() == epoch
                && self.task_ledger.current_ids() == ids
                && !self.task_ledger.is_hard_stopped()
        };
        ensure!(current(), "标注任务已停止或切换");
        let start = Instant::now();
        let settings = self.settings.read().clone();
        let (frame, _) = self.grab_frame().await?;
        let geom = frame.geometry;
        let surface = crate::openai_live_runner::ReadSurface::bind(self, Some(geom), share_epoch)?;
        let validate = || -> Result<()> {
            ensure!(current(), "标注任务已停止或切换");
            surface.validate(self)
        };
        #[cfg(test)]
        let synthetic = self.test_ax_override.lock().clone();
        #[cfg(not(test))]
        let synthetic: Option<Arc<AxSnapshot>> = None;
        validate()?;
        let (pid, app) = synthetic
            .as_ref()
            .map(|ax| (ax.app_pid, ax.app_name.clone()))
            .or_else(bridge::frontmost_app_info)
            .context("请将要看的窗口放在前面")?;
        ensure!(surface.front_pid() == Some(pid), SceneDrift::App);
        #[cfg(feature = "desktop-check")]
        if let Some(test) = *self.fixture_pid.lock() {
            ensure!(test == pid, "测试窗口失去焦点");
        }
        let ax_enabled = settings.enable_ax_tree;
        let simulated = synthetic.is_some();
        let window = tokio::task::spawn_blocking(move || {
            if simulated {
                None
            } else {
                focus::Surface::capture(ax_enabled)
            }
        });
        let mut handles = AxEngine::new().with_native_container(bridge::native_container);
        let ax = handles.clone();
        let question_for_ax = question.clone();
        let mut view = tokio::task::spawn_blocking(move || {
            if let Some(view) = synthetic {
                return (*view).clone();
            }
            if !ax_enabled {
                return AxSnapshot {
                    app_name: app,
                    app_pid: pid,
                    elements: vec![],
                    web: None,
                    document: None,
                    incomplete: false,
                    elapsed_ms: 0.,
                };
            }
            let first = ax.observe_frontmost_with_hint(Some(pid), Some(&app), geom, 88);
            if !local_probe && needs_retry(&first, &question_for_ax) {
                // This full read already gives lazily activated renderers
                // their wake interval. Do not add another fixed delay.
                ax.retry_frontmost_with_hint(Some(pid), Some(&app), geom, 150)
            } else {
                first
            }
        })
        .await?;
        if self.guide_epoch.load(Ordering::Acquire) != epoch {
            return Ok(());
        }
        let window = window.await?;
        // An explicit request for the first line of the focused editor
        // should not require a visual round trip. This box is display-only.
        // Never turn its location into a follow-up click handle.
        let mut local = None;
        if ax_enabled && view.app_pid == pid && view.web.is_none() && first_line_request(&question)
        {
            let mut rect = None;
            #[cfg(test)]
            if simulated {
                rect = self
                    .test_scene_override
                    .lock()
                    .as_ref()
                    .filter(|s| {
                        !s.focus_ambiguous
                            && s.front_bundle.as_deref() == Some("com.apple.TextEdit")
                            && s.front_pid == Some(pid)
                            && s.window_id.is_some()
                    })
                    .and_then(|s| s.first_line_rect);
            }
            if let Some(w) = window.as_ref().filter(|w| w.pid_value() == pid).cloned() {
                rect = tokio::time::timeout(
                    Duration::from_millis(380),
                    tokio::task::spawn_blocking(move || w.editor_line(geom)),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            }
            if let Some(rect) = rect.filter(|r| allowed(&view, *r)) {
                local = Some(Target {
                    id: None,
                    rect,
                    tip: quoted_tip(&question).unwrap_or_else(|| "第一行".into()),
                });
            }
        }
        if local.is_none() {
            local = named(&question, &view);
        }
        if local.is_none()
            && view.app_pid == pid
            && window.as_ref().is_some_and(|w| w.pid_value() == pid)
            && !crate::task_ledger::is_privacy_blocked_bundle(
                bridge::frontmost_bundle_id().as_deref(),
            )
        {
            let clip = window.as_ref().and_then(|w| w.bounds(geom));
            local = visual::probe(question.clone(), frame.clone(), view.clone(), clip).await;
        }
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "MARK local={} incomplete={} controls={}",
            local.is_some(),
            view.incomplete,
            view.elements.len()
        );
        if local_probe {
            let Some(t) = &local else {
                return Ok(());
            };
            if view.incomplete && t.id.is_some() {
                // Some apps time out reading an unrelated attribute. Never
                // downgrade a named, visible native control to a model guess.
                // A second hit has to identify the exact same retained object.
                if view.web.is_some() || view.document.is_some() {
                    return Ok(());
                }
                let Some(el) = view.elements.iter().find(|e| t.id.as_ref() == Some(&e.id)) else {
                    return Ok(());
                };
                let Some(object) = handles.control_identity(el) else {
                    return Ok(());
                };
                let role = el.role.clone();
                let name = el.title.clone();
                let center = geom.norm_to_logical(el.cx as f64, el.cy as f64);
                if !tokio::task::spawn_blocking(move || {
                    object.visible_at(center, pid, &role, &name)
                })
                .await?
                {
                    return Ok(());
                }
            }
        }
        let local_only = local.is_some();
        #[cfg(feature = "desktop-check")]
        let read_ms = start.elapsed().as_millis();
        let mut target = if let Some(t) = local {
            t
        } else {
            ensure!(self.has_active_model_key(&settings), "请先配置当前模型密钥");
            let client = self.ark.read().clone();
            let raw = frame.clone();
            let jpeg =
                tokio::task::spawn_blocking(move || encode_frame_jpeg(&raw, 1560, 82)).await??;
            validate()?;
            bridge::set_status(PillStatusCode::Thinking, "Working · 等待视觉定位");
            let result = client
                .locate(
                    settings.effective_action_model(),
                    &question,
                    &view.to_prompt_text(150),
                    &jpeg,
                )
                .await?;
            resolve(result, &question, &view).context("当前画面里没找到明确的位置")?
        };
        if self.guide_epoch.load(Ordering::Acquire) != epoch {
            return Ok(());
        }
        // A remote result describes an earlier observation. A single
        // control can move without materially changing the whole frame.
        // Re-find that exact object, never a recycled ID or a namesake.
        // The synchronous local path already has a fresh observation.
        if !local_only && ax_enabled && !simulated {
            let ax = handles.isolated_read();
            let (fresh, ax) = tokio::task::spawn_blocking(move || {
                let s = ax.retry_frontmost_with_hint(Some(pid), None, geom, 150);
                (s, ax)
            })
            .await?;
            if self.guide_epoch.load(Ordering::Acquire) != epoch {
                return Ok(());
            }
            ensure!(
                fresh.app_pid == pid
                    && view.document.as_ref().is_none_or(|old| fresh
                        .document
                        .as_ref()
                        .is_some_and(|new| old.same_page(new)))
                    && view
                        .web
                        .as_ref()
                        .is_none_or(|old| fresh.web.as_ref().is_some_and(|new| old.origin
                            == new.origin
                            && old.in_dialog == new.in_dialog)),
                SceneDrift::Page
            );
            if let Some(id) = &target.id {
                let original = view
                    .elements
                    .iter()
                    .find(|e| &e.id == id)
                    .context("未找到原控件")?;
                let identity = handles
                    .control_identity(original)
                    .context("无法核实原控件，未标记")?;
                let current = fresh
                    .elements
                    .iter()
                    .find(|e| {
                        e.role == original.role
                            && e.title == original.title
                            && e.checked == original.checked
                            && e.enabled == original.enabled
                            && !e.occluded
                            && e.value != "[secure]"
                            && identity.matches(&ax, e)
                    })
                    .context(SceneDrift::Target)?;
                target.rect = box_for(current);
                target.id = Some(current.id.clone());
            } else if let Some(named) = named(&question, &fresh) {
                // A renderer may have exposed a uniquely named control
                // since the first read. Pure pixel boxes never become anchors.
                target = named;
            }
            ensure!(allowed(&fresh, target.rect), "目标已不可见，未标记");
            handles = ax;
            view = fresh;
        }
        let latest = self.frames.latest().context("屏幕不可用")?;
        ensure!(latest.geometry == geom, SceneDrift::Display);
        ensure!(
            simulated || bridge::frontmost_app_info().is_some_and(|a| a.0 == pid),
            SceneDrift::App
        );
        ensure!(
            (target.id.is_some() || same_region(&frame, &latest, target.rect))
                && doudive_vision::luma_diff_ratio(&frame.luma_sig, &latest.luma_sig) < 0.12,
            SceneDrift::Target
        );
        let checked = window.clone();
        if !simulated
            && !tokio::task::spawn_blocking(move || {
                checked.as_ref().is_some_and(focus::Surface::current)
            })
            .await?
        {
            anyhow::bail!(SceneDrift::Window);
        }
        if let Some(doc) = view.document.clone() {
            ensure!(
                tokio::task::spawn_blocking(move || doc.is_current()).await?,
                SceneDrift::Page
            );
        }
        if self.guide_epoch.load(Ordering::Acquire) != epoch {
            return Ok(());
        }
        let [x1, y1, x2, y2] = target.rect;
        let (l, t) = geom.norm_to_logical(x1, y1);
        let (r, b) = geom.norm_to_logical(x2, y2);
        let obstacles = view
            .elements
            .iter()
            .filter(|e| {
                !e.occluded
                    && box_for(e) != target.rect
                    && e.x1 < e.x2
                    && e.y1 < e.y2
                    && !matches!(e.role.as_str(), "AXGroup" | "AXWindow")
            })
            .map(|e| {
                let [x1, y1, x2, y2] = box_for(e);
                let (l, t) = geom.norm_to_logical(x1, y1);
                let (r, b) = geom.norm_to_logical(x2, y2);
                [l, t, r, b]
            })
            // A dense page may only have room for the caption several
            // rows away. Keep every visible obstacle in the AX budget.
            .take(192)
            .collect::<Vec<_>>();
        let saved = if remember && settings.operating_mode == OperatingMode::Live && ax_enabled {
            window.and_then(|w| follow::Anchor::new(epoch, geom, w, &view, &handles, &target))
        } else {
            None
        };
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "MARK elements={} has_id={} linked={}",
            view.elements.len(),
            target.id.is_some(),
            saved.is_some()
        );
        validate()?;
        if remember {
            ensure!(
                !self.task_ledger.is_speech_frozen() && !self.task_ledger.is_paused(),
                "用户正在接管，已停止标注"
            );
        }
        if !self.publish_mark(saved, epoch, || {
            let label = if style.needs_caption(&question) {
                &target.tip
            } else {
                ""
            };
            #[cfg(test)]
            if simulated {
                if !self
                    .test_scene_override
                    .lock()
                    .as_ref()
                    .is_some_and(|s| s.suppress_marker_receipt)
                {
                    self.test_visible_marker.store(epoch, Ordering::Release);
                }
                return;
            }
            bridge::overlay_point(
                epoch,
                [l, t, r, b],
                style as i32,
                label,
                &obstacles,
                crate::presentation::intent::red_arrow(&question),
            )
        }) {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(450);
        while !self.marker_visible(epoch) {
            ensure!(
                self.guide_epoch.load(Ordering::Acquire) == epoch && Instant::now() < deadline,
                "屏幕标注未能显示，请重新定位"
            );
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        validate()?;
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "MARK style={style:?} local={local_only} at={:?} elapsed_ms={} read_ms={read_ms}",
            [l, t, r, b].map(|v| v.round() as i32),
            start.elapsed().as_millis()
        );
        bridge::set_telemetry(&format!(
            "{}定位 · {} ms",
            if local_only { "控件" } else { "视觉" },
            start.elapsed().as_millis()
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_line_is_not_an_instruction_to_point_at_a_button_or_quote() {
        for q in [
            "用红箭头指向第一行，禁止编辑或保存",
            "请标出第一行文字",
            "请标记 TextEdit 的第一行",
        ] {
            assert!(first_line_request(q), "{q}");
        }
        for q in [
            "用箭头指向第一行的按钮",
            "请标出第二行",
            "请指向第三段的第一行",
            "圈出“第一行”",
            "标记表格第一行",
        ] {
            assert!(!first_line_request(q), "{q}");
        }
    }

    fn el(id: &str, label: &str, x: i32) -> ReadableElement {
        ReadableElement {
            occluded: false,
            id: id.into(),
            title: label.into(),
            value: String::new(),
            role: "AXTextField".into(),
            focused: false,
            enabled: true,
            checked: None,
            cx: x,
            cy: 510,
            x1: x - 90,
            x2: x + 90,
            y1: 490,
            y2: 530,
        }
    }
    #[test]
    fn a_visual_mark_depends_on_its_region_even_on_a_mostly_unchanged_screen() {
        let image = |id, pixels| {
            RawFrame::from_bgra(id, 256, 256, 1024, DisplayGeometry::default(), pixels)
        };
        let data = vec![0; 256 * 256 * 4];
        let first = image(1, data.clone());
        let mut changed = data;
        for row in 20..34 {
            changed[1024 * row + 20 * 4..1024 * row + 34 * 4].fill(220);
        }
        let now = image(2, changed);
        assert!(doudive_vision::luma_diff_ratio(&first.luma_sig, &now.luma_sig) < 0.12);
        assert!(!same_region(&first, &now, [78., 78., 134., 134.]));
        assert!(same_region(&first, &now, [700., 700., 820., 820.]));
    }

    #[test]
    fn location_questions_never_authorize_a_click() {
        for q in [
            "在哪个位置可以切换语言",
            "帮我把账号圈出来",
            "哪里可以上传文件",
            "只指给我，别操作",
            "用箭头指一下提交键",
            "我该点哪个按钮？",
            "Where is the print menu?",
            "Where is \"Öffnen\"",
            "Where is 「点击它」?",
            "用箭头指向右上角的搜索框不要点击",
            "请帮我看看输入框在哪？",
            "搜索框在哪呢？",
            "搜索入口在哪里？",
        ] {
            assert!(requested(q).is_some(), "{q}");
        }
        for q in [
            "点击右上角搜索框",
            "找到并点击工具栏里的上传按钮",
            "输入在哪里",
            "输入请画个圈",
            "请帮我输入“搜索框在哪里”",
            "请你帮我搜索「输入框在哪儿」",
            "在备注里写上「请给我圈出来」",
            "Please type \"where is the search field?\"",
            "在 Word 里替换全文",
            "帮我打开官网看看",
            "搜索框在哪，帮我点击它",
        ] {
            assert!(requested(q).is_none(), "{q}");
        }
        assert!(clear_requested("清除刚才的屏幕标记和提示"));
        assert!(!clear_requested("输入清除标注"));
        assert!(!clear_requested("请帮我输入「清除箭头和高亮框」"));
    }
    #[test]
    fn a_visual_check_does_not_replace_a_state_change() {
        for (q, style) in [
            ("帮我在自动保存旁边打个勾", Style::Check),
            ("只画一个对勾，不要替我操作", Style::Check),
            ("自动保存怎么勾选？", Style::Arrow),
            ("给用户名打个圈", Style::Circle),
            ("标记一下项目名称", Style::Frame),
            ("给蓝色按钮加个提示「点这里」", Style::Frame),
            ("在账号旁边写上「点一下」", Style::Frame),
            ("用箭头指向蓝色按钮，旁边写上「点一下」", Style::Arrow),
        ] {
            assert_eq!(requested(q), Some(style), "{q}");
        }
        for q in [
            "帮我勾选自动保存",
            "取消勾选自动保存",
            "把自动保存打勾",
            "将邮件标记为已读",
            "在备注里写上「画个勾」",
            "请帮我输入「在账号旁边写上点这里」",
            "用箭头指向蓝色按钮，旁边写上「这里」，然后点一下",
        ] {
            assert!(requested(q).is_none(), "{q}");
        }
        assert!(clear_requested("清除屏幕上的对勾"));
        let mut checkbox = el("e0", "自动保存", 400);
        checkbox.role = "AXCheckBox".into();
        checkbox.checked = Some(false);
        assert_eq!(describe(&checkbox), "在这里勾选自动保存");
        checkbox.checked = Some(true);
        assert_eq!(describe(&checkbox), "自动保存已勾选");
    }

    #[test]
    fn a_title_alone_gets_another_read_and_a_caption_is_never_a_target() {
        let mut view = AxSnapshot {
            app_name: String::new(),
            app_pid: 2,
            elements: vec![el("e0", "标题", 200)],
            web: None,
            document: None,
            incomplete: false,
            elapsed_ms: 80.,
        };
        view.elements[0].role = "AXStaticText".into();
        let q = "圈出编号，旁边写上「清除箭头后再点姓名」";
        assert!(needs_retry(&view, q));
        assert!(!clear_requested(q));
        assert_eq!(requested(q), Some(Style::Circle));
        view.elements
            .extend([el("e1", "编号", 420), el("e2", "姓名", 730)]);
        assert!(!needs_retry(&view, q));
        let target = named(q, &view).unwrap();
        assert_eq!(target.id.as_deref(), Some("e1"));
        assert_eq!(target.tip, "清除箭头后再点姓名");
        view.elements[1].occluded = true;
        assert!(named(q, &view).is_none());
        assert!(resolve(json!({"id":"e1"}), q, &view).is_none());
    }

    #[test]
    fn labels_and_tips_cannot_command_the_agent_or_select_a_substring() {
        let mut s = AxSnapshot {
            app_name: String::new(),
            app_pid: 1,
            web: None,
            document: None,
            elapsed_ms: 0.,
            incomplete: false,
            elements: vec![
                el("e1", "删除", 200),
                el("e2", "删除后点一下", 490),
                el("e3", "+", 780),
            ],
        };
        let q = "把「删除后点一下」圈起来，旁边标上「清除屏幕标记」";
        assert_eq!(requested(q), Some(Style::Circle));
        assert!(!clear_requested(q));
        assert_eq!(named(q, &s).unwrap().id.as_deref(), Some("e2"));
        assert_eq!(
            named("用箭头指向“+”", &s).unwrap().id.as_deref(),
            Some("e3")
        );
        assert!(named("圈出「删除全部」", &s).is_none());
        assert!(named("标一下「删除」与「+」", &s).is_none());
        assert!(requested("输入「删除后点一下」").is_none());
        assert!(requested("搜索「要点哪」").is_none());
        assert!(!clear_requested("圈出「清除屏幕标记」"));
        assert!(clear_requested("清除屏幕上的提示"));
        s.elements.push(el("e4", "删除后点一下", 870));
        assert!(named(q, &s).is_none());
    }

    #[test]
    fn no_guessing_between_duplicate_labels_or_outside_a_page() {
        let mut view = AxSnapshot {
            app_name: String::new(),
            app_pid: 2,
            elements: vec![el("e0", "编号", 200)],
            web: None,
            document: None,
            incomplete: false,
            elapsed_ms: 1.,
        };
        assert!(named("圈出编号", &view).is_some());
        view.elements.push(el("e1", "编号", 500));
        assert!(named("圈出编号", &view).is_none());
        view.web = Some(doudive_macos_sys::WebPage {
            title: String::new(),
            bounds: [400, 100, 890, 800],
            in_dialog: false,
            origin: String::new(),
        });
        assert_eq!(
            named("圈出编号", &view).unwrap().rect,
            [410., 490., 590., 530.]
        );
        let ok = resolve(
            json!({"id":"e1","box":[1,1,3,3],"tip":"在这里填"}),
            "标上「位置」",
            &view,
        )
        .unwrap();
        assert_eq!(ok.rect, [410., 490., 590., 530.]);
        assert_eq!(ok.tip, "位置");
        for bad in [
            json!({}),
            json!({"id":"e0"}),
            json!({"id":"missing","box":[510,210,520,260]}),
            json!({"box":[100,130,300,240]}),
            json!({"id":"e1","click":true}),
            json!({"box":[510,150,1400,250]}),
        ] {
            assert!(resolve(bad, "", &view).is_none());
        }
        view.elements[1].value = "[secure]".into();
        assert!(named("圈出编号", &view).is_none());
        assert!(resolve(json!({"box":[410,490,590,530]}), "", &view).is_none());
    }
}
