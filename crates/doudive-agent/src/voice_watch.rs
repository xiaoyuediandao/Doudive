//! Progress feedback on the original Seed function-call chain. Exactly
//! one outstanding batch. No extra socket, synthesized utterance, actions,
//! raw field contents or frames in the tool-result channel.
use super::*;
use doudive_ark::realtime::Duplex;

type Attached = (perception::Feed, Arc<AtomicBool>);
pub(super) struct Follow {
    attach: oneshot::Receiver<Attached>,
    owner: Option<Attached>,
    pending: Vec<String>,
    last: u64,
    last_at: Option<Instant>,
    sent: u32,
}

impl Follow {
    pub(super) fn begin(calls: &[RealtimeCall]) -> (Self, oneshot::Sender<Attached>) {
        let (tx, attach) = oneshot::channel();
        (
            Self {
                attach,
                owner: None,
                pending: calls.iter().map(|call| call.call_id.clone()).collect(),
                last: 0,
                last_at: None,
                sent: 0,
            },
            tx,
        )
    }
    pub(super) fn flush(&mut self, socket: &Duplex, probe: &voice_report::Probe) -> Result<()> {
        self.deliver(probe, |items| socket.results(items))
    }
    fn deliver(
        &mut self,
        probe: &voice_report::Probe,
        send: impl FnOnce(&[(String, String)]) -> Result<()>,
    ) -> Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        // Never stop listening at a fixed number of steps. Back off on
        // long tasks. feedback() still suppresses unchanged scenes.
        let cadence = match self.sent {
            0..=11 => 510,
            12..=29 => 1250,
            _ => 2500,
        };
        if self
            .last_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(cadence))
        {
            return Ok(());
        }
        if self.owner.is_none() {
            self.owner = self.attach.try_recv().ok();
        }
        let Some((feed, token)) = &self.owner else {
            return Ok(());
        };
        if token.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some((version, text)) = feed.feedback(self.last) else {
            return Ok(());
        };
        let mut items = std::mem::take(&mut self.pending)
            .into_iter()
            .map(|id| (id, "按同一任务处理，以批次末尾的进度为准。".to_owned()))
            .collect::<Vec<_>>();
        if let Some(last) = items.last_mut() {
            last.1 = text;
        }
        send(&items)?;
        self.sent = self.sent.saturating_add(1);
        self.last_at = Some(Instant::now());
        self.last = version;
        measure!(probe, "live_feedback", round = self.sent);
        Ok(())
    }

    pub(super) fn receive(&mut self, call: &RealtimeCall, probe: &voice_report::Probe) {
        if !self.pending.is_empty()
            || self.sent == 0
            || call.name != "gui_watch"
            || call.call_id.is_empty()
        {
            return;
        }
        let Some((feed, token)) = &self.owner else {
            return;
        };
        if token.load(Ordering::Acquire) {
            return;
        }
        let choice = serde_json::from_str::<Value>(&call.arguments).ok();
        let applied = choice
            .as_ref()
            .and_then(|v| {
                v["choice"]
                    .as_u64()
                    .or_else(|| v["choice"].as_str()?.parse().ok())
            })
            .is_some_and(|s| feed.suggest(self.last, s));
        measure!(
            probe,
            "live_suggestion",
            round = self.sent,
            accepted = applied
        );
        self.pending.push(call.call_id.clone());
    }

    pub(super) fn finish(self, mut results: Vec<(String, String)>) -> Vec<(String, String)> {
        if self.sent == 0 {
            return results;
        }
        match (self.pending.into_iter().next(), results.pop()) {
            (Some(id), Some((_, text))) => vec![(id, text)],
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(n: u32, choice: u64) -> RealtimeCall {
        RealtimeCall {
            call_id: format!("call-{n}"),
            name: if n == 0 {
                "gui_task".into()
            } else {
                "gui_watch".into()
            },
            arguments: format!(r#"{{"choice":{choice}}}"#),
        }
    }
    #[test]
    fn persistent_peer_can_follow_a_long_task_without_reusing_old_call_ids() {
        let p = voice_report::Probe::default();
        let (mut peer, connect) = Follow::begin(&[call(0, 0)]);
        let feed = perception::Feed::default();
        let token = Arc::new(AtomicBool::new(false));
        assert!(connect.send((feed.clone(), token.clone())).is_ok());
        feed.test_view();
        for n in 0..40 {
            feed.progress(n as usize, 40);
            peer.last_at = Instant::now().checked_sub(Duration::from_secs(3));
            peer.deliver(&p, |items| {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].0, format!("call-{n}"));
                Ok(())
            })
            .unwrap();
            assert_eq!(peer.sent, n + 1);
            peer.receive(&call(n + 1, peer.last * 10), &p);
            peer.deliver(&p, |_| panic!("duplicate output")).unwrap();
        }
        let end = peer.finish(vec![("call-0".into(), "完成".into())]);
        assert_eq!(end, vec![("call-40".into(), "完成".into())]);
    }
    #[test]
    fn cancelled_batch_never_turns_into_a_new_tool() {
        let (mut peer, connect) = Follow::begin(&[call(0, 0)]);
        let feed = perception::Feed::default();
        feed.test_view();
        assert!(connect
            .send((feed, Arc::new(AtomicBool::new(true))))
            .is_ok());
        peer.deliver(&voice_report::Probe::default(), |_| panic!("revoked"))
            .unwrap();
        assert_eq!(peer.sent, 0);
    }
}
