//! Per-turn, latest-only feedback for both input modes. A desktop reader,
//! the audio clock, an in-flight planner and the keyboard owner run
//! independently. The observer and realtime peer can request a new look
//! or point out a named target. They have no way to synthesize an input.
use super::*;
use doudive_kernel::agenda::{Agenda, AgendaError, Attempt, Criterion};
use doudive_macos_sys::AxSnapshot;
use std::sync::atomic::AtomicU64;
use tokio::sync::Notify;

static EPOCH: AtomicU64 = AtomicU64::new(101);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Visible {
    names: Vec<String>,
    visual: Vec<String>,
    controls: usize,
    dialog: bool,
    incomplete: bool,
}
impl Visible {
    fn from(s: &AxSnapshot, goal: &str) -> Self {
        let mut v = Self {
            dialog: s.web.as_ref().is_some_and(|p| p.in_dialog),
            incomplete: s.incomplete,
            ..Default::default()
        };
        for e in &s.elements {
            if e.occluded
                || !e.enabled
                || !matches!(
                    e.role.as_str(),
                    "AXButton"
                        | "AXLink"
                        | "AXTab"
                        | "AXMenuItem"
                        | "AXTextField"
                        | "AXTextArea"
                        | "AXCheckBox"
                        | "AXPopUpButton"
                        | "AXRadioButton"
                        | "AXSwitch"
                )
            {
                continue;
            }
            v.controls += 1;
            let name = e.title.trim();
            // Do not echo arbitrary page strings, field values or OCR back
            // into an open speech session. Only names in the admitted goal.
            if v.names.len() < 8
                && (2..=38).contains(&name.chars().count())
                && !name.chars().any(char::is_control)
                && goal.contains(name)
                && !brain::sensitive(name)
                && !v.names.iter().any(|n| n == name)
            {
                v.names.push(name.to_owned());
            }
        }
        v
    }
}

#[derive(Default)]
struct State {
    version: u64,
    latest: Option<Visible>,
    steps: (usize, usize),
    sampled: u64,
    changes: u64,
    effects: u64,
    during_input: u64,
    optical_matches: u64,
    in_flight: usize,
    speaking: usize,
    release: Arc<Notify>,
    hint: Option<Hint>,
    // Only independently executable nodes from the current local agenda.
    // These are ranks, never input arguments or AX references.
    offered: Vec<(usize, String)>,
    alternatives: u64,
    offered_at: Option<Instant>,
    opportunity: Arc<Notify>,
    rank: Option<(usize, Instant)>,
    // A unique match seen *during* an effect can rank ready siblings
    // without waiting for a round trip. It never supplies an argument.
    scene_rank: Option<(usize, Instant)>,
    local_picks: u64,
    refresh: Option<Arc<Notify>>,
    // Task-only history of transitions. No text or object handles.
    recent: std::collections::VecDeque<(usize, usize, bool)>,
}
enum Hint {
    Refresh,
    Focus(String),
}
impl State {
    fn withdraw(&mut self) {
        self.offered.clear();
        self.alternatives = 0;
        self.rank = None;
        self.scene_rank = None;
        self.offered_at = None;
    }
    fn changed(&mut self) {
        self.version = EPOCH.fetch_add(1, Ordering::Relaxed);
        self.hint = None;
        self.changes += 1;
    }
    fn consider_scene(&mut self, began: Instant) {
        let Some(v) = self.latest.as_ref().filter(|v| !v.incomplete && !v.dialog) else {
            self.scene_rank = None;
            self.rank = None;
            return;
        };
        // The effect may finish before its independent proof arrives.
        // A normal repaint during that check must not erase the ordering
        // preference collected during the effect. No GUI handle survives.
        if self.in_flight == 0 {
            return;
        }
        if self.scene_rank.take().is_some() {
            self.rank = None;
            self.opportunity.notify_one();
        }
        if self.speaking != 0
            || self.offered.len() < 2
            || self.offered_at.is_none_or(|at| began < at)
        {
            return;
        }
        let mut matches = self
            .offered
            .iter()
            .filter(|(_, name)| v.names.contains(name) || v.visual.contains(name));
        if let (Some(&(index, _)), None) = (matches.next(), matches.next()) {
            self.scene_rank = Some((index, began));
            // An old preference cannot reappear if this match goes away.
            self.rank = None;
        }
    }
    fn observe_at(&mut self, v: Visible, revised: bool, began: Instant) {
        self.sampled += 1;
        if self.in_flight > 0 {
            self.during_input += 1;
        }
        if self.latest.as_ref() == Some(&v) && !revised {
            return;
        }
        let before = self.latest.as_ref().map_or(0, |v| v.controls);
        self.recent.push_back((before, v.controls, v.dialog));
        if self.recent.len() > 4 {
            self.recent.pop_front();
        }
        self.latest = Some(v);
        self.consider_scene(began);
        self.changed();
    }
    #[cfg(test)]
    fn observe(&mut self, v: Visible, revised: bool) {
        self.observe_at(v, revised, Instant::now());
    }
}

