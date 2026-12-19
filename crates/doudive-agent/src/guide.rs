//! A location question is handled on a read-only path even in Live mode.
//! Prefer one named, visible accessibility element. If the name is absent
//! or ambiguous, ask the visual model about the current frame, without
//! exposing an input or navigation tool.
use super::*;
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use serde::Deserialize;
#[path = "guide/follow.rs"]
pub(super) mod follow;

#[repr(i32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Style {
    Frame = 0,
    Arrow = 1,
    Circle = 2,
    Both = 3,
}

fn has(text: &str, terms: &[&str]) -> bool {
    terms.iter().any(|p| text.contains(p))
}
fn literal_instruction(text: &str) -> bool {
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
    let t = text.trim().to_ascii_lowercase();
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
    let s = text
        .trim()
        .trim_end_matches(['?', '？', '。', '!', '！'])
        .to_ascii_lowercase();
    if s.len() > 1600 || literal_instruction(&s) || clear_requested(&s) {
        return None;
    }
    let circle = has(
        &s,
        &[
            "圈起来",
            "圈出来",
            "圈一下",
            "圈出",
            "圈住",
            "圈选",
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
            "标给我",
            "标一下",
            "标出来",
            "标出位置",
            "屏幕上标",
            "加个标注",
            "高亮一下",
            "框出来",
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

fn quoted_tip(question: &str) -> Option<String> {
    for marker in ["写上", "标上", "旁边写", "旁边标", "旁注", "label it "] {
        let Some((_, rest)) = question.rsplit_once(marker) else {
            continue;
        };
        let text = rest.trim();
        for (l, r) in [('「', '」'), ('“', '”'), ('"', '"'), ('‘', '’')] {
            if let Some((v, _)) = text.strip_prefix(l).and_then(|s| s.split_once(r)) {
                let tip = clip_label(v);
                if !tip.is_empty() {
                    return Some(tip);
                }
            }
        }
    }
    None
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
        "AXCheckBox" | "AXSwitch" => format!("在这里切换{label}"),
        _ => label,
    }
}

fn named(question: &str, view: &AxSnapshot) -> Option<Target> {
    let text = question.to_lowercase();
    let mut found = view.elements.iter().filter(|e| {
        let name = e.title.trim();
        e.value != "[secure]"
            && (2..=50).contains(&name.chars().count())
            && text.contains(&name.to_lowercase())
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

fn resolve(value: Value, question: &str, view: &AxSnapshot) -> Option<Target> {
    let answer: Answer = serde_json::from_value(value).ok()?;
    let element = if answer.id.is_empty() {
        None
    } else {
        let mut all = view.elements.iter().filter(|e| e.id == answer.id);
        let one = all.next()?;
        if all.next().is_some() || one.value == "[secure]" {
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
        self.guide_epoch.fetch_add(1, Ordering::AcqRel);
        self.guide_anchor.lock().take();
        bridge::overlay_clear();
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
                    let _ = me.locate(question, style, id, false).await;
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
                job.runtime.locate(question, style, id, true).await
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
    ) -> Result<()> {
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
        let handles = AxEngine::new();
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
            let first = ax.capture_frontmost_with_hint(Some(pid), Some(&app), geom, 88);
            if first.elements.iter().all(|e| e.id.is_empty())
                || grounding::address_only(&first)
                || named(&question_for_ax, &first).is_none() && first.elapsed_ms > 110.0
            {
                std::thread::sleep(Duration::from_millis(28));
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
        let local = named(&question, &view);
        let mut exact = local.is_some();
        let mut target = if let Some(t) = local {
            t
        } else {
            ensure!(!self.api_key.read().0.is_empty(), "请先配置方舟密钥");
            let client = self.ark.read().clone();
            let raw = frame.clone();
            let jpeg =
                tokio::task::spawn_blocking(move || encode_frame_jpeg(&raw, 1560, 82)).await??;
            let result = client
                .locate(
                    &settings.active_model,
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
        // A first AX walk can race a web view loading. A box from
        // the model is still visual-only. When the control named by
        // the user is now available, replace the whole visual result
        // with a new authoritative AX observation and its handles.
        if remember && ax_enabled && target.id.is_none() {
            let ax = handles.clone();
            let fresh = tokio::task::spawn_blocking(move || {
                ax.retry_frontmost_with_hint(Some(pid), None, geom, 150)
            })
            .await?;
            if let Some(named) = named(&question, &fresh) {
                target = named;
                view = fresh;
                exact = true;
            }
        }
        let latest = self.frames.latest().context("屏幕不可用")?;
        ensure!(
            latest.geometry.display_id == geom.display_id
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
            .filter(|e| box_for(e) != target.rect && e.x1 < e.x2 && e.y1 < e.y2)
            .map(|e| {
                let [x1, y1, x2, y2] = box_for(e);
                let (l, t) = geom.norm_to_logical(x1, y1);
                let (r, b) = geom.norm_to_logical(x2, y2);
                [l, t, r, b]
            })
            .filter(|[x, y, x2, y2]| {
                x2 - x < 760.
                    && y2 - y < 144.
                    && *x2 > l - 450.
                    && *x < r + 450.
                    && *y2 > t - 190.
                    && *y < b + 190.
            })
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
        self.remember_mark(saved, epoch);
        if self.guide_epoch.load(Ordering::Acquire) != epoch {
            return Ok(());
        }
        bridge::overlay_point(epoch, [l, t, r, b], style as i32, &target.tip, &obstacles);
        #[cfg(feature = "desktop-check")]
        eprintln!(
            "MARK style={style:?} local={exact} at={:?} elapsed_ms={}",
            [l, t, r, b].map(|v| v.round() as i32),
            start.elapsed().as_millis()
        );
        bridge::set_telemetry(&format!(
            "{}定位 · {} ms",
            if exact { "控件" } else { "视觉" },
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
    fn location_questions_never_authorize_a_click() {
        for q in [
            "在哪个位置可以切换语言",
            "帮我把账号圈出来",
            "哪里可以上传文件",
            "只指给我，别操作",
            "用箭头指一下提交键",
            "我该点哪个按钮？",
            "Where is the print menu?",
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
