//! Progress feedback on the original Seed function-call chain. Exactly
//! one outstanding batch. No extra socket, synthesized utterance, actions,
//! raw field contents or frames in the tool-result channel.
use super::*;
use doudive_ark::realtime::Duplex;

/// A response may be discarded while its tool batch is still waiting for
/// a receipt on the wire. Track IDs at ingress, before transcription can
/// buffer an event. Never acknowledge an old call as success, cancel new
/// input, or create an endless chain of replies to replies.
#[derive(Default)]
pub(super) struct Receipts {
    pending: Vec<String>,
    closed: bool,
    question: Option<String>,
    qualified: bool,
}

impl Receipts {
    pub(super) fn observe(&mut self, event: &Event, seen: &HashSet<String>) {
        match event {
            Event::Response(id) => {
                self.pending.clear();
                self.question = (!id.is_empty()).then(|| id.clone());
            }
            Event::Cancelled | Event::Done => {
                self.pending.clear();
                self.question = None;
            }
            Event::Calls(calls) if self.pending.is_empty() => {
                for call in calls {
                    if !call.call_id.is_empty()
                        && !seen.contains(&call.call_id)
                        && !self.pending.contains(&call.call_id)
                    {
                        self.pending.push(call.call_id.clone());
                    }
                }
                self.qualified = self.pending.len() == calls.len()
                    && calls.iter().all(|c| c.name != "gui_watch");
            }
            _ => {}
        }
    }
    pub(super) fn new_utterance(&mut self) {
        self.pending.clear();
        self.closed = false;
        self.qualified = false;
        self.question = None;
    }
    pub(super) fn answered(&mut self) {
        self.pending.clear();
    }
    /// Reuse only the *return address* of the last matching input item.
    /// The original proposed tool and all arguments stay discarded.
    pub(super) fn review(
        &self,
        final_item: Option<&str>,
        turn: u64,
        tx: &mpsc::Sender<BatchResult>,
    ) -> Option<(Follow, Review)> {
        if final_item.is_none()
            || self.question.as_deref() != final_item
            || self.pending.is_empty()
            || !self.qualified
            || self.closed
        {
            return None;
        }
        let (peer, attach) = Follow::from_ids(self.pending.clone(), true);
        Some((
            peer,
            Review {
                attach,
                output: Report {
                    ids: self.pending.clone(),
                    turn,
                    tx: tx.clone(),
                },
            },
        ))
    }
    pub(super) fn unclaimed(&mut self, seen: &mut HashSet<String>) -> Vec<(String, String)> {
        if self.closed || self.pending.is_empty() {
            return vec![];
        }
        let mut declined = Vec::new();
        for id in self.pending.drain(..) {
            if seen.len() < 1024 {
                seen.insert(id.clone());
                declined.push((
                    id,
                    "不再通过本次工具调用继续。结束本轮，等待用户下一次发言，不要重试。".to_owned(),
                ));
            }
        }
        self.closed = !declined.is_empty();
        declined
    }
    pub(super) fn decline(
        &mut self,
        seen: &mut HashSet<String>,
        socket: &Duplex,
        probe: &voice_report::Probe,
    ) -> Result<()> {
        let unused = self.unclaimed(seen);
        if !unused.is_empty() {
            socket.results(&unused)?;
            measure!(probe, "tools_declined", count = unused.len());
        }
        Ok(())
    }
}

type Attached = (perception::Feed, Arc<AtomicBool>);

pub(super) struct Review {
    attach: oneshot::Sender<Attached>,
    output: Report,
}
pub(super) struct Report {
    ids: Vec<String>,
    turn: u64,
    tx: mpsc::Sender<BatchResult>,
}
impl Review {
    pub(super) fn attach(self, job: &Execution) -> Report {
        let _ = self.attach.send((job.feed.clone(), job.token.clone()));
        self.output
    }
}
impl Report {
    pub(super) async fn finish(self, ok: bool) {
        let status = if ok {
            "已按整句核实结束。"
        } else {
            "整句任务已停止。不要重试。"
        };
        let rows = self
            .ids
            .into_iter()
            .map(|id| (id, status.to_owned()))
            .collect();
        let _ = self.tx.send((self.turn, rows, None)).await;
    }
}

