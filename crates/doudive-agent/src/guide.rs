//! A location question is handled on a read-only path even in Live mode.
//! Prefer one named, visible accessibility element. If the name is absent
//! or ambiguous, ask the visual model about the current frame, without
//! exposing an input or navigation tool.
use super::*;
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use serde::Deserialize;
#[path = "guide/follow.rs"]
pub(super) mod follow;
#[path = "guide/visual.rs"]
mod visual;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Frame = 0,
    Arrow = 1,
    Circle = 2,
    Both = 3,
    Check = 4,
}

fn has(text: &str, terms: &[&str]) -> bool {
    terms.iter().any(|p| text.contains(p))
}
pub(super) fn literal_instruction(text: &str) -> bool {
    let mut t = text.trim();
    for _ in 0..3 {
        let Some(s) = [
            "请帮我",
            "麻烦你",
            "请你",
            "帮我",
            "麻烦",
            "请",
            "please ",
            "can you ",
            "could you ",
        ]
        .iter()
        .find_map(|p| t.strip_prefix(p)) else {
            break;
        };
        t = s.trim_start_matches([' ', '，', ',']);
    }
    // Only a control name *at the start* is a possible location
    // question. Quoted words inside a dictation cannot start an overlay.
    if [
        "输入框",
        "输入栏",
        "输入区",
        "搜索框",
        "搜索栏",
        "搜索按钮",
        "搜索入口",
        "粘贴按钮",
    ]
    .iter()
    .any(|w| t.starts_with(w))
    {
        return false;
    }
    if [
        "输入",
        "打字",
        "键入",
        "粘贴",
        "填写",
        "搜索",
        "检索",
        "写入",
        "发给",
        "打出",
        "搜一下",
        "type ",
        "enter ",
        "paste ",
        "write ",
        "search for ",
    ]
    .iter()
    .any(|s| t.starts_with(s))
    {
        return true;
    }
    if let Some((lead, _)) = t.split_once(['“', '「', '『', '"']) {
        return [
            "输入",
            "填入",
            "粘贴",
            "搜索",
            "输入内容",
            "替换成",
            "设置为",
            "改为",
            "写入",
            "写上",
            "填上",
            "type",
            "paste",
            "replace with",
        ]
        .iter()
        .any(|v| lead.trim_end_matches([' ', '：', ':']).ends_with(v));
    }
    false
}
pub(super) fn clear_requested(text: &str) -> bool {
    let t = intent(text).trim().to_ascii_lowercase();
    !literal_instruction(&t)
        && (has(
            &t,
            &[
                "清除", "清掉", "取消", "擦掉", "去掉", "收起", "移除", "隐藏", "clear ", "remove ",
            ],
        ) && has(
            &t,
            &[
                "屏幕标",
                "屏幕上的标",
                "屏幕上的圈",
                "屏幕上的对勾",
                "屏幕上的提示",
                "刚才的圈",
                "刚才的对勾",
                "刚才的提示",
                "刚才的标",
                "这些标",
                "这些圈",
                "那个圈",
                "你的标",
                "箭头",
                "标注",
                "高亮框",
                "annotations",
                "screen marks",
                "drawing",
            ],
        ) && !has(
            &t,
            &["文档", "段落", "幻灯片", "图片里", "文本里", "word", "文件"],
        ))
}

