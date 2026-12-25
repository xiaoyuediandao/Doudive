//! A follow-up names one *visible* marker, never an old pixel location.
//! Bind it to a unique control on the original window, with one short lease.
use super::*;
use doudive_macos_sys::ax::Document;
const LIMIT: Duration = Duration::from_secs(30);

pub(crate) fn requested(input: &str) -> bool {
    let text = input
        .trim()
        .trim_end_matches(['。', '.', '!', '！'])
        .to_ascii_lowercase();
    if text.len() > 128 || literal_instruction(&text) {
        return false;
    }
    let compact = text
        .trim()
        .trim_start_matches("帮我")
        .trim_start_matches("就");
    let Some(obj) = [
        "点击一下",
        "点一下",
        "点击",
        "点",
        "按一下",
        "按下",
        "按",
        "click on ",
        "click ",
        "press ",
    ]
    .into_iter()
    .find_map(|verb| compact.strip_prefix(verb)) else {
        return false;
    };
    if matches!(
        obj.trim().trim_end_matches('吧'),
        "刚才那个" | "刚才那一个" | "刚才那个按钮" | "刚刚那个" | "刚才那个输入框" | "刚才这个"
    ) {
        return true;
    }
    let obj = obj
        .trim()
        .trim_start_matches("刚才")
        .trim_start_matches("你")
        .trim_start_matches("刚才");
    let obj = obj.strip_suffix("吧").unwrap_or(obj);
    [
        "标的",
        "标记的",
        "标注的",
        "标出来的",
        "标出的",
        "圈的",
        "圈住的",
        "圈出来的",
        "圈起来的",
        "圈选的",
        "框起来的",
        "框出的",
        "指出的",
        "指的",
        "箭头指的",
        "箭头指向的",
    ]
    .iter()
    .any(|what| {
        obj.strip_prefix(what).is_some_and(|end| {
            matches!(
                end,
                "" | "那个"
                    | "那一个"
                    | "那个位置"
                    | "地方"
                    | "位置"
                    | "那里"
                    | "那个地方"
                    | "那里一下"
                    | "按钮"
                    | "那个按钮"
                    | "输入框"
                    | "那个输入框"
            )
        })
    }) || matches!(
        obj,
        "the one you marked"
            | "what you marked"
            | "the marked button"
            | "the highlighted one"
            | "where you pointed"
            | "the one you circled"
            | "the marked field"
            | "the highlighted button"
    )
}

fn requested_role(input: &str, role: &str) -> bool {
    let text = input.to_ascii_lowercase();
    if text.contains("按钮") || text.contains("button") {
        role == "AXButton"
    } else if text.contains("输入框") || text.contains("field") {
        matches!(role, "AXTextField" | "AXTextArea" | "AXSearchField")
    } else {
        true
    }
}

fn permitted(e: &ReadableElement) -> bool {
    let name = e.title.trim();
    if !e.enabled
        || e.occluded
        || e.value == "[secure]"
        || name != e.title
        || clip_label(name) != name
        || name.chars().count() < 2
        || forms::matching::sensitive(name)
        || !matches!(
            e.role.as_str(),
            "AXButton" | "AXTextField" | "AXTextArea" | "AXSearchField" | "AXLink"
        )
        || has(
            &name.to_lowercase(),
            &[
                "签约",
                "同意",
                "发出",
                "发起",
                "重启",
                "关机",
                "退出",
                "移到废纸篓",
                "结算",
                "清空",
                "下载",
                "安装",
                "运行",
                "apply",
                "accept",
                "post ",
                "download",
                "install",
                "sign out",
                "log out",
                "run ",
                "quit",
                "trash",
            ],
        )
    {
        return false;
    }
    let risk = evaluate_local_risk(&AgentAction::Click {
        x: e.cx as f64,
        y: e.cy as f64,
        target: name.into(),
    });
    !risk.suspicious && !risk.hard_block_confirm
}

fn single(s: &AxSnapshot, rect: [f64; 4]) -> Option<&ReadableElement> {
    if !allowed(s, rect) || s.web.as_ref().is_some_and(|w| w.in_dialog) {
        return None;
    }
    let mut candidates = s
        .elements
        .iter()
        .filter(|e| box_for(e) == rect && permitted(e));
    let target = candidates.next()?;
    if candidates.next().is_some()
        || s.elements.iter().any(|e| {
            e.id != target.id
                && e.title == target.title
                && e.role == target.role
                && allowed(s, box_for(e))
        })
    {
        return None;
    }
    Some(target)
}

