//! A physical interruption never owns the task. Revoke only the input
//! being issued and keep the original window/document across observations.
use super::*;
use doudive_macos_sys::ax::Document;
#[cfg(test)]
use doudive_macos_sys::input::PostedText;
use doudive_macos_sys::input::{StaleClick, TextLedger};
use doudive_macos_sys::{AxSnapshot, ReadableElement};
use std::hash::{BuildHasher, RandomState};

#[path = "continuity/echo.rs"]
mod echo;

/// Local-only fingerprints. Never keep the contents of a human edit.
#[derive(Clone, Default)]
struct Edits {
    hash: RandomState,
    fields: Vec<(i32, u64, i32, i32, u64)>,
    protected: Vec<(i32, u64, i32, i32)>,
}

impl Edits {
    fn name(&self, e: &ReadableElement) -> u64 {
        self.hash.hash_one((&e.role, &e.title))
    }

    fn observe(&mut self, s: &AxSnapshot, changed: bool, typed: bool) {
        if s.incomplete || brain::handoff(s) {
            return;
        }
        let mut next = Vec::new();
        for e in s
            .elements
            .iter()
            .filter(|e| e.is_text_editor() && !e.occluded)
        {
            let name = self.name(e);
            let value = self.hash.hash_one(&e.value);
            let id = (s.app_pid, name, e.cx, e.cy);
            let edited = changed
                && self.fields.iter().any(|&(pid, label, x, y, old)| {
                    pid == s.app_pid
                        && name == label
                        && x.abs_diff(e.cx) < 10
                        && y.abs_diff(e.cy) < 10
                        && old != value
                });
            if (edited || (typed && e.focused)) && !self.protected.contains(&id) {
                self.protected.push(id);
            }
            next.push((s.app_pid, name, e.cx, e.cy, value));
        }
        self.fields = next;
    }

    #[allow(dead_code)]
    fn conflict(&self, s: &AxSnapshot, action: &AgentAction) -> bool {
        if self.protected.is_empty() {
            return false;
        }
        s.elements.iter().filter(|e| e.is_text_editor()).any(|e| {
            let target = match action {
                AgentAction::TypeText { .. }
                | AgentAction::Hotkey { .. }
                | AgentAction::KeyHold { .. }
                | AgentAction::KeySequence { .. } => e.focused,
                AgentAction::Edit { edit, .. } => e.id == edit.field,
                AgentAction::SiteSearch { x, y }
                | AgentAction::RightClick { x, y, .. }
                | AgentAction::LongPress { x, y, .. }
                | AgentAction::ModifierClick { x, y, .. } => e.covers(*x, *y),
                AgentAction::Fill { x, y, .. }
                | AgentAction::Click { x, y, .. }
                | AgentAction::DoubleClick { x, y, .. }
                | AgentAction::Select { x, y, .. } => e.covers(*x, *y),
                AgentAction::AxSetValue { element_id, .. }
                | AgentAction::AxPress { element_id, .. } => &e.id == element_id,
                AgentAction::Drag {
                    start_x,
                    start_y,
                    end_x,
                    end_y,
                    ..
                } => e.covers(*start_x, *start_y) || e.covers(*end_x, *end_y),
                _ => false,
            };
            target
                && self.protected.iter().any(|&(pid, name, x, y)| {
                    pid == s.app_pid
                        && name == self.name(e)
                        && (!e.title.is_empty() || (e.cx.abs_diff(x) < 12 && e.cy.abs_diff(y) < 12))
                })
        })
    }
}

/// No control was selected. A new observation is safe, while choosing
/// between still-ambiguous controls requires a human disambiguation.
#[derive(Debug)]
pub(super) struct Ambiguous(pub String);
impl std::fmt::Display for Ambiguous {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "无法唯一定位「{}」，请指明要操作的位置", self.0)
    }
}
impl std::error::Error for Ambiguous {}

/// A precise unresolved item. Unlike cancellation it never terminates
/// concurrent readers or claims the whole task was explicitly paused.
#[derive(Debug)]
pub(crate) struct Attention(pub String);
impl std::fmt::Display for Attention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Attention {}

