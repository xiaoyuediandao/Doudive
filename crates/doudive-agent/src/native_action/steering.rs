//! Local, single-use browser navigation in a running native voice task.
//! Keep the original WAV in the existing FIFO. No speculative request,
//! second executor, new input lease or replacement of the original goal.
use super::*;

pub(crate) struct SteeringCapture {
    ids: (u64, u64, u64),
    share: u64,
    scene: tokio::sync::oneshot::Receiver<Scene>,
}

pub(crate) struct Steering {
    task: u64,
    rev: u64,
    scene: Arc<Scene>,
}

impl SteeringCapture {
    #[cfg(test)]
    pub(crate) async fn wait_ready(&self) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while self.scene.is_empty() {
                assert!(!self.scene.is_terminated());
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    pub(crate) fn start(rt: &Arc<DoudiveRuntime>, settings: &Settings) -> Option<Self> {
        if !settings.use_unified_native_audio()
            || !permitted(settings, &rt.effective_custom_instructions(settings))
            || !rt.task_ledger.accepts_voice_navigation()
            || !rt.task_ledger.is_screen_share_active()
            || rt.agent_audio_inbox.lock().is_none()
        {
            return None;
        }
        let (tx, scene) = tokio::sync::oneshot::channel();
        let capture = Self {
            ids: rt.task_ledger.current_ids(),
            share: rt.task_ledger.share_epoch(),
            scene,
        };
        let rt = rt.clone();
        tokio::task::spawn_blocking(move || {
            if !tx.is_closed() {
                if let Some(scene) = Scene::capture(&rt) {
                    let _ = tx.send(scene);
                }
            }
        });
        Some(capture)
    }

    /// Called only for a complete decoder final and an intact microphone
    /// utterance. Never wait on AX at the acoustic endpoint.
    pub(crate) fn finish(mut self, rt: &DoudiveRuntime, text: &str) -> Option<Steering> {
        let scene = self.scene.try_recv().ok()?;
        if self.ids != rt.task_ledger.current_ids()
            || scene.epoch != self.share
            || !rt.task_ledger.accepts_voice_navigation()
            || !crate::page_read::browser(&scene.bundle)
            || scene.ax.web.is_none()
            || scene.ax.incomplete
            || runner::detect_web_messaging(Some(&scene.ax))
            || scene
                .ax
                .elements
                .iter()
                .any(|e| e.focused && (e.is_text_editor() || e.value == "[secure]"))
        {
            return None;
        }
        let scene = bind_scene(rt, text, navigation_display(rt, text)?, &mut Some(scene))?;
        Some(Steering {
            task: self.ids.0,
            rev: self.ids.1.saturating_add(1),
            scene,
        })
    }
}

pub(crate) struct NavigationReceipt {
    rev: u64,
    action: AgentAction,
}

impl NavigationReceipt {
    pub(crate) fn description(&self, rev: u64) -> Option<String> {
        (self.rev == rev).then(|| self.action.short_description())
    }

    pub(crate) fn echoes(&self, rev: u64, next: &AgentAction) -> bool {
        if self.rev != rev {
            return false;
        }
        match (&self.action, next) {
            (
                AgentAction::Scroll { direction: a, .. },
                AgentAction::Scroll { direction: b, .. },
            ) => a == b,
            (AgentAction::Hotkey { keys: a, .. }, AgentAction::Hotkey { keys: b, .. }) => {
                a.eq_ignore_ascii_case(b)
            }
            (
                AgentAction::Click { target: a, x, y },
                AgentAction::Click {
                    target: b,
                    x: xx,
                    y: yy,
                }
                | AgentAction::DoubleClick {
                    target: b,
                    x: xx,
                    y: yy,
                },
            ) => {
                crate::live_runner::extract_ax_id_and_label(b).1.contains(a)
                    || (x - xx).hypot(y - yy) <= 6.
            }
            _ => false,
        }
    }
}

impl Steering {
    /// Consuming self is the only route to dispatch. An ambiguous result
    /// never falls through to an unbound model click on a different page.
    pub(crate) async fn dispatch(
        self,
        exec: &Execution,
        loop_id: u64,
    ) -> Option<NavigationReceipt> {
        let scene = self.scene;
        let (spoken, action) = scene.bound.lock().take()?;
        let ledger = &exec.task_ledger;
        let (task, rev, _) = ledger.current_ids();
        let risk = crate::safety::evaluate_local_risk(&action);
        if (self.task, self.rev) != (task, rev)
            || !ledger.accepts_voice_navigation()
            || ledger.is_speech_frozen()
            || ledger.is_send_authorized()
            || exec.user_speaking.load(Ordering::Acquire)
            || exec.token.load(Ordering::Acquire)
            || risk.suspicious
            || risk.hard_block_confirm
        {
            return None;
        }
        let rt = exec.runtime_arc();
        if !scene.current(&rt) {
            return None;
        }
        let ticket = navigation_ticket(exec, &scene, &action, &spoken)?;
        if (ticket.task_id, ticket.intent_rev) != (self.task, self.rev) {
            return None;
        }
        let token = exec.token.clone();
        let sent = tokio::task::spawn_blocking(move || {
            scene
                .dispatch(&rt, &token, &ticket, &action, loop_id)
                .filter(|ok| *ok)
                .map(|_| action)
        })
        .await
        .ok()??;
        Some(NavigationReceipt { rev, action: sent })
    }
}
