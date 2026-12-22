//! Seed can emit a response, a tool and even response.done before the
//! last transcription delta. Buffer only until the same item's final
//! transcript arrives (or a brief backstop elapses), and only mark
//! `revised` when the final transcript meaningfully contradicts the
//! provisional text. Never block the media clock while waiting for ASR.
use super::*;

#[derive(Default)]
pub(super) struct FinalInput {
    waiting: Option<(String, String, Instant)>,
    speech_ended: bool,
    output: Option<Event>,
    frame: Option<Observation>,
    revised: bool,
}

fn canonical_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !"。！!，,、？?.;；".contains(*c))
        .collect::<String>()
        .to_ascii_lowercase()
}

fn strip_spoken_fillers(mut s: &str) -> &str {
    loop {
        let before = s;
        for prefix in [
            "麻烦你",
            "请你",
            "帮我",
            "那个",
            "这个",
            "呃",
            "嗯",
            "请",
            "你",
        ] {
            if let Some(rest) = s.strip_prefix(prefix) {
                if !rest.is_empty() {
                    s = rest;
                }
            }
        }
        for suffix in [
            "给我看一下",
            "给我看看",
            "我看一下",
            "给我看",
            "看一下",
            "看看",
            "一下",
            "吧",
            "啊",
            "呢",
            "呀",
            "哦",
            "哈",
        ] {
            if let Some(rest) = s.strip_suffix(suffix) {
                if !rest.is_empty() {
                    s = rest;
                }
            }
        }
        if s == before {
            break;
        }
    }
    s
}

