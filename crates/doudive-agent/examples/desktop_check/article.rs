//! A real WKWebView and a controlled, intentionally unhelpful first answer.
//! No microphone, browser history, desktop pixels or external network.
use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::{accept_async, tungstenite::Message};

pub(super) async fn loopback(listener: std::net::TcpListener) -> Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let mut ws = accept_async(listener.accept().await?.0).await?;
    for n in 0..2 {
        let body = loop {
            let msg = ws.next().await.context("missing article request")??;
            if let Message::Text(text) = msg {
                break text;
            }
        };
        let req: Value = serde_json::from_str(&body)?;
        let tools = req["tools"].as_array().context("no tools")?;
        let offers = |name: &str| tools.iter().any(|v| v["name"] == name);
        ensure!(
            offers("gui_scroll")
                && !offers("gui_click")
                && !offers("gui_type")
                && !offers("gui_hotkey"),
            "article permissions invalid {:?}",
            tools.iter().map(|v| &v["name"]).collect::<Vec<_>>()
        );
        ensure!(!body.contains("input_image"), "general screenshot attached");
        ensure!(!body.contains("PRIVATE-FIELD"), "editable value leaked");
        if n == 0 {
            ensure!(body.contains("37 days"), "missing below-fold evidence");
        }
        let (name, args) = if n == 0 {
            (
                "ask_user",
                json!({"kind":"blocked","question":"我目前无法操作或滚动这个网页。请点右侧「Renewal and expiration」。"}),
            )
        } else {
            (
                "present_brief",
                json!({"title":"演示页","sections":[{"heading":"积分有效期","body":"演示积分在 37 天后过期。"}]}),
            )
        };
        let item = json!({"type":"function_call","call_id":format!("call{n}"),"name":name,"arguments":args.to_string()});
        let id = format!("response{n}");
        for event in [
            json!({"type":"response.created","response":{"id":id}}),
            json!({"type":"response.output_item.done","item":item}),
            json!({"type":"response.completed","response":{"id":id,"output":[item],"usage":{"input_tokens":64,"output_tokens":24,"total_tokens":88}}}),
        ] {
            ws.send(Message::Text(event.to_string().into())).await?;
        }
    }
    Ok(())
}

pub(super) async fn exercise(check: &Check) -> Result<()> {
    check.require_target()?;
    let rt = &check.runtime;
    let geom = rt.frames.latest().context("missing test frame")?.geometry;
    let ax = doudive_macos_sys::AxEngine::new();
    let mut view = ax.capture_frontmost_bounded(Some(check.pid), None, geom, 120, 280);
    for _ in 0..4 {
        if view.document.is_some() {
            break;
        }
        println!(
            "CHECK AX cold {:?} incomplete={} elements={}",
            view.web.as_ref().map(|p| &p.origin),
            view.incomplete,
            view.elements.len()
        );
        sleep(Duration::from_millis(115)).await;
        check.require_target()?;
        view = ax.capture_frontmost_with_hint(Some(check.pid), None, geom, 140);
    }
    let page = view.web.as_ref().context("no web area")?;
    let doc = view.document.as_ref().context("no document")?;
    let [l, t, r, b] = page.bounds.map(f64::from);
    let (x, y) = geom.norm_to_logical(l + (r - l) * 0.48, t + (b - t) * 0.58);
    let text = doc.help_article_text();
    println!(
        "CHECK article origin={} article={} same={} hit={} chars={} below={}",
        page.origin,
        doc.is_help_article(),
        doc.original_tab(),
        doc.article_hit(x, y),
        text.chars().count(),
        text.contains("37 days")
    );
    ensure!(
        doc.is_help_article() && doc.original_tab() && doc.article_hit(x, y),
        "invalid anchor"
    );
    ensure!(
        text.contains("37 days") && !text.contains("PRIVATE-FIELD"),
        "body extraction failure"
    );
    let voice = check.dir.join("read.wav").exists();
    let peer = if voice {
        Some(rt.fixture_local_ears()?)
    } else {
        None
    };
    let start = if voice {
        // The synthetic peer owns no video upload. Enable the same
        // local article warmup as during an opted-in video session.
        rt.settings.write().enable_openai_live_video = true;
        check.clock.lock().await.reset_immediately();
        check.input("read").await?
    } else {
        let start = now();
        rt.handle_bridge_event(BridgeEvent::TextSubmit(
            "帮我查一下这个积分会过期吗？".into(),
        ));
        start
    };
    if voice {
        while !rt.fixture_citation_visible("37 days") {
            ensure!(now() < start + 1800, "no mounted citation");
            check.silence(10).await;
        }
        println!("CHECK citation appearance_ms={}", now() - start);
    }
    let scroll = check
        .wait_event(0, "read-forward", start + 4000)
        .await
        .context("no web scroll")?;
    while rt.task_ledger.is_verified_done_or_answered().is_none() {
        check.require_target()?;
        ensure!(
            now() < start + 5500,
            "missing answer {:?}",
            rt.task_ledger.current_phase()
        );
        sleep(Duration::from_millis(15)).await;
    }
    ensure!(
        !rt.task_ledger.is_awaiting_answer() && !check.events().contains("wrong-click"),
        "manual handoff or clicked"
    );
    let finish = now();
    if let Some(peer) = peer {
        use doudive_ark::openai_live_session::LiveSessionEvent;
        let id = rt.task_ledger.current_ids().0;
        peer.event_tx
            .send(LiveSessionEvent::InputTranscriptDelta {
                event_id: "answer-ack".to_owned(),
                delta: "订阅赠送的积分会过期吗？".to_owned(),
                start_ms: 20,
                end_ms: 3010,
            })
            .map_err(|_| anyhow::anyhow!("lost Live peer"))?;
        check.silence(400).await;
        ensure!(id == rt.task_ledger.current_ids().0, "repeated question");
        rt.handle_bridge_event(BridgeEvent::ToggleVoice(false));
    }
    println!(
        "CHECK actual scroll_ms={} answer_ms={}",
        scroll - start,
        finish - start
    );
    Ok(())
}