/// A bounded recovery loop ran out of safe proposals. Keep an existing
/// non-private checkpoint, never the proposal or coordinates themselves.
#[derive(Debug)]
pub(crate) struct Exhausted(pub(crate) &'static str);
impl std::fmt::Display for Exhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Exhausted {}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Hold {
    Explicit,
    #[allow(dead_code)]
    Scope,
    #[allow(dead_code)]
    Network,
    #[allow(dead_code)]
    Review,
}
impl Hold {
    pub(crate) fn decide(
        error: Option<&anyhow::Error>,
        stopped: bool,
        cancelled: bool,
        scope_changed: bool,
        progress: bool,
    ) -> Option<Self> {
        if stopped {
            return None;
        }
        if cancelled {
            return Some(Self::Explicit);
        }
        let err = error?;
        if scope_changed {
            return Some(Self::Scope);
        }
        // Never hold unconfirmed OS launches or partially posted unverified text for blind resume.
        if err.chain().any(|c| {
            c.is::<doudive_macos_sys::input::UnconfirmedLaunch>()
                || c.is::<doudive_macos_sys::input::PostedText>()
        }) {
            return None;
        }
        if doudive_ark::responses::transport_interrupted(err) && progress {
            return Some(Self::Network);
        }
        if err
            .chain()
            .any(|c| c.is::<Exhausted>() || c.is::<Attention>() || c.is::<Ambiguous>())
            && progress
        {
            return Some(Self::Review);
        }
        None
    }
}

#[derive(Clone, Default)]
pub(super) struct Watch(Arc<Mutex<State>>);

#[derive(Clone, Default)]
struct State {
    window: Option<focus::Surface>,
    document: Option<Arc<Document>>,
    native_editor: bool,
    missing_page: Option<Instant>,
    observed: Option<Instant>,
    edits: Arc<Mutex<Edits>>,
    text: TextLedger,
    // Only an action issued by this generation can authorize navigation.
    navigation: Option<Instant>,
    launching: bool,
    arriving: bool,
    away: bool,
    // Never reuse the image that occupied the screen during a switch.
    last_away: Option<Instant>,
    handoff: bool,
}
impl State {
    // An inline results view may briefly be all that remains in the
    // accessibility tree. Never pin that intermediate frame as a new tab.
    // Reject the entire observation, including its coordinates.
    fn incomplete_refresh(&self, s: &AxSnapshot) -> bool {
        self.native_editor
            && self.document.is_none()
            && self
                .window
                .as_ref()
                .is_some_and(|w| w.identifies(s.app_pid))
            && s.web.as_ref().is_some_and(|w| !w.in_dialog)
            && s.document.as_ref().is_some_and(|d| d.native_resource())
    }

    fn note_missing_page(&mut self, loss: Option<focus::FocusLoss>, now: Instant) {
        if loss == Some(focus::FocusLoss::OtherDocument) {
            self.missing_page.get_or_insert(now);
        } else {
            self.missing_page = None;
        }
    }

    #[allow(dead_code)]
    fn check(&self, monitor: &HumanInterruptMonitor) -> Result<(), focus::FocusLoss> {
        if let Some(s) = &self.window {
            s.check_focus()?;
        }
        if self.handoff
            || self
                .navigation
                .is_some_and(|issued| !monitor.changed_since(issued))
        {
            return Ok(());
        }
        let strict = self.away || self.observed.is_some_and(|t| monitor.changed_since(t));
        let same_document = self.document.as_ref().is_none_or(|doc| {
            if strict {
                doc.original_tab()
            } else {
                doc.is_current()
            }
        });
        same_document
            .then_some(())
            .ok_or(focus::FocusLoss::OtherDocument)
    }
    fn await_arrival(&mut self) {
        self.arriving = true;
        self.window = None;
        self.document = None;
        self.native_editor = false;
        self.missing_page = None;
        self.observed = None;
    }
}

// The OS can activate a target before the open call returns. Keep the
// previous owner unless the launch actually succeeds. The observer must
// not interpret that short interval as the user leaving the task.
struct Launch<'a>(&'a Mutex<State>);
impl Drop for Launch<'_> {
    fn drop(&mut self) {
        self.0.lock().launching = false;
    }
}

