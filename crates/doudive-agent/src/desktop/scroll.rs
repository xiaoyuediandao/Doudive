//! Feedback from the *effect* of delivered scrolling. A proposal, wait,
//! changed AX handles or a clock tick gives no evidence of movement.
//! Never determines which control to press or whether a task is complete.
use anyhow::{ensure, Result};
use doudive_ark::types::AgentAction;
use doudive_macos_sys::AxSnapshot;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};

fn direction(action: &AgentAction) -> Option<&str> {
    match action {
        AgentAction::Scroll { direction, .. } => Some(direction),
        AgentAction::Hotkey { keys, .. } => {
            match keys.to_ascii_lowercase().replace(' ', "").as_str() {
                "cmd+down" | "command+down" | "pagedown" | "pgdown" | "pgdn" | "end" => {
                    Some("down")
                }
                "cmd+up" | "command+up" | "pageup" | "pgup" | "home" => Some("up"),
                _ => None,
            }
        }
        _ => None,
    }
}

struct View {
    page: u64,
    controls: u64,
    labels: u64,
    dense: bool,
    pixels: Vec<u8>,
}
impl View {
    fn read(snapshot: Option<&AxSnapshot>, pixels: &[u8]) -> Option<Self> {
        if snapshot.is_none() && pixels.is_empty() {
            return None;
        }
        let mut hasher = std::hash::DefaultHasher::new();
        let mut names = std::hash::DefaultHasher::new();
        let mut count = 0;
        if let Some(s) = snapshot {
            s.app_pid.hash(&mut hasher);
            if let Some(web) = &s.web {
                (&web.origin, &web.title, web.bounds, web.in_dialog).hash(&mut hasher);
            }
        }
        let page = hasher.finish();
        if let Some(s) = snapshot {
            for e in &s.elements {
                let shape = (
                    &e.role,
                    e.cy / 12,
                    e.cx / 12,
                    &e.title,
                    &e.value,
                    e.enabled,
                    e.checked,
                );
                if e.role == "AXStaticText" {
                    shape.hash(&mut names);
                } else {
                    shape.hash(&mut hasher);
                    count += 1;
                }
            }
        }
        Some(Self {
            page,
            controls: hasher.finish(),
            labels: names.finish(),
            dense: count >= 5,
            pixels: pixels.to_vec(),
        })
    }
    fn same(&self, other: &Self) -> bool {
        if self.page != other.page || self.controls != other.controls {
            return false;
        }
        // With no image, require substantial positive AX evidence including
        // visible text. Never infer a boundary from a lone sticky header.
        if self.pixels.is_empty() || other.pixels.is_empty() {
            return self.dense && other.dense && self.labels == other.labels;
        }
        let diff = doudive_vision::luma_diff_ratio(&self.pixels, &other.pixels);
        if self.dense && other.dense {
            // A moving clock should not restart a loop on an otherwise
            // identical form. Scrolling a long text pane still changes pixels.
            diff < 0.006
        } else {
            self.labels == other.labels && diff < 0.002
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    #[default]
    Clear,
    Edge,
    Review,
}
impl State {
    pub fn note(self) -> &'static str {
        match self{
            Self::Clear=>"",
            Self::Edge=>"刚才滚动后可见内容未变或已看过。先核对当前可见结果和未完成项。若仍缺信息，找准另一内容框或分区，避免原地重复。",
            Self::Review=>"多次滚动后仍是相同区域，本轮暂停翻页。按原始任务核对已选项、已填值和可见按钮，已满足的条件无需重做。优先处理当前缺项。仅在用户明确要求且条件齐备时才可执行最终确认。结果未出现时不得报完成，若需要新画面可短暂等待。",
        }
    }
    pub fn rejects(self, action: &AgentAction) -> bool {
        self == Self::Review && direction(action).is_some()
    }
}

#[derive(Default)]
pub(crate) struct Watch {
    trail: VecDeque<View>,
    pending: bool,
    repeated: u8,
    reviews: u8,
    last: Option<View>,
    state: State,
}
impl Watch {
    /// Called only after input dispatch, never when a tool is merely proposed.
    pub fn applied(&mut self, snapshot: Option<&AxSnapshot>, action: &AgentAction, pixels: &[u8]) {
        if direction(action).is_none() {
            if action.is_mutating_os_action() && !matches!(action, AgentAction::Hover { .. }) {
                *self = Self::default();
            }
            return;
        }
        if let Some(view) = View::read(snapshot, pixels) {
            self.trail.push_back(view);
            if self.trail.len() > 8 {
                self.trail.pop_front();
            }
            self.pending = true;
        } else {
            *self = Self::default();
        }
    }
    pub fn observe(&mut self, snapshot: Option<&AxSnapshot>, pixels: &[u8]) -> Result<State> {
        if self.trail.is_empty() {
            return Ok(State::Clear);
        }
        let Some(now) = View::read(snapshot, pixels) else {
            *self = Self::default();
            return Ok(State::Clear);
        };
        if !self.pending {
            // A speculative plan can be restarted several times on one
            // post-input view. Do not charge these as additional attempts.
            if self.last.as_ref().is_some_and(|last| !last.same(&now)) {
                *self = Self::default();
            }
            return Ok(self.state);
        }
        self.pending = false;
        if self
            .trail
            .back()
            .is_some_and(|previous| previous.page != now.page)
        {
            *self = Self::default();
            return Ok(State::Clear);
        }
        // Count consecutive returns to already-seen views, not changes in
        // direction. A deliberate backtrack to a pane followed by progress
        // must not stall. Moving between A and B repeatedly must.
        if self.trail.iter().any(|v| v.same(&now)) {
            self.repeated = self.repeated.saturating_add(1);
        } else {
            self.repeated = 0;
            self.reviews = 0;
        }
        self.state = match self.repeated {
            0 => State::Clear,
            1 => State::Edge,
            _ => {
                self.reviews += 1;
                ensure!(
                    self.reviews <= 2,
                    "多次滚动未发现新内容，已暂停，请指明要看的区域"
                );
                State::Review
            }
        };
        self.last = Some(now);
        Ok(self.state)
    }
    /// A wait or zoom can reveal a nested pane. Release the temporary
    /// mask after one model turn without forgetting real previous effects.
    pub fn reviewed(&mut self) {
        if self.state == State::Review {
            self.state = State::Edge
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::forms::tests::{control, view};
    use super::*;
    fn wheel(y: f64) -> AgentAction {
        AgentAction::Scroll {
            x: 410.,
            y,
            direction: "down".into(),
            amount: 410,
        }
    }
    fn end() -> AgentAction {
        AgentAction::Hotkey {
            keys: "cmd+down".into(),
            description: "末尾".into(),
        }
    }
    fn list() -> AxSnapshot {
        view(
            (0..8)
                .map(|n| control("AXButton", "编辑", 300, 350 + n * 50))
                .collect(),
        )
    }
    #[test]
    fn only_actual_motion_counts_and_new_content_unblocks() {
        let mut u = Watch::default();
        let mut v = view(vec![control("AXStaticText", "目录", 330, 200)]);
        let p = [120; 1600];
        for _ in 0..6 {
            assert_eq!(u.observe(Some(&v), &p).unwrap(), State::Clear);
        }
        for (action, want) in [(wheel(200.), State::Edge), (wheel(740.), State::Review)] {
            u.applied(Some(&v), &action, &p);
            v.elements[0].id.push('x');
            for _ in 0..5 {
                assert_eq!(u.observe(Some(&v), &p).unwrap(), want);
            }
        }
        assert!(u.state.rejects(&end()));
        u.reviewed();
        assert!(!u.state.rejects(&end()));
        u.applied(Some(&v), &end(), &p);
        assert_eq!(u.observe(Some(&v), &p).unwrap(), State::Review);
        u.reviewed();
        u.applied(Some(&v), &end(), &p);
        assert!(u.observe(Some(&v), &p).is_err());
        u.applied(Some(&v), &end(), &p);
        assert_eq!(u.observe(Some(&v), &[90; 1600]).unwrap(), State::Clear);
        u.applied(Some(&v), &wheel(470.), &[90; 1600]);
        v.elements[0].title.push('二');
        assert_eq!(u.observe(Some(&v), &[90; 1600]).unwrap(), State::Clear);
    }
    #[test]
    fn ignore_small_clock_updates_but_not_checkboxes_or_text_panes() {
        let mut u = Watch::default();
        let mut v = list();
        v.elements
            .push(control("AXStaticText", "运行中 00:01", 400, 210));
        let mut p = [240; 1600];
        for i in 0..2 {
            u.applied(Some(&v), &wheel(300.), &p);
            p[i] = 240;
            v.elements[8].title.push('0');
            u.observe(Some(&v), &p).unwrap();
        }
        assert_eq!(u.state, State::Review);
        v.elements[1].enabled = false;
        assert_eq!(u.observe(Some(&v), &p).unwrap(), State::Clear);
        for n in 0..10 {
            u.applied(Some(&v), &wheel(470.), &p);
            p[100..300].fill(n * 20);
            assert_eq!(u.observe(Some(&v), &p).unwrap(), State::Clear);
        }
    }
    #[test]
    fn detect_actual_cycles_no_pixels_and_allow_independent_navigation() {
        let mut u = Watch::default();
        let mut v = list();
        for s in [State::Clear, State::Edge, State::Review] {
            u.applied(Some(&v), &wheel(490.), &[]);
            v.elements[0].id.push('0');
            v.elements[1].enabled = !v.elements[1].enabled;
            assert_eq!(u.observe(Some(&v), &[]).unwrap(), s);
        }
        let click = AgentAction::Click {
            x: 320.,
            y: 400.,
            target: "编辑".into(),
        };
        assert!(!u.state.rejects(&click));
        u.applied(Some(&v), &click, &[]);
        assert_eq!(u.observe(Some(&v), &[]).unwrap(), State::Clear);
        for n in 0..14 {
            let mut action = wheel(400.);
            if let AgentAction::Scroll { direction, .. } = &mut action {
                *direction = if n % 2 == 0 { "up" } else { "down" }.into();
            }
            u.applied(Some(&v), &action, &[]);
            v.elements[2].title.push('x');
            assert_eq!(u.observe(Some(&v), &[]).unwrap(), State::Clear);
        }
    }
    #[test]
    fn image_only_fallback_observes_new_pixels() {
        let mut u = Watch::default();
        let p = [20; 800];
        u.applied(None, &wheel(530.), &p);
        assert_eq!(u.observe(None, &p).unwrap(), State::Edge);
        u.applied(None, &end(), &p);
        assert_eq!(u.observe(None, &p).unwrap(), State::Review);
        assert_eq!(u.observe(None, &[80; 800]).unwrap(), State::Clear);
    }
}
