//! Local, continuous outcome subscription. Only a matching event leaves
//! this task. Storing the latest frame alone loses brief confirmations.
//! No coordinates, arbitrary page text or executable arguments in the queue.
use super::screen::Signal;
use super::*;
use doudive_macos_sys::ax::Document;
use tokio::sync::Notify;

#[derive(Clone)]
pub(super) struct Bound {
    window: focus::Surface,
    document: Option<Arc<Document>>,
    since: Instant,
}

impl Bound {
    pub(super) fn from(scene: &desktop::Scene) -> Option<Self> {
        let window = scene.surface.as_ref()?;
        let s = scene.controls.as_ref()?;
        if !window.identifies(s.app_pid)
            || s.web.is_some() && s.document.is_none()
            || policy::handoff(s)
        {
            return None;
        }
        Some(Self {
            window: window.clone(),
            document: s.document.clone(),
            since: scene.began,
        })
    }
    pub(super) fn contains(&self, scene: &desktop::Scene) -> bool {
        let Some((owner, snapshot)) = scene.surface.as_ref().zip(scene.controls.as_ref()) else {
            return false;
        };
        scene.began >= self.since
            && owner.identifies(snapshot.app_pid)
            && self.window.same_window(owner)
            && match (&self.document, &snapshot.document) {
                (Some(before), Some(now)) => before.same_page(now),
                (None, None) => snapshot.web.is_none(),
                _ => false,
            }
    }
}

#[derive(Default)]
struct Queue {
    bound: Option<Bound>,
    armed: Vec<(usize, Signal)>,
    seen: Vec<usize>,
    // A postcondition can flash during a click, before the OS returns.
    // Arm it only at the input boundary, never during a consent prompt.
    pending: Option<(usize, Signal)>,
}

impl Queue {
    fn sample(&mut self, view: &doudive_macos_sys::AxSnapshot, editing: bool) -> bool {
        let previous = self.seen.len();
        for (i, s) in &self.armed {
            // A value temporarily appearing during a write is not readback.
            if (!editing || matches!(s, Signal::Visible(_)))
                && !self.seen.contains(i)
                && s.read(view)
            {
                self.seen.push(*i);
            }
        }
        self.seen.len() > previous
    }
}

/// Scoped to one Execution. The producer is independent of the planner
/// and of input dispatch. The single owner rechecks readiness on delivery.
#[derive(Default)]
pub(in crate::orchestrator) struct Events {
    opening: std::sync::OnceLock<Bound>,
    queue: Mutex<Queue>,
    wake: Notify,
}
impl Events {
    pub(super) fn opening(&self) -> Option<Bound> {
        self.opening.get().cloned()
    }
    pub(in crate::orchestrator) fn clear(&self) {
        *self.queue.lock() = Queue::default();
    }
    pub(super) fn anticipate(&self, scene: &desktop::Scene, i: usize, signal: Signal) {
        *self.queue.lock() = Queue {
            bound: Bound::from(scene),
            pending: Some((i, signal)),
            ..Default::default()
        };
    }
    pub(in crate::orchestrator) fn input_started(&self) {
        let mut q = self.queue.lock();
        if let Some(expected) = q.pending.take() {
            if let Some(bound) = q.bound.as_mut() {
                bound.since = Instant::now();
                q.armed.push(expected);
            }
        }
    }
    pub(in crate::orchestrator) fn observe(&self, scene: &desktop::Scene, editing: bool) {
        if self.opening.get().is_none() {
            if let Some(bound) = Bound::from(scene) {
                let _ = self.opening.set(bound);
            }
        }
        let mut q = self.queue.lock();
        if q.bound
            .as_ref()
            .is_some_and(|b| scene.began >= b.since && !b.contains(scene))
        {
            *q = Queue::default();
            return;
        }
        if q.armed.is_empty() || !q.bound.as_ref().is_some_and(|b| b.contains(scene)) {
            return;
        }
        if let Some(s) = &scene.controls {
            if q.sample(s, editing) {
                self.wake.notify_one();
            }
        }
    }
    pub(super) fn arm(&self, j: &Journey, scene: &desktop::Scene) {
        let mut q = self.queue.lock();
        if !q.bound.as_ref().is_some_and(|b| b.contains(scene)) {
            q.seen.clear();
        }
        q.pending = None;
        q.armed.clear();
        q.bound = Bound::from(scene);
        if q.bound.is_none() {
            q.seen.clear();
            return;
        }
        for i in j.agenda.ready() {
            if let Goal::Screen(s @ (Signal::Visible(_) | Signal::Field(..))) =
                &j.plan.steps[i].criterion
            {
                q.armed.push((i, s.clone()));
            }
        }
        q.seen.retain(|i| j.agenda.ready().any(|idx| idx == *i));
    }
    pub(super) fn drain(&self, j: &mut Journey, scene: &desktop::Scene) -> Result<usize> {
        let mut q = self.queue.lock();
        if q.seen.is_empty() {
            return Ok(0);
        }
        let hits = std::mem::take(&mut q.seen);
        if !q.bound.as_ref().is_some_and(|b| b.contains(scene)) {
            return Ok(0);
        }
        let mut count = 0;
        for i in hits {
            if !j.agenda.ready().any(|k| k == i) {
                continue;
            }
            let Goal::Screen(s) = &j.plan.steps[i].criterion else {
                continue;
            };
            // A named event can be transient. A field must still be correct.
            if !matches!(s, Signal::Visible(_))
                && !scene.controls.as_ref().is_some_and(|view| s.read(view))
            {
                continue;
            }
            let a = j.agenda.begin(i)?;
            j.agenda.verify(a, Proof::Screen(s.clone()))?;
            count += 1;
        }
        Ok(count)
    }
    pub(in crate::orchestrator) async fn ready(&self) {
        while self.queue.lock().seen.is_empty() {
            self.wake.notified().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    #[test]
    fn transient_event_survives_a_reverting_screen_but_mid_edit_value_is_not_readback() {
        let pulse = fixture(&[
            ("AXStaticText", "导出完成", ""),
            ("AXTextField", "名称", "演示"),
        ]);
        let vanished = fixture(&[("AXStaticText", "空闲", "")]);
        let mut queue = Queue {
            armed: vec![
                (3, Signal::Visible("导出完成".into())),
                (5, Signal::Field("名称".into(), "演示".into())),
            ],
            ..Default::default()
        };
        let mut hidden = pulse.clone();
        hidden.elements[0].occluded = true;
        assert!(!queue.sample(&hidden, true));
        assert!(queue.sample(&pulse, true));
        assert!(!queue.sample(&pulse, true));
        assert!(!queue.sample(&vanished, false));
        assert_eq!(queue.seen, vec![3]);
        assert!(queue.sample(&pulse, false));
        assert_eq!(queue.seen, vec![3, 5]);
    }
    #[tokio::test]
    async fn queued_evidence_revokes_speculation_without_waiting_for_a_remote_token() {
        let events = Events::default();
        let mut proposal_finished = false;
        let slow = async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            proposal_finished = true;
        };
        let produce = async {
            tokio::task::yield_now().await;
            let mut q = events.queue.lock();
            q.armed.push((0, Signal::Visible("发布完成".into())));
            assert!(q.sample(&fixture(&[("AXStaticText", "发布完成", "")]), false));
            events.wake.notify_one();
        };
        tokio::join!(produce, async {
            tokio::select! {biased;
                _=events.ready()=>{},
                _=slow=>panic!("obsolete model response won"),
            }
        });
        assert!(!proposal_finished);
    }
}