pub(super) fn requested(text: &str) -> Option<Style> {
    if text.len() > 1600 {
        return None;
    }
    let s = intent(text)
        .trim()
        .trim_end_matches(['?', '？', '。', '!', '！'])
        .to_ascii_lowercase();
    if literal_instruction(&s) || clear_requested(&s) {
        return None;
    }
    let circle = has(
        &s,
        &[
            "圈起来",
            "圈出来",
            "圈一下",
            "圈出",
            "用圆圈",
            "画个圆圈",
            "画一个圆圈",
            "圈住",
            "圈选",
            "打个圈",
            "打个圆圈",
            "打圈",
            "画一个圈",
            "画个圈",
            "画圈",
            "circle ",
            "highlight ",
        ],
    );
    let arrow = has(
        &s,
        &[
            "用箭头",
            "画个箭头",
            "画一个箭头",
            "箭头指",
            "画箭头",
            "箭头标",
            "an arrow",
            "with arrow",
            "draw arrow",
        ],
    );
    let guide = has(
        &s,
        &[
            "指给我",
            "帮我指",
            "指一下",
            "指一指",
            "指出来",
            "指出位置",
            "在屏幕上画",
            "画出来给我看",
            "在屏幕上指",
            "直接标出",
            "标出这个",
            "标给我",
            "标一下",
            "标记一下",
            "标记出来",
            "标注一下",
            "标出来",
            "标出位置",
            "屏幕上标",
            "加个标注",
            "加个提示",
            "加一个提示",
            "显示一个提示",
            "旁边提示",
            "旁边写上",
            "旁边标上",
            "高亮一下",
            "框出来",
            "框出",
            "画框标",
            "用方框",
            "框起来",
            "框一下",
            "框住",
            "point to ",
            "point out ",
            "show me where",
            "mark the ",
        ],
    );
    let where_is = has(
        &s,
        &[
            "在哪里",
            "在哪儿",
            "在哪个位置",
            "哪个按钮",
            "应该点哪",
            "应该按哪",
            "该点哪",
            "该勾哪",
            "勾选哪",
            "在哪勾选",
            "怎么勾选",
            "哪里点",
            "哪里可以",
            "怎么打开这个",
            "怎么开启这个",
            "在哪边",
            "在哪呢",
            "在哪呀",
            "在哪个地方",
            "在哪里点",
            "从哪儿打开",
            "要点哪",
            "where is ",
            "where's ",
            "where do i ",
            "which button",
            "what do i click",
        ],
    ) || s.ends_with("在哪")
        || s.ends_with("哪一个")
        || s.ends_with("点哪");
    let passive = has(
        &s,
        &[
            "别点",
            "不要点",
            "不要操作",
            "别操作",
            "不要替我",
            "不要动",
            "不用点",
            "别动",
            "不要输入",
            "只指",
            "只标",
            "只圈",
            "只用箭头",
            "do not click",
            "don't click",
            "without clicking",
        ],
    );
    let perform = has(
        &s,
        &[
            "帮我点击",
            "点一下",
            "点击它",
            "然后点",
            "找到并点",
            "并点击",
            "并打开",
            "然后打开",
            "打开后",
            "按下",
            "帮我打开",
            "帮我改",
            "并填写",
            "帮我输入",
            "然后输入",
            "再点",
            "再输入",
            "click on ",
            "then click",
            "and click",
            "then type",
            "and open ",
        ],
    );
    if perform && !passive {
        return None;
    }
    // A check drawn *beside* a control is a cue. A request to change
    // the state of a checkbox still belongs to the ordinary executor.
    if has(
        &s,
        &[
            "画个勾",
            "画一个勾",
            "画个对勾",
            "画一个对勾",
            "画对勾",
            "draw a checkmark",
        ],
    ) || (has(&s, &["旁边", "屏幕上", "标记", "标注"]) || passive)
        && has(&s, &["打个勾", "打个对勾", "打对勾", "打勾"])
    {
        return Some(Style::Check);
    }
    if circle && arrow {
        return Some(Style::Both);
    }
    if arrow {
        return Some(Style::Arrow);
    }
    if circle {
        return Some(Style::Circle);
    }
    if guide {
        return Some(Style::Frame);
    }
    if where_is
        && !has(
            &s,
            &[
                "文件存",
                "在哪里下载到",
                "附近有",
                "出生",
                "哪座城市",
                "哪一年",
                "去哪儿玩",
                "是哪里人",
            ],
        )
    {
        return Some(Style::Arrow);
    }
    None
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

// A small icon can disappear while the global thumbnail barely changes.
// For a visual-only answer, compare a bounded sample of the indicated
// area. Skip tiny colour changes from antialiasing and animated carets.
fn same_region(first: &RawFrame, now: &RawFrame, rect: [f64; 4]) -> bool {
    if first.seq == now.seq {
        return true;
    }
    if first.width != now.width || first.height != now.height {
        return false;
    }
    let px = |n: f64, extent: u32| (n.clamp(0., 1000.) * extent as f64 / 1000.) as usize;
    let [l, t, r, b] = rect;
    let (l, r) = (px(l, first.width), px(r, first.width));
    let (t, b) = (px(t, first.height), px(b, first.height));
    if r <= l || b <= t {
        return false;
    }
    let mut changed = 0;
    let mut count = 0;
    for y in (t..b).step_by((b - t).div_ceil(32)) {
        for x in (l..r).step_by((r - l).div_ceil(32)) {
            let offset = |f: &RawFrame| y * f.bytes_per_row as usize + 4 * x;
            let (a, z) = (offset(first), offset(now));
            let (Some(before), Some(after)) = (first.bgra.get(a..a + 3), now.bgra.get(z..z + 3))
            else {
                return false;
            };
            changed += usize::from((0..3).any(|c| before[c].abs_diff(after[c]) >= 50));
            count += 1;
        }
    }
    changed * 10 < count
}

fn box_for(el: &ReadableElement) -> [f64; 4] {
    [el.x1, el.y1, el.x2, el.y2].map(f64::from)
}
fn clip_label(text: &str) -> String {
    let value = text.trim();
    if value.contains("://")
        || value.contains('@')
        || value.chars().filter(char::is_ascii_digit).count() > 4
        || value.contains("[secure]")
    {
        return String::new();
    }
    value
        .chars()
        .filter(|c| !c.is_control() && !('\u{202a}'..='\u{202e}').contains(c))
        .take(32)
        .collect()
}

// Quoted control names and captions are data. A label may itself
// contain a command, the name of another button or a marker style.
pub(crate) fn quoted(text: &str) -> Option<(&str, &str, &str)> {
    let (start, left) = text
        .char_indices()
        .find(|(_, c)| matches!(c, '「' | '『' | '“' | '"' | '‘' | '«'))?;
    let right = match left {
        '「' => '」',
        '『' => '』',
        '“' => '”',
        '‘' => '’',
        '«' => '»',
        _ => left,
    };
    let (label, after) = text[start + left.len_utf8()..].split_once(right)?;
    Some((&text[..start], label, after))
}

fn intent(text: &str) -> std::borrow::Cow<'_, str> {
    let Some((before, _, mut rest)) = quoted(text) else {
        return text.into();
    };
    // Preserve word boundaries even if an upstream voice or keyboard
    // parser trimmed trailing punctuation after a quoted label.
    let mut command = String::with_capacity(text.len());
    command.push_str(before);
    command.push('\u{fffc}');
    while let Some((prefix, _, after)) = quoted(rest) {
        command.push_str(prefix);
        command.push('\u{fffc}');
        rest = after;
    }
    command.push_str(rest);
    command.into()
}