impl Watch {
    pub fn bind(&self, next: Option<focus::Surface>) {
        if next.as_ref().is_some_and(focus::Surface::is_own) {
            return;
        }
        let mut state = self.0.lock();
        if !state
            .window
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(a, b)| a.same_source(b))
        {
            state.document = None;
            state.native_editor = false;
            state.missing_page = None;
        }
        state.arriving = false;
        state.window = next;
    }

    #[cfg(test)]
    pub(super) fn unbound(&self) -> bool {
        self.0.lock().window.is_none()
    }

    pub fn inherit_edits(&self, original: &Self) {
        let (edits, text) = {
            let state = original.0.lock();
            (state.edits.clone(), state.text.clone())
        };
        let mut state = self.0.lock();
        state.edits = edits;
        state.text = text;
    }

    pub fn text_ledger(&self) -> TextLedger {
        self.0.lock().text.clone()
    }

    pub fn protect(&self, _s: Option<&AxSnapshot>, _action: &AgentAction) -> Result<()> {
        Ok(())
    }

    pub fn observe(&self, scene: &desktop::Scene, monitor: &HumanInterruptMonitor) {
        if scene.command_panel() {
            return;
        }
        let mut state = self.0.lock();
        if let Some(s) = &scene.controls {
            let then = state.observed.unwrap_or(scene.began);
            state.edits.lock().observe(
                s,
                monitor.readback_interrupted_since(then),
                monitor.typed_since(then),
            );
        }
        state.observed = Some(scene.began);
        if state.arriving || state.handoff {
            return;
        }
        if let Some(surface) = &scene.surface {
            if state.window.as_ref().is_none_or(|old| old.accepts(surface)) {
                // Keep the parent document window as the canonical owner while an
                // attached Save/Open sheet is open; otherwise closing the sheet
                // leaves `state.window` pointing at the destroyed dialog forever.
                let keep_owner = surface.is_dialog()
                    && state
                        .window
                        .as_ref()
                        .is_some_and(|old| old.has_window() && !old.is_dialog());
                if !keep_owner {
                    state.window = Some(surface.clone());
                }
                if let Some(s) = scene.controls.as_ref() {
                    if state.incomplete_refresh(s) {
                        return;
                    }
                    if let Some(doc) = &s.document {
                        let same_as_prev = state
                            .document
                            .as_ref()
                            .is_some_and(|old| old.same_page(doc));
                        state.document = Some(doc.clone());
                        state.native_editor = false;
                        // Keep an active agent-initiated navigation window alive briefly
                        // when an intermediate observation still sees the old tab before
                        // Safari finishes spawning a new target="_blank" tab.
                        if !same_as_prev
                            || state
                                .navigation
                                .is_some_and(|t| t.elapsed() >= Duration::from_secs(4))
                        {
                            state.navigation = None;
                        }
                    } else if !s.incomplete
                        && s.web.is_none()
                        && surface.identifies(s.app_pid)
                        && s.elements.iter().any(|e| {
                            e.is_text_editor() && !e.occluded && e.enabled && e.value != "[secure]"
                        })
                    {
                        state.native_editor = true;
                    }
                }
            }
        }
    }

    pub fn private_screen(&self) -> bool {
        let state = self.0.lock();
        state.handoff || state.arriving || state.launching
    }

    pub fn launching(&self) -> bool {
        self.0.lock().launching
    }
    pub fn switching(&self) -> bool {
        let state = self.0.lock();
        state.launching || state.arriving
    }
    pub fn launch(&self, open: impl FnOnce() -> Result<()>) -> Result<()> {
        {
            let mut state = self.0.lock();
            ensure!(!state.launching, "上一次应用切换还未返回");
            state.launching = true;
        }
        let _dispatch = Launch(&self.0);
        open()?;
        self.0.lock().await_arrival();
        Ok(())
    }

    pub fn handoff(&self, enabled: bool) {
        self.0.lock().handoff = enabled;
    }

    pub fn effect(&self, action: &AgentAction, issued: Instant) {
        let mut state = self.0.lock();
        match action {
            AgentAction::OpenApp { .. } | AgentAction::OpenUrl { .. } => {
                // Arrival has a separate PID, application or URL verifier.
                state.await_arrival();
            }
            AgentAction::Click { .. }
            | AgentAction::DoubleClick { .. }
            | AgentAction::LongPress { .. }
            | AgentAction::ModifierClick { .. }
            | AgentAction::AxPress { .. }
            | AgentAction::Hotkey { .. }
            | AgentAction::KeyHold { .. }
            | AgentAction::KeySequence { .. }
            | AgentAction::SiteSearch { .. }
            | AgentAction::Fill { .. }
            | AgentAction::TypeText { submit: true, .. } => state.navigation = Some(issued),
            _ => {}
        }
    }

    pub fn stale(&self, monitor: &HumanInterruptMonitor) -> bool {
        self.0
            .lock()
            .observed
            .is_some_and(|at| monitor.changed_since(at))
    }

    pub async fn foreground(&self, monitor: Arc<HumanInterruptMonitor>) -> bool {
        self.presence(monitor).await.is_ok()
    }

    pub async fn presence(
        &self,
        _monitor: Arc<HumanInterruptMonitor>,
    ) -> Result<(), focus::FocusLoss> {
        if self.0.lock().launching {
            return Err(focus::FocusLoss::Unavailable);
        }
        Ok(())
    }

    pub fn away(&self) -> bool {
        self.0.lock().away
    }

    pub fn mark_away(&self, loss: Option<focus::FocusLoss>) -> bool {
        let mut state = self.0.lock();
        state.note_missing_page(loss, Instant::now());
        let away = loss.is_some();
        if away {
            state.last_away = Some(Instant::now());
        }
        std::mem::replace(&mut state.away, away) != away
    }

    #[allow(dead_code)]
    pub fn page_unresolved(&self, monitor: &HumanInterruptMonitor) -> bool {
        let state = self.0.lock();
        state
            .missing_page
            .is_some_and(|since| since.elapsed() >= Duration::from_secs(12))
            && state
                .observed
                .is_some_and(|at| !monitor.human_changed_since(at))
    }

    pub fn fresh(&self, received: Instant) -> bool {
        let state = self.0.lock();
        !state.away && state.last_away.is_none_or(|away| received > away)
    }

    /// During planning, pin the first document of the original window
    /// before the owner consumes its first scene. Never follow another
    /// window, an intentional launch, or an in-flight navigation here.
    pub fn pin_first(
        &self,
        window: Option<&focus::Surface>,
        view: Option<&AxSnapshot>,
        began: Instant,
    ) {
        let Some((surface, s)) = window.zip(view) else {
            return;
        };
        if !surface.identifies(s.app_pid) {
            return;
        }
        let mut state = self.0.lock();
        if !state.arriving
            && !state.handoff
            && state.navigation.is_none()
            && state.document.is_none()
            && s.document.is_some()
            && !state.incomplete_refresh(s)
            && state
                .window
                .as_ref()
                .is_some_and(|old| old.accepts(surface))
        {
            state.window = Some(surface.clone());
            state.document = s.document.clone();
            state.observed.get_or_insert(began);
        }
    }

    pub fn matches(
        &self,
        window: Option<&focus::Surface>,
        view: Option<&doudive_macos_sys::AxSnapshot>,
        _monitor: &HumanInterruptMonitor,
    ) -> bool {
        if window.is_some_and(focus::Surface::is_own) {
            return false;
        }
        let state = self.0.lock();
        !view.is_some_and(|s| state.incomplete_refresh(s))
    }
}