pub(crate) struct Anchor {
    epoch: u64,
    marked: Instant,
    screen: DisplayGeometry,
    surface: focus::Surface,
    doc: Option<Arc<Document>>,
    web: Option<doudive_macos_sys::WebPage>,
    identity: doudive_macos_sys::ax::ControlIdentity,
    pid: i32,
    rect: [f64; 4],
    role: String,
    name: String,
}

impl Anchor {
    pub(super) fn new(
        epoch: u64,
        screen: DisplayGeometry,
        surface: focus::Surface,
        s: &AxSnapshot,
        ax: &AxEngine,
        target: &Target,
    ) -> Option<Self> {
        let rect = target.rect;
        let el = single(s, rect)?;
        if target.id.as_deref()? != el.id || el.id.is_empty() || !surface.identifies(s.app_pid) {
            return None;
        }
        Some(Self {
            epoch,
            marked: Instant::now(),
            screen,
            surface,
            doc: s.document.clone(),
            web: s.web.clone(),
            identity: ax.control_identity(el)?,
            pid: s.app_pid,
            rect,
            role: el.role.clone(),
            name: el.title.clone(),
        })
    }
    fn active(&self) -> bool {
        self.marked.elapsed() <= LIMIT && bridge::visible_marker() == self.epoch
    }
    fn same_screen(&self, g: DisplayGeometry) -> bool {
        g.display_id == self.screen.display_id
            && g.origin_x == self.screen.origin_x
            && g.origin_y == self.screen.origin_y
            && g.logical_width == self.screen.logical_width
            && g.logical_height == self.screen.logical_height
            && g.scale_factor == self.screen.scale_factor
    }
    fn matches(&self, ax: &AxEngine, s: &AxSnapshot) -> bool {
        if s.app_pid != self.pid || !self.surface.current() {
            return false;
        }
        let same = match (&self.doc, &s.document) {
            (Some(a), Some(b)) => a.same_page(b) && a.is_current(),
            // A native window or an embedded view (e.g. about:blank)
            // can lack a document URL. Require the original AX object
            // and the exact same page metadata, even in this case.
            (None, None) => self.web == s.web,
            _ => false,
        };
        same && single(s, self.rect).is_some_and(|e| {
            e.title == self.name && e.role == self.role && self.identity.matches(ax, e)
        })
    }
    pub(crate) fn validates(&self, ax: &AxEngine, g: DisplayGeometry, x: f64, y: f64) -> bool {
        if self.marked.elapsed() > LIMIT || !self.same_screen(g) || !self.surface.current() {
            return false;
        }
        let fresh = ax.isolated_read();
        let s = fresh.retry_frontmost_with_hint(Some(self.pid), None, g, 168);
        self.matches(&fresh, &s)
            && doudive_macos_sys::hit_test(x, y).is_some_and(|hit| {
                hit.pid == self.pid
                    && (hit.role == self.role
                        || hit.role == "AXStaticText"
                            && matches!(self.role.as_str(), "AXButton" | "AXLink"))
                    && hit.label == self.name
            })
    }
}

impl DoudiveRuntime {
    // Enqueue display while holding the same lock as clear_marks. Otherwise
    // a slow reply could publish a stale window after a successful clear.
    pub(super) fn publish_mark(
        self: &Arc<Self>,
        anchor: Option<Anchor>,
        epoch: u64,
        enqueue: impl FnOnce(),
    ) -> bool {
        let mut state = self.guide_anchor.lock();
        if self.guide_epoch.load(Ordering::Acquire) != epoch {
            return false;
        }
        *state = anchor.map(Arc::new);
        enqueue();
        if state.is_some() {
            let weak = Arc::downgrade(self);
            self.rt_handle.spawn(async move {
                tokio::time::sleep(LIMIT).await;
                if let Some(me) = weak.upgrade() {
                    let mut state = me.guide_anchor.lock();
                    if state.as_ref().is_some_and(|a| a.epoch == epoch) {
                        state.take();
                    }
                }
            });
        }
        true
    }