pub(super) struct Follow {
    attach: oneshot::Receiver<Attached>,
    owner: Option<Attached>,
    pending: Vec<String>,
    last: u64,
    last_at: Option<Instant>,
    sent: u32,
    reviewed: bool,
}

// The watch tool carries a decimal identifier. The peer may echo the
// refresh label too. Only a zero slot can ever mean "look again", and
// Feed still checks the complete scene version and owner before use.
fn watch_choice(value: &Value) -> Option<u64> {
    if let Some(id) = value.as_u64() {
        return Some(id);
    }
    let s = value.as_str()?;
    let digits = if let Some(id) = s.strip_prefix("refresh ") {
        if !id.ends_with('0') {
            return None;
        }
        id
    } else {
        s
    };
    if digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

impl Follow {
    pub(super) fn mark_claimed(&self, seen: &mut HashSet<String>) {
        seen.extend(self.pending.iter().cloned());
    }
    pub(super) fn begin(calls: &[RealtimeCall]) -> (Self, oneshot::Sender<Attached>) {
        Self::from_ids(
            calls.iter().map(|call| call.call_id.clone()).collect(),
            false,
        )
    }
    fn from_ids(pending: Vec<String>, reviewed: bool) -> (Self, oneshot::Sender<Attached>) {
        let (tx, attach) = oneshot::channel();
        (
            Self {
                attach,
                owner: None,
                pending,
                reviewed,
                last: 0,
                last_at: None,
                sent: 0,
            },
            tx,
        )
    }
    pub(super) fn flush(
        &mut self,
        socket: &Duplex,
        probe: &voice_report::Probe,
        receipts: &mut Receipts,
    ) -> Result<()> {
        self.deliver(probe, |items| {
            socket.results(items)?;
            receipts.answered();
            Ok(())
        })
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
            last.1 = if self.reviewed && self.sent == 0 {
                format!("片段工具已弃用，当前进度来自整句复听后的新计划。{text}")
            } else {
                text
            };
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
            .and_then(|v| watch_choice(&v["choice"]))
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
    fn declined_batch_is_answered_once_and_does_not_accept_a_reply_as_input() {
        let mut receipts = Receipts::default();
        let mut seen = HashSet::new();
        let batch = Event::Calls(vec![call(0, 0), call(1, 0)]);
        receipts.observe(&Event::Response("first".into()), &seen);
        receipts.observe(&batch, &seen);
        let rows = receipts.unclaimed(&mut seen);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|(_, s)| !s.contains("已执行")));
        receipts.observe(&Event::Response("first".into()), &seen);
        receipts.observe(&Event::Calls(vec![call(2, 0)]), &seen);
        assert!(receipts.unclaimed(&mut seen).is_empty());
        receipts.observe(&Event::Done, &seen);
        receipts.new_utterance();
        receipts.observe(&batch, &seen);
        assert!(receipts.unclaimed(&mut seen).is_empty());
        receipts.observe(&Event::Calls(vec![call(3, 0)]), &seen);
        receipts.observe(&Event::Cancelled, &seen);
        assert!(receipts.unclaimed(&mut seen).is_empty());
    }

    #[test]
    fn corrected_utterance_may_only_follow_its_own_live_response() {
        let mut r = Receipts::default();
        let seen = HashSet::new();
        let (tx, _) = mpsc::channel(1);
        r.observe(&Event::Response("tail".into()), &seen);
        r.observe(&Event::Calls(vec![call(0, 0)]), &seen);
        assert!(r.review(Some("earlier"), 7, &tx).is_none());
        assert!(r.review(None, 7, &tx).is_none());
        let (peer, _) = r.review(Some("tail"), 7, &tx).unwrap();
        assert!(peer.reviewed);
        r.new_utterance();
        assert!(r.review(Some("tail"), 8, &tx).is_none());
        r.observe(&Event::Response("new".into()), &seen);
        r.observe(&Event::Calls(vec![call(1, 0)]), &seen);
        assert!(r.review(Some("new"), 8, &tx).is_none());
        r.answered();
        assert!(r.unclaimed(&mut HashSet::new()).is_empty());
    }

    #[test]
    fn refresh_can_never_select_a_control_or_refresh_a_different_scene() {
        assert_eq!(watch_choice(&Value::from(1011)), Some(1011));
        assert_eq!(watch_choice(&Value::from("1011")), Some(1011));
        for raw in [
            "",
            "+1010",
            "01010",
            "refresh 1011",
            "refresh 1010 1020",
            "refresh 1010\n",
            "1010 then 1011",
            "点击 1010",
            "184467440737095516160",
        ] {
            assert_eq!(watch_choice(&Value::from(raw)), None, "{raw:?}");
        }
        let feed = perception::Feed::default();
        feed.test_view();
        let old = feed.feedback(0).unwrap().0;
        let request = watch_choice(&Value::from(format!("refresh {old}0"))).unwrap();
        feed.progress(1, 2);
        let now = feed.feedback(old).unwrap().0;
        assert!(!feed.suggest(old, request));
        assert!(!feed.suggest(now, request));
        assert!(feed.suggest(now, now * 10));
        assert_eq!(feed.focus(), None);
        assert_eq!(feed.started(), 0);
    }

    #[test]
    fn a_new_observation_changes_the_next_choice_while_the_first_input_is_in_flight() {
        let probe = voice_report::Probe::default();
        let mut receipts = Receipts::default();
        let mut seen = HashSet::new();
        let (outgoing, _) = mpsc::channel(1);
        receipts.observe(&Event::Response("part-2".into()), &seen);
        receipts.observe(&Event::Calls(vec![call(0, 0)]), &seen);
        let (mut peer, report) = receipts.review(Some("part-2"), 12, &outgoing).unwrap();
        peer.mark_claimed(&mut seen);
        let feed = perception::Feed::default();
        assert!(report
            .attach
            .send((feed.clone(), Arc::new(AtomicBool::new(false))))
            .is_ok());
        let input = feed.input();
        feed.test_view();
        feed.progress(0, 3);
        feed.offer(vec![(1, "照片".into()), (2, "地图".into())]);
        peer.deliver(&probe, |items| {
            assert_eq!(items[0].0, "call-0");
            assert!(items[0].1.contains("\"in_flight\":true"));
            assert!(items[0].1.contains("\"matching_controls\":[]"));
            Ok(())
        })
        .unwrap();
        let obsolete = peer.last;
        let scene = serde_json::from_value(serde_json::json!({
            "app_name":"Lab","app_pid":42,"elapsed_ms":0.2,
            "elements":[{"id":"a","title":"地图","role":"AXButton","enabled":true,
                "value":"untrusted content","focused":false,"cx":100,"cy":100,
                "x1":90,"x2":110,"y1":90,"y2":110}]
        }))
        .unwrap();
        feed.test_scene(&scene, "分别打开日历、照片、地图");
        peer.receive(&call(1, obsolete * 10 + 1), &probe);
        assert!(feed.take_rank().is_none());
        peer.last_at = None;
        peer.deliver(&probe, |items| {
            assert_eq!(items[0].0, "call-1");
            assert!(items[0].1.contains("\"matching_controls\":[\"地图\"]"));
            assert!(!items[0].1.contains("untrusted"));
            Ok(())
        })
        .unwrap();
        assert_ne!(peer.last, obsolete);
        peer.receive(&call(2, peer.last * 10 + 2), &probe);
        // Receiving advice never issues another UI input.
        assert_eq!(feed.started(), 1);
        drop(input);
        assert_eq!(feed.take_rank(), Some(2));
        assert!(feed.take_rank().is_none());
        let actual = peer.finish(vec![("call-0".into(), "结束".into())]);
        assert_eq!(actual, vec![("call-2".to_owned(), "结束".to_owned())]);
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