fn ascii_tokens(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

fn meaningfully_revised(provisional: &str, final_text: &str) -> bool {
    let before = canonical_text(provisional);
    let after = canonical_text(final_text);
    if after.is_empty() || before == after || research::same_spoken_browser(&before, &after) {
        return false;
    }
    if ascii_tokens(&before) != ascii_tokens(&after) {
        return true;
    }
    const CONTROL_OR_NEG: &[&str] = &[
        "不", "别", "勿", "算了", "取消", "停", "暂停", "改为", "改成", "换个", "不是",
    ];
    if CONTROL_OR_NEG
        .iter()
        .any(|k| after.contains(k) != before.contains(k))
    {
        return true;
    }
    if let (Some(q_before), Some(q_after)) =
        (streaming::quick(provisional), streaming::quick(final_text))
    {
        if q_before.name == q_after.name && q_before.arguments == q_after.arguments {
            return false;
        }
    }
    let core_before = strip_spoken_fillers(&before);
    let core_after = strip_spoken_fillers(&after);
    if core_before == core_after {
        return false;
    }
    if core_before.chars().count() >= 4
        && core_after.chars().count() >= 4
        && core_before.replace('的', "") == core_after.replace('的', "")
    {
        return false;
    }
    // Seed-Realtime generates tools directly from audio tokens, often 300-500ms
    // ahead of the lagging ASR transcription channel. When final ASR is a pure
    // prefix continuation of the provisional text (e.g. "打开央视的官网我看" ->
    // "打开央视的官网我看一下新闻") with no negation, no numeric change, and no
    // newly revealed multi-step/observation/entry requirement, keep the ready tool.
    let prefix_growth = !core_before.is_empty()
        && core_before.chars().count() >= 4
        && core_after.starts_with(core_before)
        && !grounding::needs_observation(final_text)
        && !grounding::entry_requested(final_text)
        && !brain::compound(final_text);
    if prefix_growth {
        return false;
    }
    true
}

fn has_negation_or_cancel(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "不",
        "别",
        "勿",
        "算了",
        "取消",
        "停",
        "暂停",
        "改为",
        "改成",
        "换个",
        "不是",
        "撤销",
        "等一下",
        "等一等",
        "don't",
        "do not",
        "never",
        "cancel",
        "stop",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn is_destructive_target(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    [
        "提交", "发送", "确认", "确定", "保存", "删除", "清空", "移除", "购买", "下单", "支付",
        "付款", "转账", "授权", "登录", "退出", "关闭", "重启", "关机", "安装", "卸载", "发布",
        "submit", "send", "confirm", "delete", "remove", "buy", "pay", "order", "save", "quit",
        "close", "publish", "install", "login",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn safe_provisional(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && !has_negation_or_cancel(trimmed)
        && !unfinished_clause(trimmed)
        && !crate::safety::ask_each(trimmed)
        && !brain::sensitive(trimmed)
        && !brain::compound(trimmed)
        && !grounding::needs_observation(trimmed)
        && !grounding::entry_requested(trimmed)
        && !streaming::withdrawn(trimmed)
        && !focus::reported(focus::voice_request(trimmed))
}

fn is_instant_nav_calls(event: &Event) -> bool {
    let Event::Calls(calls) = event else {
        return false;
    };
    !calls.is_empty()
        && calls.iter().all(|c| match c.name.as_str() {
            "gui_scroll" => true,
            "gui_hotkey" => serde_json::from_str::<serde_json::Value>(&c.arguments)
                .ok()
                .and_then(|v| {
                    v.get("keys")
                        .and_then(|k| k.as_str())
                        .map(str::to_ascii_lowercase)
                })
                .is_some_and(|k| {
                    matches!(
                        k.trim(),
                        "cmd w" | "cmd [" | "cmd ]" | "cmd r" | "cmd up" | "cmd down"
                    )
                }),
            _ => false,
        })
}

fn is_instant_safe_calls(event: &Event, speech_ended: bool, provisional: Option<&str>) -> bool {
    if is_instant_nav_calls(event) {
        return true;
    }
    if !speech_ended {
        return false;
    }
    let Some(text) = provisional.filter(|t| safe_provisional(t)) else {
        return false;
    };
    let Event::Calls(calls) = event else {
        return false;
    };
    if calls.len() != 1 {
        return false;
    }
    let call = &calls[0];
    match call.name.as_str() {
        "gui_open_app" | "gui_open_url" | "gui_hover" => true,
        "gui_click" | "gui_double_click" => {
            !streaming::is_risky(text)
                && serde_json::from_str::<serde_json::Value>(&call.arguments)
                    .ok()
                    .and_then(|v| v.get("target")?.as_str().map(str::to_owned))
                    .is_some_and(|target| {
                        let label = target.rsplit_once('@').map_or(target.as_str(), |(n, _)| n);
                        !label.trim().is_empty() && !is_destructive_target(label)
                    })
        }
        _ => false,
    }
}

impl FinalInput {
    #[cfg(test)]
    pub(super) fn begin(&mut self, id: &str, text: &str) {
        self.begin_settled(id, text, false);
    }

    pub(super) fn begin_settled(&mut self, id: &str, text: &str, speech_ended: bool) {
        *self = Self {
            waiting: Some((id.to_owned(), text.to_owned(), Instant::now())),
            speech_ended,
            ..Default::default()
        };
    }

    /// Once local VAD confirms speech ended, any already-buffered safe
    /// reversible call can be released without waiting for lagging final ASR.
    pub(super) fn mark_speech_ended(&mut self) {
        self.speech_ended = true;
        if let (Some((_, text, _)), Some(output)) = (&self.waiting, &self.output) {
            if is_instant_safe_calls(output, true, Some(text.as_str())) {
                self.waiting = None;
            }
        }
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn waiting_for(&self, id: &str) -> bool {
        !id.is_empty() && self.waiting.as_ref().is_some_and(|(key, _, _)| key == id)
    }

    // One output for one turn. A cancelled or superseded turn never
    // leaves a runnable prediction, even if its transcript arrives later.
    pub(super) fn intercept(&mut self, event: Event, frame: Option<&Observation>) -> Option<Event> {
        self.defer(event, frame, false)
    }

    pub(super) fn defer(
        &mut self,
        event: Event,
        frame: Option<&Observation>,
        pending: bool,
    ) -> Option<Event> {
        let provisional = self.waiting.as_ref().map(|(_, t, _)| t.as_str());
        if !pending
            && self.output.is_none()
            && is_instant_safe_calls(&event, self.speech_ended, provisional)
        {
            self.clear();
            return Some(event);
        }
        if self.waiting.is_none() && !pending && self.output.is_none() {
            return Some(event);
        }
        match &event {
            Event::Calls(_) | Event::Reply { .. } => {
                if matches!(
                    &event,
                    Event::Reply { question_id, .. }
                        if !question_id.is_empty()
                            && self
                                .waiting
                                .as_ref()
                                .is_some_and(|(id, _, _)| question_id != id)
                ) {
                    return None;
                }
                if self.output.is_none() {
                    self.frame = frame.cloned();
                    self.output = Some(event);
                }
                None
            }
            Event::Done => {
                if self.output.is_none() {
                    self.output = Some(event);
                }
                None
            }
            Event::Cancelled | Event::Response(_) => {
                self.clear();
                Some(event)
            }
            _ => Some(event),
        }
    }

    pub(super) fn confirm(&mut self, id: &str, final_text: &str, probe: &voice_report::Probe) {
        let Some((expected, provisional, since)) = &self.waiting else {
            return;
        };
        if id != expected || id.is_empty() || final_text.trim().is_empty() {
            return;
        }
        self.revised = meaningfully_revised(provisional, final_text);
        measure!(
            probe,
            "final_input",
            initial = recognized_chars(provisional),
            chars = recognized_chars(final_text),
            elapsed_ms = since.elapsed().as_millis(),
            revised = self.revised
        );
        self.waiting = None;
    }

    /// Release a buffered server output if the final ASR delta never arrives,
    /// so a missing delta cannot stall or drop a valid tool batch or reply.
    pub(super) fn release_if_stale(&mut self, max_wait: Duration) {
        if self.output.is_some()
            && self
                .waiting
                .as_ref()
                .is_some_and(|(_, _, since)| since.elapsed() >= max_wait)
        {
            self.waiting = None;
        }
    }

    pub(super) fn ready(&mut self) -> Option<Event> {
        if self.waiting.is_some() {
            return None;
        }
        self.output.take()
    }

    pub(super) fn take(&mut self) -> (bool, Option<Observation>) {
        let prev = std::mem::take(self);
        (prev.revised, prev.frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reply() -> Event {
        Event::Reply {
            question_id: "1".into(),
            text: "answer".into(),
        }
    }
    #[test]
    fn wait_for_same_item_final_and_mark_revised_only_on_meaningful_change() {
        let mut hold = FinalInput::default();
        hold.begin("1", "打开火山引擎官网");
        assert!(hold.intercept(reply(), None).is_none());
        assert!(hold.intercept(Event::Done, None).is_none());
        let probe = voice_report::Probe::default();
        hold.confirm("2", "打开别的窗口", &probe);
        hold.confirm("1", "", &probe);
        assert!(hold.ready().is_none());
        hold.confirm("1", "打开火山引擎官网看看最近的新模型", &probe);
        assert!(matches!(hold.ready(), Some(Event::Reply { .. })));
        assert!(hold.ready().is_none());
        assert!(hold.take().0);
        assert!(!hold.take().0);
    }
    #[test]
    fn final_input_over_1200ms_with_same_text_is_not_revised() {
        let mut hold = FinalInput {
            waiting: Some((
                "1".into(),
                "打开 Safari".into(),
                Instant::now() - Duration::from_millis(2500),
            )),
            ..Default::default()
        };
        assert!(hold.intercept(Event::Calls(vec![]), None).is_none());
        hold.confirm("1", "打开 safari。", &voice_report::Probe::default());
        assert!(matches!(hold.ready(), Some(Event::Calls(_))));
        assert!(
            !hold.take().0,
            "identical transcript arriving after >1200ms must NOT be marked revised"
        );
    }
    #[test]
    fn stale_buffered_output_releases_without_dropping_or_revising() {
        let mut hold = FinalInput {
            waiting: Some((
                "1".into(),
                "点击保存".into(),
                Instant::now() - Duration::from_millis(700),
            )),
            ..Default::default()
        };
        assert!(hold.intercept(Event::Calls(vec![]), None).is_none());
        assert!(hold.ready().is_none());
        hold.release_if_stale(Duration::from_millis(600));
        assert!(matches!(hold.ready(), Some(Event::Calls(_))));
        assert!(!hold.take().0);
    }
    #[test]
    fn a_cancelled_or_superseded_prediction_cannot_be_replayed() {
        let probe = voice_report::Probe::default();
        for event in [Event::Cancelled, Event::Response("2".into())] {
            let mut hold = FinalInput::default();
            hold.begin("1", "继续");
            hold.intercept(reply(), None);
            hold.intercept(event, None);
            hold.confirm("1", "继续。", &probe);
            assert!(hold.ready().is_none());
        }
    }
    #[test]
    fn empty_response_before_final_waits_without_inventing_an_action() {
        let mut hold = FinalInput::default();
        hold.begin("q", "半句");
        assert!(hold.intercept(Event::Done, None).is_none());
        assert!(hold.ready().is_none());
        hold.confirm("q", "半句补全了", &voice_report::Probe::default());
        assert!(matches!(hold.ready(), Some(Event::Done)));
        assert!(hold.ready().is_none());
    }
    #[test]
    fn same_words_do_not_require_an_extra_model_call() {
        let mut hold = FinalInput::default();
        hold.begin("1", "打开 Safari");
        hold.intercept(reply(), None);
        hold.confirm("1", "打开 Safari。", &voice_report::Probe::default());
        assert!(hold.ready().is_some());
        assert!(!hold.take().0);
    }
    #[test]
    fn benign_spoken_fillers_do_not_discard_ready_tool_call() {
        for (before, after) in [
            ("打开央视官网", "呃，打开央视的官网，我看一下"),
            ("点开以色列那个新闻", "点开以色列那个新闻我看一下"),
            ("往下滑", "往下滑一下吧"),
            ("往上", "往上滑"),
            ("往下", "往下滑"),
            ("关了", "这关了"),
            ("呃打开央视的官网我看", "呃打开央视的官网我看一下新闻"),
            ("那个以色列那个新闻点开", "那个以色列那个新闻点开我看一下"),
        ] {
            assert!(!meaningfully_revised(before, after), "{before} -> {after}");
        }
        for (before, after) in [
            ("打开央视官网", "不要打开央视官网"),
            ("打开火山引擎官网", "打开火山引擎官网看看最近的新模型"),
            ("点击第1个", "点击第2个"),
        ] {
            assert!(meaningfully_revised(before, after), "{before} -> {after}");
        }
    }
    #[test]
    fn safe_settled_click_and_open_release_without_waiting_for_lagging_final_asr() {
        let click = |target: &str| {
            Event::Calls(vec![RealtimeCall {
                call_id: "c1".into(),
                name: "gui_click".into(),
                arguments: serde_json::json!({ "target": target }).to_string(),
            }])
        };
        let open_app = Event::Calls(vec![RealtimeCall {
            call_id: "c2".into(),
            name: "gui_open_app".into(),
            arguments: serde_json::json!({ "app_name": "Safari" }).to_string(),
        }]);

        // 1. Safe non-destructive click after speech ended releases immediately.
        let mut hold = FinalInput::default();
        hold.begin_settled("1", "点一下红色按钮", true);
        assert!(hold.intercept(click("红色按钮@500,500"), None).is_some());

        // 2. Safe open_app after speech ended releases immediately.
        let mut hold = FinalInput::default();
        hold.begin_settled("2", "打开 Safari", true);
        assert!(hold.intercept(open_app, None).is_some());

        // 3. Same click while user is STILL speaking stays buffered until mark_speech_ended().
        let mut hold = FinalInput::default();
        hold.begin_settled("3", "点一下红色按钮", false);
        assert!(hold.intercept(click("红色按钮@500,500"), None).is_none());
        assert!(hold.ready().is_none());
        hold.mark_speech_ended();
        assert!(hold.ready().is_some());

        // 4. Destructive target or risky/compound/negated captions ALWAYS wait for final ASR.
        for (caption, target) in [
            ("点一下提交订单", "提交订单@500,500"),
            ("点击删除按钮", "删除@500,500"),
            ("不要点红色按钮", "红色按钮@500,500"),
            ("先点红色按钮然后填表单", "红色按钮@500,500"),
        ] {
            let mut hold = FinalInput::default();
            hold.begin_settled("4", caption, true);
            assert!(
                hold.intercept(click(target), None).is_none(),
                "must stay buffered for ({caption}, {target})"
            );
        }
    }
}

#[cfg(test)]
mod deferred_output_tests {
    use super::*;
    #[test]
    fn simultaneous_second_reading_defers_a_tool_once_and_cancel_always_wins() {
        let mut hold = FinalInput::default();
        assert!(hold.defer(Event::Calls(Vec::new()), None, true).is_none());
        assert!(hold.defer(Event::Done, None, true).is_none());
        assert!(matches!(hold.ready(), Some(Event::Calls(_))));
        assert!(hold.ready().is_none());
        assert!(hold.defer(Event::Calls(Vec::new()), None, true).is_none());
        assert!(matches!(
            hold.defer(Event::Cancelled, None, true),
            Some(Event::Cancelled)
        ));
        assert!(hold.ready().is_none());
        assert!(hold.defer(Event::Done, None, true).is_none());
        hold.clear();
        assert!(hold.ready().is_none());
    }
}