    pub(in crate::orchestrator) fn follow_mark(
        self: &Arc<Self>,
        stamp: focus::Stamp,
        session: Option<&AtomicBool>,
        request: &str,
    ) {
        if stamp.paused || stamp.occupied || self.stamp() != stamp {
            return;
        }
        let take = self.guide_anchor.lock().take();
        let Some(anchor) =
            take.filter(|a| a.active() && self.guide_epoch.load(Ordering::Acquire) == a.epoch)
        else {
            self.clear_marks();
            self.tip("没有可点击的标记，请重新指明位置");
            return;
        };
        if !requested_role(request, &anchor.role) {
            self.clear_marks();
            self.tip("标记和指定的控件类型不同，未点击");
            return;
        }
        // Directed also checks the generation for typed follow-ups.
        self.start_work(
            Origin::Directed(session, stamp),
            None,
            move |job| async move { job.press_mark(anchor).await },
            false,
        );
    }
}
impl Execution {
    async fn press_mark(mut self, anchor: Arc<Anchor>) -> Result<()> {
        self.check()?;
        let settings = self.settings.read().clone();
        ensure!(
            settings.enable_ax_tree && settings.operating_mode == OperatingMode::Live,
            "执行模式下才能点击标记，请同时开启辅助功能读取"
        );
        let (frame, _) = self.grab_frame().await?;
        let geom = frame.geometry;
        ensure!(anchor.same_screen(geom), "屏幕已变化，请重新定位");
        let ax = self.ax.clone();
        let original = anchor.clone();
        let view = tokio::task::spawn_blocking(move || {
            let s = ax.retry_frontmost_with_hint(Some(original.pid), None, geom, 168);
            original.matches(&ax, &s).then_some(s)
        })
        .await?
        .context("标记的控件已经变化，未点击")?;
        let el = single(&view, anchor.rect).context("未找到唯一控件")?;
        let inv = ToolInvocation {
            call_id: String::new(),
            name: "gui_click".into(),
            arguments_raw: String::new(),
            action: AgentAction::Click {
                x: el.cx as f64,
                y: el.cy as f64,
                target: anchor.name.clone(),
            },
        };
        self.bind_surface(Some(anchor.surface.clone()))?;
        self.marked = Some(anchor);
        self.adopt_observation(Some(view));
        let jpeg =
            tokio::task::spawn_blocking(move || encode_frame_jpeg(&frame, 1360, 80)).await??;
        self.execute_invocation(&inv, geom, &jpeg, None, "点击刚才标出的控件", &settings)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_single_action_only() {
        assert!(requested_role("点标出的按钮", "AXButton"));
        assert!(!requested_role("点标出的按钮", "AXTextField"));
        assert!(!requested_role("Click the marked field", "AXButton"));
        assert!(requested_role("Click the marked field", "AXSearchField"));
        for s in [
            "就点刚才圈出来的那个",
            "点击一下你标出来的那个位置",
            "点击你标的那个",
            "点箭头指的地方",
            "点一下标出的那个按钮",
            "点击刚才圈起来的那个输入框",
            "Click the one you marked",
            "press the marked button",
        ] {
            assert!(requested(s), "{s}");
        }
        for s in [
            "不要点击你标记的按钮",
            "输入点击你标的那个",
            "只标记按钮",
            "点击你圈的那个并发送",
            "点那个",
            "点击你标的那个吗",
            "他说点你标的那个",
            "click the one you marked then delete it",
            "Click the highlighted button?",
        ] {
            assert!(!requested(s), "{s}");
        }
    }
    #[test]
    fn exclude_disabled_ambiguous_and_unsafe_markers() {
        let mut e:ReadableElement=serde_json::from_value(serde_json::json!({"id":"1","title":"Open list","role":"AXButton","value":"","cx":215,"cy":120,"x1":198,"y1":101,"x2":232,"y2":139,"focused":false})).unwrap();
        let rect = box_for(&e);
        let mut s = AxSnapshot {
            app_name: "Mock".into(),
            app_pid: 15,
            elements: vec![e.clone()],
            web: None,
            document: None,
            incomplete: false,
            elapsed_ms: 0.,
        };
        assert!(single(&s, rect).is_some());
        e.id = "2".into();
        e.x1 += 20;
        s.elements.push(e);
        assert!(single(&s, rect).is_none());
        s.elements.pop();
        s.elements[0].enabled = false;
        assert!(single(&s, rect).is_none());
        s.elements[0].enabled = true;
        s.elements[0].occluded = true;
        assert!(single(&s, rect).is_none());
        s.elements[0].occluded = false;
        for title in ["确认付款", "Submit", "Delete", "安装工具", ""] {
            s.elements[0].title = title.into();
            assert!(single(&s, rect).is_none());
        }
    }
}