impl Execution {
    // No planner, key, click or remote camera is active for a challenge.
    // Two separate clear AX samples are required after the user's handoff.
    pub(super) async fn await_handback(
        &self,
        desktop: &mut desktop::Desktop,
        original: &desktop::Scene,
        public_navigation: bool,
    ) -> Result<()> {
        let window = original.surface.clone().context("无法核对验证窗口")?;
        let page = original.controls.as_ref().and_then(|s| s.document.as_ref());
        self.watch.handoff(true);
        self.private.store(true, Ordering::Release);
        self.bind_surface(Some(window.clone()))?;
        self.interrupt.invalidate_input();
        bridge::set_waiting(Some("等你完成验证"));
        self.tip("请自行处理原页面上的验证或弹窗。处理完后会自动核对，不会代填或提交。");
        let mut clean = 0;
        loop {
            self.check()?;
            tokio::time::sleep(Duration::from_millis(360)).await;
            desktop.applied();
            let next = desktop.next().await?;
            let clear = next.surface.as_ref().is_some_and(|w| window.same_source(w))
                && next.controls.as_ref().is_some_and(|s| {
                    !s.incomplete
                        && window.identifies(s.app_pid)
                        && !s.elements.is_empty()
                        && !brain::handoff(s)
                        && !s.web.as_ref().is_some_and(|w| w.in_dialog)
                        && (public_navigation
                            || page.is_none_or(|doc| {
                                s.document.as_ref().is_some_and(|d| {
                                    doc.same_page(d) || doc.same_public_location(d)
                                })
                            }))
                })
                && self.interrupt.input_idle(true);
            clean = if clear { clean + 1 } else { 0 };
            if clean >= 2 {
                self.watch.handoff(false);
                self.watch.observe(&next, &self.interrupt);
                self.observation.lock().take();
                self.decision_frame.lock().take();
                self.field.lock().take();
                desktop.applied();
                bridge::set_waiting(None);
                bridge::append_log("验证界面已关闭，重新核对原任务");
                return self.check();
            }
        }
    }