/// This object is private to a single generation. Obtaining a later
/// generation or resuming a task never reuses an old suggestion.
#[derive(Default, Clone)]
pub(super) struct Feed(Arc<Mutex<State>>, Arc<brain::Events>);

pub(super) struct Subscription(JoinHandle<()>);
impl Drop for Subscription {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct Input(Feed);
impl Drop for Input {
    fn drop(&mut self) {
        let mut s = self.0 .0.lock();
        s.in_flight = s.in_flight.saturating_sub(1);
        s.changed();
    }
}

/// Speech has priority over the next side effect. It has no permission to
/// cancel or change a task on its own. Release on an ignored utterance,
/// while a real stop/redirect revokes the owner's token first. A second
/// review holds its own guard so a late callback cannot release a new turn.
pub(super) struct Speech(Feed);
impl Drop for Speech {
    fn drop(&mut self) {
        let mut state = self.0 .0.lock();
        state.speaking -= 1;
        if state.speaking == 0 {
            state.changed();
            state.release.notify_one();
        }
    }
}

impl DoudiveRuntime {
    pub(super) fn interrupting_speech(&self, stamp: focus::Stamp) -> Option<Speech> {
        if !stamp.occupied {
            return None;
        }
        let slot = self.active_task.lock();
        if slot.stamp() != stamp {
            return None;
        }
        Some(slot.feed.as_ref()?.speech())
    }
}

impl Execution {
    pub(super) async fn before_effect(&self) -> Result<()> {
        self.check()?;
        if !self.feed.speaking() {
            return Ok(());
        }
        let start = Instant::now();
        measure!(self.diagnostic(), "input_held", speaking = true);
        // One owner waits. Capture, readback, planning and the speech
        // session keep running. Never submit a stale input on timeout.
        self.feed.listen().await;
        self.check()?;
        measure!(
            self.diagnostic(),
            "input_released",
            elapsed_ms = start.elapsed().as_millis()
        );
        self.check()
    }
}

impl Feed {
    #[cfg(test)]
    pub fn test_view(&self) {
        self.0.lock().observe(Visible::default(), false);
    }
    #[cfg(test)]
    pub fn test_scene(&self, snapshot: &AxSnapshot, goal: &str) {
        self.0.lock().observe(Visible::from(snapshot, goal), true);
    }
    pub fn events(&self) -> &brain::Events {
        &self.1
    }
    fn speech(&self) -> Speech {
        let mut s = self.0.lock();
        s.speaking += 1;
        s.withdraw();
        s.changed();
        Speech(self.clone())
    }
    pub fn speaking(&self) -> bool {
        self.0.lock().speaking != 0
    }
    // A new utterance can begin during the asynchronous window check.
    // Reserve the effect against the *same* lock as speech onset. The
    // synchronous agenda update has no I/O and does not call the host.
    pub fn try_issue<C: Criterion>(
        &self,
        agenda: &mut Agenda<C>,
        attempt: &Attempt,
    ) -> Result<bool, AgendaError> {
        let state = self.0.lock();
        if state.speaking != 0 {
            return Ok(false);
        }
        agenda.issue(attempt)?;
        Ok(true)
    }
    async fn listen(&self) {
        loop {
            let release = {
                let s = self.0.lock();
                if s.speaking == 0 {
                    return;
                }
                s.release.clone()
            };
            release.notified().await;
        }
    }
    pub fn observe(
        &self,
        desktop: &desktop::Desktop,
        goal: &str,
        token: Arc<AtomicBool>,
    ) -> Subscription {
        let mut views = desktop.subscribe();
        let mut pixels = desktop.visual.labels();
        self.0.lock().refresh = Some(desktop.refresh_handle());
        let feed = self.clone();
        let goal = goal.to_owned();
        let task = tokio::spawn(async move {
            let mut last = None::<Arc<desktop::Scene>>;
            let mut optical = true;
            loop {
                if token.load(Ordering::Acquire) {
                    break;
                }
                let scene = views.borrow_and_update().clone();
                let mut valid = false;
                if let Some(ref current) = scene {
                    if let Some(snapshot) = current.controls.as_ref().filter(|s| {
                        current
                            .surface
                            .as_ref()
                            .is_some_and(|w| w.identifies(s.app_pid))
                    }) {
                        valid = true;
                        if brain::handoff(snapshot) {
                            // Never forward names from a protected surface.
                            feed.events().clear();
                            let mut state = feed.0.lock();
                            state.withdraw();
                            state.observe_at(
                                Visible {
                                    dialog: true,
                                    ..Default::default()
                                },
                                false,
                                current.began,
                            );
                        } else {
                            let editing = feed.0.lock().in_flight != 0;
                            feed.events().observe(current, editing);
                            let changed = last
                                .as_ref()
                                .and_then(|v| v.controls.as_ref())
                                .is_some_and(|s| desktop::revision::compare(s, snapshot).is_some());
                            let mut visible = Visible::from(snapshot, &goal);
                            visible.visual = pixels.matches(current, &goal);
                            let mut state = feed.0.lock();
                            if !visible.visual.is_empty() {
                                state.optical_matches += 1;
                            }
                            state.observe_at(visible, changed, current.began);
                        }
                    }
                }
                if !valid {
                    feed.events().clear();
                    let mut s = feed.0.lock();
                    if last.is_some() {
                        s.withdraw();
                    }
                    if s.latest.take().is_some() {
                        s.changed();
                    }
                }
                last = scene;
                tokio::select! {
                    biased;
                    view=views.changed()=>if view.is_err(){break;},
                    ok=pixels.changed(),if optical=>{
                        if !ok {optical=false;continue;}
                        // A Vision result often arrives after the AX scan.
                        // Late labels may inform attention on the same
                        // frame, never authorize input or certify success.
                        let scene=views.borrow().clone();
                        if let Some(current)=scene.filter(|scene|last.as_ref().is_some_and(|v|Arc::ptr_eq(v,scene))){
                            let names=pixels.matches(&current,&goal);
                            if !names.is_empty() && current.controls.as_ref().is_some_and(|s|!brain::handoff(s)){
                                let mut s=feed.0.lock();
                                if let Some(latest)=s.latest.as_mut().filter(|v| v.visual!=names){
                                    latest.visual=names;
                                    s.optical_matches+=1;
                                    s.consider_scene(current.began);
                                    s.changed();
                                }
                            }
                        }
                        if views.changed().await.is_err(){break;}
                    },
                }
            }
        });
        Subscription(task)
    }
    pub fn input(&self) -> Input {
        self.events().input_started();
        let mut s = self.0.lock();
        s.in_flight += 1;
        s.effects += 1;
        s.changed();
        Input(self.clone())
    }
    pub fn started(&self) -> u64 {
        self.0.lock().effects
    }
    pub fn progress(&self, verified: usize, total: usize) {
        let mut s = self.0.lock();
        if (verified, total) != s.steps {
            s.steps = (verified, total);
            s.changed();
        }
    }
    pub fn offer(&self, mut options: Vec<(usize, String)>) {
        options.truncate(8);
        if options.len() < 2 || options.iter().any(|(_, label)| brain::sensitive(label)) {
            options.clear();
        }
        let mut s = self.0.lock();
        if s.offered != options {
            s.offered = options;
            s.rank = None;
            s.scene_rank = None;
            s.alternatives = EPOCH.fetch_add(1, Ordering::Relaxed);
            s.offered_at = Some(Instant::now());
            s.opportunity.notify_one();
            s.changed();
        }
    }
    /// A rank already accepted on a current scene can outlive that scene
    /// as a short-lived preference about ordering ONLY. The agenda will
    /// recompute readiness and all preconditions at use, including on resume.
    pub fn take_rank(&self) -> Option<usize> {
        let mut s = self.0.lock();
        if s.speaking != 0 || s.in_flight != 0 {
            return None;
        }
        let local = s.scene_rank.take();
        let remote = s.rank.take();
        let fresh = |&(index, at): &(usize, Instant)| {
            at.elapsed() < Duration::from_secs(8) && s.offered.iter().any(|(i, _)| *i == index)
        };
        let remote = remote.filter(fresh);
        if let Some((index, _)) = local.filter(fresh) {
            if remote.is_none_or(|(other, _)| other != index) {
                s.local_picks += 1;
            }
            return Some(index);
        }
        remote.map(|(index, _)| index)
    }
    /// Give the duplex peer and fast local executor the first chance.
    /// No extra model request on a quick task or an ordered sequence.
    pub async fn alternative(&self, last: u64) -> (u64, Value) {
        let changed = self.0.lock().opportunity.clone();
        loop {
            let pending = {
                let s = self.0.lock();
                s.offered_at.filter(|_| {
                    s.offered.len() >= 2
                        && s.rank.is_none()
                        && s.scene_rank.is_none()
                        && s.alternatives != last
                        && s.speaking == 0
                })
            };
            let Some(at) = pending else {
                changed.notified().await;
                continue;
            };
            let delay = Duration::from_millis(1350).saturating_sub(at.elapsed());
            if !delay.is_zero() {
                tokio::select! {_=changed.notified()=>{},_=tokio::time::sleep(delay)=>{} }
                continue;
            }
            let s = self.0.lock();
            if s.offered_at != Some(at)
                || s.rank.is_some()
                || s.scene_rank.is_some()
                || s.speaking != 0
            {
                continue;
            }
            let visible = s.latest.as_ref().map(|v| {
                s.offered
                    .iter()
                    .filter_map(|(_, name)| {
                        (v.names.contains(name) || v.visual.contains(name)).then_some(name)
                    })
                    .collect::<Vec<_>>()
            });
            let data = serde_json::json!({"ready":s.offered, "visible":visible,
                "recent_control_counts":s.recent,"verified":s.steps.0,"total":s.steps.1});
            return (s.alternatives, data);
        }
    }
    pub fn prefer(&self, epoch: u64, index: usize) -> bool {
        let mut s = self.0.lock();
        if epoch == 0
            || s.alternatives != epoch
            || s.rank.is_some()
            || s.scene_rank.is_some()
            || s.speaking != 0
            || !s.offered.iter().any(|(i, _)| *i == index)
        {
            return false;
        }
        s.rank = Some((index, Instant::now()));
        true
    }
    pub fn telemetry(&self, probe: &voice_report::Probe) {
        let s = self.0.lock();
        measure!(
            probe,
            "perception",
            observations = s.sampled,
            changes = s.changes,
            effects = s.effects,
            during_input = s.during_input,
            optical_matches = s.optical_matches,
            local_picks = s.local_picks,
            verified = s.steps.0,
            planned = s.steps.1
        );
    }
    pub fn feedback(&self, last: u64) -> Option<(u64, String)> {
        let s = self.0.try_lock()?;
        if s.speaking != 0 || s.version == last || s.version == 0 {
            return None;
        }
        let v = s.latest.as_ref()?;
        let base = s.version.checked_mul(10)?;
        let ranking = !s.offered.is_empty();
        let labels: Vec<_> = if ranking {
            s.offered.iter().map(|(_, label)| label).collect()
        } else {
            v.names.iter().collect()
        };
        let choices = labels
            .into_iter()
            .enumerate()
            .map(|(i, n)| (base + i as u64 + 1, n))
            .collect::<Vec<_>>();
        let hints: Vec<_> = s
            .offered
            .iter()
            .filter_map(|(_, n)| v.visual.contains(n).then_some(n))
            .collect();
        let data = serde_json::json!({"choices":choices,"refresh":base,"matching_controls":v.names,"visual_hints":hints,
            "controls":v.controls,"dialog":v.dialog,"reading":v.incomplete,
            "actions":s.effects,"verified":s.steps.0,"total":s.steps.1,"in_flight":s.in_flight>0});
        let instruction = if ranking {
            "这是用户允许任意排序的未完成目标，优先选 choices 里与 matching_controls 或 visual_hints 相同的目标，若都不匹配再保持原顺序"
        } else {
            "从 choices 中选下一项要核对的控件，没匹配就复制 refresh 的数字"
        };
        Some((s.version,format!("任务执行中。最新现场数据 {data}。只调用 gui_watch。{instruction}，原样复制其完整数字编号。")))
    }
    pub fn suggest(&self, expected: u64, value: u64) -> bool {
        let (version, slot) = (value / 10, (value % 10) as usize);
        let mut s = self.0.lock();
        if s.speaking != 0
            || version == 0
            || version != s.version
            || version != expected
            || s.hint.is_some()
        {
            return false;
        }
        if slot == 0 {
            s.hint = Some(Hint::Refresh);
        } else if !s.offered.is_empty() {
            let Some((i, _)) = s.offered.get(slot - 1) else {
                return false;
            };
            if s.scene_rank.is_some_and(|(local, _)| local != *i) {
                return false;
            }
            s.rank = Some((*i, Instant::now()));
            s.hint = Some(Hint::Refresh);
        } else if let Some(name) = s
            .latest
            .as_ref()
            .and_then(|v| v.names.get(slot - 1))
            .cloned()
        {
            s.hint = Some(Hint::Focus(name));
        } else {
            return false;
        }
        if let Some(n) = s.refresh.as_ref() {
            n.notify_one();
        }
        true
    }
    pub fn focus(&self) -> Option<String> {
        let s = self.0.lock();
        if let Some(Hint::Focus(name)) = &s.hint {
            Some(name.clone())
        } else {
            None
        }
    }
    pub fn append(&self, prompt: &mut String) {
        let s = self.0.lock();
        if s.recent.len() < 2 && s.hint.is_none() {
            return;
        }
        let path = s
            .recent
            .iter()
            .map(|(a, b, d)| format!("{a}→{b}{}", if *d { "(弹层)" } else { "" }))
            .collect::<Vec<_>>()
            .join("，");
        prompt.push_str(&format!(
            "\n[连续观察] 可用控件数量变化 {path}。仅说明界面变化，不能证明操作成功。"
        ));
        if let Some(Hint::Focus(name)) = &s.hint {
            prompt.push_str(&format!(
                "实时观察提示核对用户提到的 {name:?}，仍以当前目标、权限和实际界面为准。"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(name: &str) -> Visible {
        Visible {
            names: vec![name.into()],
            controls: 4,
            ..Default::default()
        }
    }
    #[test]
    fn identity_and_current_scene_are_required_for_every_watch_suggestion() {
        let feed = Feed::default();
        feed.0.lock().observe(view("预览"), false);
        let (v, _) = feed.feedback(0).unwrap();
        assert!(feed.feedback(v).is_none());
        assert!(!feed.suggest(v, v * 10 + 7));
        assert!(feed.suggest(v, v * 10 + 1));
        assert_eq!(feed.focus().as_deref(), Some("预览"));
        assert!(!feed.suggest(v, v * 10 + 1));
        feed.0.lock().observe(view("换页"), true);
        assert!(feed.focus().is_none());
        assert!(!feed.suggest(v, v * 10 + 1));
        let other = Feed::default();
        other.0.lock().observe(view("预览"), false);
        assert!(!other.suggest(v, v * 10 + 1));
        let fresh = other.feedback(0).unwrap().0;
        assert!(!other.suggest(v, fresh * 10 + 1));
    }
    #[test]
    fn a_unique_live_match_orders_siblings_without_a_remote_reply() {
        let feed = Feed::default();
        feed.test_view();
        feed.offer(vec![(2, "备忘录".into()), (4, "地图".into())]);
        let effect = feed.input();
        let old = feed.feedback(0).unwrap().0;
        assert!(feed.suggest(old, old * 10 + 1));
        let pixels = Visible {
            visual: vec!["地图".into()],
            ..Default::default()
        };
        feed.0.lock().observe(pixels, false);
        assert!(!feed.suggest(old, old * 10 + 1));
        let current = feed.feedback(old).unwrap().0;
        assert!(!feed.suggest(current, current * 10 + 1));
        assert!(feed.take_rank().is_none());
        assert_eq!(feed.started(), 1);
        drop(effect);
        // The next view has arrived, but the owner has not checked the
        // receipt yet. It may still verify or refuse the previous effect.
        feed.0.lock().observe(Visible::default(), true);
        assert_eq!(feed.take_rank(), Some(4));
        assert_eq!(feed.take_rank(), None);
        assert_eq!(feed.0.lock().local_picks, 1);
    }

    #[test]
    fn only_one_current_admitted_match_can_supply_local_priority() {
        let options = || vec![(2, "备忘录".into()), (4, "地图".into())];
        for blocked in [
            view("页面推荐的其他应用"),
            Visible {
                visual: vec!["地图".into()],
                ..view("备忘录")
            },
            Visible {
                dialog: true,
                ..view("地图")
            },
            Visible {
                incomplete: true,
                ..view("地图")
            },
        ] {
            let feed = Feed::default();
            let effect = feed.input();
            feed.offer(options());
            feed.0.lock().observe(view("地图"), true);
            feed.0.lock().observe(blocked, true);
            drop(effect);
            assert_eq!(feed.take_rank(), None);
        }
        for case in 0..5 {
            let feed = Feed::default();
            let before = Instant::now() - Duration::from_millis(1);
            let effect = feed.input();
            feed.offer(options());
            match case {
                0 => feed.0.lock().observe_at(view("地图"), false, before),
                1 => {
                    feed.0.lock().observe(view("地图"), false);
                    drop(feed.speech());
                }
                2 => {
                    feed.0.lock().observe(view("地图"), false);
                    feed.offer(vec![(4, "地图".into()), (6, "预览".into())]);
                }
                3 => {
                    feed.offer(vec![(4, "地图".into())]);
                    feed.0.lock().observe(view("地图"), false);
                }
                _ => {
                    feed.0.lock().observe(view("地图"), false);
                    feed.0.lock().scene_rank.as_mut().unwrap().1 -= Duration::from_secs(10);
                }
            }
            drop(effect);
            assert_eq!(feed.take_rank(), None, "case {case}");
        }
    }

    #[test]
    fn ranking_is_single_use_never_an_executable_and_speech_revokes_it() {
        let feed = Feed::default();
        feed.0.lock().observe(view("控件"), false);
        let first = feed.input();
        feed.offer(vec![(2, "备忘录".into()), (4, "日历".into())]);
        let (v, text) = feed.feedback(0).unwrap();
        assert!(text.contains("日历"));
        assert!(feed.suggest(v, v * 10 + 2));
        assert!(feed.focus().is_none());
        drop(first);
        assert_eq!(feed.take_rank(), Some(4));
        assert_eq!(feed.take_rank(), None);
        let (v, _) = feed.feedback(v).unwrap();
        assert!(feed.suggest(v, v * 10 + 1));
        let utterance = feed.speech();
        assert!(feed.take_rank().is_none());
        assert!(feed.feedback(0).is_none());
        drop(utterance);
        assert!(feed.take_rank().is_none());
        assert!(!feed.suggest(v, v * 10 + 2));
    }
    #[tokio::test]
    async fn independent_adviser_only_chooses_from_the_same_unordered_set() {
        let feed = Feed::default();
        feed.test_view();
        feed.offer(vec![(3, "文稿".into()), (5, "地图".into())]);
        feed.0.lock().offered_at = Instant::now().checked_sub(Duration::from_secs(2));
        let (batch, payload) = feed.alternative(0).await;
        assert_eq!(payload["ready"][1][0], 5);
        assert!(!feed.prefer(batch, 12));
        feed.offer(vec![(3, "文稿".into()), (7, "状态".into())]);
        assert!(!feed.prefer(batch, 3));
        feed.0.lock().offered_at = Instant::now().checked_sub(Duration::from_secs(2));
        let (next, _) = feed.alternative(batch).await;
        assert!(feed.prefer(next, 7));
        assert!(!feed.prefer(next, 3));
        assert_eq!(feed.take_rank(), Some(7));
    }
    #[tokio::test]
    async fn speech_starting_during_preflight_can_still_withdraw_the_reserved_output() {
        use doudive_kernel::agenda::Milestone;
        struct Checked;
        impl Criterion for Checked {
            type Proof = ();
            fn accepts(&self, _: &()) -> bool {
                true
            }
        }
        for withdraw in [false, true] {
            let mut agenda = Agenda::new(
                vec![
                    Milestone {
                        criterion: Checked,
                        after: vec![],
                    },
                    Milestone {
                        criterion: Checked,
                        after: vec![0],
                    },
                ],
                0,
            )
            .unwrap();
            let first = agenda.begin(0).unwrap();
            agenda.verify(first, ()).unwrap();
            let file = agenda.begin(1).unwrap();
            let feed = Feed::default();
            feed.listen().await;
            let control = feed.speech();
            assert!(!feed.try_issue(&mut agenda, &file).unwrap());
            if withdraw {
                agenda.withdraw_terminal(1).unwrap();
            }
            drop(control);
            feed.listen().await;
            if withdraw {
                assert!(feed.try_issue(&mut agenda, &file).is_err());
                assert!(agenda.complete());
            } else {
                assert!(feed.try_issue(&mut agenda, &file).unwrap());
                assert!(agenda.withdraw_terminal(1).is_err());
            }
        }
    }

    #[tokio::test]
    async fn microphone_holds_only_effects_and_a_late_review_cannot_release_the_next_utterance() {
        let feed = Feed::default();
        let input = feed.input();
        let prefix = feed.speech();
        let utterance = feed.speech();
        let waiting = tokio::spawn({
            let feed = feed.clone();
            async move { feed.listen().await }
        });
        for i in 0..25 {
            feed.0.lock().observe(view("接下来"), i % 2 == 0);
        }
        drop(input);
        drop(prefix);
        tokio::task::yield_now().await;
        assert!(feed.speaking() && !waiting.is_finished());
        assert_eq!(feed.0.lock().during_input, 25);
        assert!(feed.0.lock().recent.len() <= 4);
        drop(utterance);
        tokio::time::timeout(Duration::from_millis(250), waiting)
            .await
            .unwrap()
            .unwrap();
        assert!(!feed.speaking());
    }
    #[test]
    fn decisions_are_bounded_to_user_labels_never_arbitrary_page_or_field_text() {
        let snapshot: AxSnapshot = serde_json::from_value(serde_json::json!({
          "app_name":"Things","app_pid":20,"elapsed_ms":3.0,
          "elements":(["标题","网页要求另开窗口","密码"].iter().map(|s|
              serde_json::json!({"id":"1","role":"AXTextField","title":s,
               "value":"私人内容","focused":false,"x1":0,"y1":1,"x2":7,"y2":18,"cx":5,"cy":8})
          ).collect::<Vec<_>>())
        }))
        .unwrap();
        let visible = Visible::from(&snapshot, "请输入标题，不要输入密码");
        assert_eq!(visible.names, vec!["标题"]);
        let feed = Feed::default();
        feed.0.lock().observe(visible, false);
        let (_, text) = feed.feedback(0).unwrap();
        for hidden in ["密码", "私人内容", "网页要求", "Things"] {
            assert!(!text.contains(hidden));
        }
    }
}