fn caption(question: &str) -> Option<(&str, &str, &str)> {
    let mut rest = question;
    while let Some((before, label, after)) = quoted(rest) {
        let lead = before.trim_end_matches([' ', '：', ':']);
        if [
            "写上",
            "标上",
            "旁边写",
            "旁边标",
            "旁注",
            "提示",
            "label it",
        ]
        .iter()
        .any(|marker| lead.ends_with(marker))
        {
            return Some((
                &question[..question.len() - rest.len() + before.len()],
                label,
                after,
            ));
        }
        rest = after;
    }
    None
}

fn instruction(question: &str) -> std::borrow::Cow<'_, str> {
    match caption(question) {
        Some((before, _, after)) => format!("{before} {after}").into(),
        None => question.into(),
    }
}

fn quoted_tip(question: &str) -> Option<String> {
    let (_, label, _) = caption(question)?;
    let tip = clip_label(label);
    (!tip.is_empty()).then_some(tip)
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

fn named(question: &str, view: &AxSnapshot) -> Option<Target> {
    let text = instruction(question).to_lowercase();
    let explicit = match quoted(&text) {
        Some((_, name, rest)) if quoted(rest).is_none() => Some(name.trim()),
        Some(_) => return None,
        None => None,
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
        let mut state = self.guide_anchor.lock();
        self.guide_epoch.fetch_add(1, Ordering::AcqRel);
        state.take();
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
    ) -> bool {
        let Some(style) = requested(question) else {
            return false;
        };
        if cfg!(test) || !self.settings.read().enable_ax_tree {
            return false;
        }
        let epoch = self.guide_epoch.load(Ordering::Acquire);
        let result = self
            .locate(question.to_owned(), style, epoch, true, Some(ids))
            .await;
        #[cfg(feature = "desktop-check")]
        if let Err(e) = &result {
            eprintln!("MARK verify failed: {e}");
        }
        result.is_ok()
            && self.guide_epoch.load(Ordering::Acquire) == epoch
            && bridge::visible_marker() == epoch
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
            self.rt_handle.spawn(async move {
                let _guard = me.inspection.lock().await;
                if me.stamp() == stamp && me.guide_epoch.load(Ordering::Acquire) == id {
                    if stamp.paused {
                        me.ensure_capture();
                    }
                    let _ = me.locate(question, style, id, false, None).await;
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
            None,
            move |job| async move {
                job.check()?;
                let id = job.guide_epoch.load(Ordering::Acquire);
                let result = job.runtime.locate(question, style, id, true, None).await;
                // An obsolete network or focus error would otherwise put
                // a failure tip over the new cue after a clear or replace.
                if job.guide_epoch.load(Ordering::Acquire) == id {
                    result
                } else {
                    Ok(())
                }
            },
            false,
        );
    }

    async fn locate(
        self: &Arc<Self>,
        question: String,
        style: Style,
        epoch: u64,
        remember: bool,
        native_task: Option<(u64, u64, u64)>,
    ) -> Result<()> {
        let share_epoch = self.task_ledger.share_epoch();
        let start = Instant::now();
        let settings = self.settings.read().clone();
        let (frame, _) = self.grab_frame().await?;
        let geom = frame.geometry;
        let (pid, app) = bridge::frontmost_app_info().context("请将要看的窗口放在前面")?;
        #[cfg(feature = "desktop-check")]
        if let Some(test) = *self.fixture_pid.lock() {
            ensure!(test == pid, "测试窗口失去焦点");
        }
        let ax_enabled = settings.enable_ax_tree;
        let window = tokio::task::spawn_blocking(move || focus::Surface::capture(ax_enabled));
        let mut handles = AxEngine::new().with_native_container(bridge::native_container);
        let ax = handles.clone();
        let question_for_ax = question.clone();
        let mut view = tokio::task::spawn_blocking(move || {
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
            if native_task.is_none() && needs_retry(&first, &question_for_ax) {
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
        let mut local = named(&question, &view);
        if native_task.is_some()
            && local.is_none()
            && view.app_pid == pid
            && window.as_ref().is_some_and(|w| w.pid_value() == pid)
            && !crate::task_ledger::is_privacy_blocked_bundle(
                bridge::frontmost_bundle_id().as_deref(),
            )
        {
            let clip = window.as_ref().and_then(|w| w.bounds(geom));
            let (raw, query, observed) = (frame.clone(), question.clone(), view.clone());
            local = tokio::time::timeout(
                Duration::from_millis(170),
                tokio::task::spawn_blocking(move || visual::mark(&query, &raw, &observed, clip)),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        }
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "MARK local={} incomplete={} controls={}",
            local.is_some(),
            view.incomplete,
            view.elements.len()
        );
        if native_task.is_some() {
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
            let surface = crate::openai_live_runner::build_egress_surface(
                self,
                bridge::frontmost_app_info().map(|p| p.0),
                bridge::frontmost_bundle_id(),
                bridge::frontmost_window_id(),
                Some(geom.display_id),
            );
            ensure!(
                surface.front_pid == Some(pid) && self.guide_epoch.load(Ordering::Acquire) == epoch,
                "目标窗口已变化，未发送定位请求"
            );
            for kind in [
                crate::task_ledger::EgressKind::TerraKeyframe,
                crate::task_ledger::EgressKind::AxContext,
            ] {
                self.task_ledger
                    .verify_egress(kind, &surface, Some(share_epoch))?;
            }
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
        if !local_only && ax_enabled {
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
                "页面已切换，未标记"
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
                    .context("原控件已变化，请重新指明目标")?;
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
        ensure!(
            latest.geometry == geom
                && (target.id.is_some() || same_region(&frame, &latest, target.rect))
                && bridge::frontmost_app_info().is_some_and(|a| a.0 == pid)
                && doudive_vision::luma_diff_ratio(&frame.luma_sig, &latest.luma_sig) < 0.12,
            "窗口已变化，请重新指明目标"
        );
        let checked = window.clone();
        if !tokio::task::spawn_blocking(move || {
            checked.as_ref().is_some_and(focus::Surface::current)
        })
        .await?
        {
            anyhow::bail!("窗口已变化，请重新指明目标");
        }
        if let Some(doc) = view.document.clone() {
            ensure!(
                tokio::task::spawn_blocking(move || doc.is_current()).await?,
                "页面已切换，未标记"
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
        if let Some(ids) = native_task {
            ensure!(
                self.task_ledger.current_ids() == ids
                    && !self.task_ledger.is_speech_frozen()
                    && self.task_ledger.share_epoch() == share_epoch
                    && !self.task_ledger.is_paused()
                    && !self.task_ledger.is_hard_stopped(),
                "标注目标已经改变"
            );
        }
        if !self.publish_mark(saved, epoch, || {
            bridge::overlay_point(epoch, [l, t, r, b], style as i32, &target.tip, &obstacles)
        }) {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(450);
        while bridge::visible_marker() != epoch {
            ensure!(
                self.guide_epoch.load(Ordering::Acquire) == epoch && Instant::now() < deadline,
                "屏幕标注未能显示，请重新定位"
            );
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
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