    pub(super) async fn wait_for_input(&self, pointer: bool) -> Result<()> {
        let begin = Instant::now();
        let mut notified = false;
        loop {
            self.check()?;
            if self.interrupt.input_idle(pointer) && !self.editing_command.load(Ordering::Acquire) {
                break;
            }
            if !notified && begin.elapsed() > Duration::from_millis(400) {
                notified = true;
                bridge::set_waiting(Some("等你操作完"));
                bridge::overlay_move_cursor(0., 0., false);
            }
            tokio::time::sleep(Duration::from_millis(55)).await;
        }
        if notified {
            bridge::set_waiting(None);
        }
        self.check()
    }

    /// This check is repeated after expensive safety checks and immediately
    /// before entering blocking code. Never re-arm a plan after a real edit.
    pub(super) async fn input_token(&self, pointer: bool) -> Result<Arc<AtomicBool>> {
        self.before_effect().await?;
        self.wait_for_input(pointer).await?;
        self.wait_for_screen().await?;
        if self.active_task.lock().surface.is_some() {
            self.require_surface().await?;
        }
        self.before_effect().await?;
        let flag = self
            .interrupt
            .input_flag(&self.token, pointer)
            .ok_or(StaleClick)?;
        if self.watch.stale(&self.interrupt) || !self.watch.foreground(self.interrupt.clone()).await
        {
            return Err(StaleClick.into());
        }
        self.check()?;
        if self.feed.speaking() || flag.load(Ordering::Acquire) {
            return Err(StaleClick.into());
        }
        Ok(flag)
    }

    pub(super) async fn wait_for_screen(&self) -> Result<()> {
        let mut announced = false;
        let mut delay = 120;
        while self.frames.latest().is_none() && !self.has_fixture() {
            self.check()?;
            if !announced {
                bridge::set_waiting(Some("等屏幕恢复"));
                announced = true;
            }
            self.ensure_capture();
            if tokio::time::timeout(Duration::from_millis(delay), self.frames.newer_than(0))
                .await
                .is_ok()
            {
                break;
            }
            delay = (delay * 2).min(2000);
        }
        if announced {
            bridge::set_waiting(None);
        }
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_only_pauses_on_explicit_cancel_and_stop_always_wins() {
        use doudive_macos_sys::input::UnconfirmedLaunch;
        for issue in [UnconfirmedLaunch::Application, UnconfirmedLaunch::Page] {
            let e = anyhow::Error::new(issue).context("dispatch");
            assert_eq!(Hold::decide(Some(&e), false, false, false, true), None);
            assert_eq!(Hold::decide(Some(&e), true, false, false, true), None);
        }
        let posted = anyhow::anyhow!("transient focus loss").context(PostedText);
        assert_eq!(Hold::decide(Some(&posted), false, false, false, true), None);
        let attention = anyhow::Error::new(Attention("review".into()));
        assert_eq!(
            Hold::decide(Some(&attention), false, false, false, true),
            Some(Hold::Review)
        );
        assert_eq!(
            Hold::decide(Some(&attention), false, false, false, false),
            None
        );
        let blocked = anyhow::Error::new(Exhausted("目标未核实")).context("执行中");
        assert_eq!(
            Hold::decide(Some(&blocked), false, false, false, true),
            Some(Hold::Review)
        );
        for cancelled in [true, false] {
            for scope in [true, false] {
                assert_eq!(
                    Hold::decide(Some(&blocked), true, cancelled, scope, true),
                    None
                );
            }
        }
        assert_eq!(Hold::decide(None, false, false, true, true), None);
        assert_eq!(
            Hold::decide(None, false, true, false, true),
            Some(Hold::Explicit)
        );
        assert_eq!(
            Hold::decide(None, false, true, true, true),
            Some(Hold::Explicit)
        );
    }
    #[test]
    fn a_manual_edit_only_locks_that_field_and_never_stores_its_text() {
        let mut s: AxSnapshot = serde_json::from_value(serde_json::json!({
            "app_name":"Window","app_pid":98,"elapsed_ms":1.,
            "elements":[{"id":"e1","role":"AXTextField","title":"名称","focused":true,
                "value":"旧值","cx":50,"cy":80,"x1":1,"x2":100,"y1":70,"y2":90}]
        }))
        .unwrap();
        let mut edits = Edits::default();
        let key = AgentAction::TypeText {
            content: "x".into(),
            submit: false,
        };
        edits.observe(&s, false, false);
        assert!(!edits.conflict(&s, &key));
        s.elements[0].value = "手动值".into();
        edits.observe(&s, true, true);
        assert!(edits.conflict(&s, &key));
        s.elements[0].id = "e90".into();
        assert!(edits.conflict(&s, &key));
        assert!(edits.conflict(
            &s,
            &AgentAction::Edit {
                selection: None,
                edit: doudive_kernel::Edit {
                    field: "e90".into(),
                    changes: vec![]
                }
            }
        ));
        let mut other = s.elements[0].clone();
        other.id = "elsewhere".into();
        other.title = "日期".into();
        other.focused = false;
        s.elements.push(other);
        assert!(!edits.conflict(
            &s,
            &AgentAction::AxSetValue {
                element_id: "elsewhere".into(),
                value: "x".into(),
                fallback_x: None,
                fallback_y: None,
                target: "日期".into()
            }
        ));
        assert!(!edits.conflict(
            &s,
            &AgentAction::Click {
                x: 500.,
                y: 500.,
                target: "其他按钮".into()
            }
        ));
        s.app_pid = 17;
        assert!(!edits.conflict(&s, &key));
    }

    #[test]
    fn document_loss_time_does_not_include_another_window_or_a_recovered_page() {
        let mut state = State::default();
        let first = Instant::now();
        let later = first + Duration::from_secs(16);
        state.note_missing_page(Some(focus::FocusLoss::OtherDocument), first);
        state.note_missing_page(Some(focus::FocusLoss::OtherDocument), later);
        assert_eq!(state.missing_page, Some(first));
        state.note_missing_page(Some(focus::FocusLoss::OtherWindow), later);
        assert!(state.missing_page.is_none());
        state.note_missing_page(Some(focus::FocusLoss::OtherDocument), later);
        assert_eq!(state.missing_page, Some(later));
        state.note_missing_page(None, later);
        assert!(state.missing_page.is_none());
        state.native_editor = true;
        state.await_arrival();
        assert!(!state.native_editor);
    }

    #[test]
    fn waiting_for_a_window_is_not_a_new_task() {
        let watch = Watch::default();
        let peer = watch.clone();
        let previous = Instant::now();
        assert!(watch.mark_away(Some(focus::FocusLoss::OtherWindow)));
        assert!(!peer.mark_away(Some(focus::FocusLoss::OtherWindow)));
        assert!(peer.away());
        assert!(peer.mark_away(None));
        assert!(!watch.away());
        assert!(!watch.fresh(previous));
        assert!(watch.fresh(Instant::now() + Duration::from_millis(1)));
    }

    #[test]
    fn site_search_and_fill_authorize_navigation_transition() {
        let watch = Watch::default();
        let now = Instant::now();
        watch.effect(&AgentAction::SiteSearch { x: 100.0, y: 120.0 }, now);
        assert_eq!(watch.0.lock().navigation, Some(now));

        let watch2 = Watch::default();
        watch2.effect(
            &AgentAction::Fill {
                x: 100.0,
                y: 120.0,
                content: "商业航天".into(),
                replace: true,
                target: "搜索框".into(),
            },
            now,
        );
        assert_eq!(watch2.0.lock().navigation, Some(now));
    }
}
