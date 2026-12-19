//! A cold first proposal. No desktop input API. Only accepts local, synthetic dummy cards.
use doudive_ark::{
    AgentAction, MultimodalPart as Part, ResponsesClient, ResponsesTurnRequest, StreamEvent,
};
use doudive_config::{
    resolve_api_key, ModelSpeed, OperatingMode, Settings, DEFAULT_ACTION_MODEL, RECOVERY_MODEL,
};
use serde_json::Value;
use std::{
    env, fs,
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
#[tokio::main]
async fn main() {
    let root = env::args().nth(1).unwrap();
    let dir = Path::new(&root);
    let rows: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.join("set.json")).unwrap()).unwrap();
    let profiles = env::args().skip(2).collect::<Vec<_>>();
    assert!(
        !profiles.is_empty()
            && profiles
                .iter()
                .all(|p| matches!(p.as_str(), "fast" | "low" | "patch" | "seed"))
    );
    let (key, _) = resolve_api_key(None);
    assert!(!key.is_empty());
    let client = ResponsesClient::new(doudive_config::DEFAULT_ARK_BASE_URL, key).unwrap();
    let cap = env::var("PROBE_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(7100);
    println!("task,setting,proposal_ms,correct,prediction,expected,output_tokens,reasoning_tokens");
    for (j, item) in rows.into_iter().enumerate() {
        let mut order = profiles.clone();
        let n = order.len();
        order.rotate_left(j % n);
        let task = item["id"].as_str().unwrap().to_string();
        if let Ok(filter) = env::var("ONLY_PROBES") {
            if !filter.split(',').any(|v| v == task) {
                continue;
            }
        }
        for batch in order.chunks(2) {
            let mut pool = tokio::task::JoinSet::new();
            for p in batch {
                let goal = item["note"].as_str().unwrap();
                let mut parts = Vec::new();
                let model = match p.as_str() {
                    "seed" => RECOVERY_MODEL,
                    _ => DEFAULT_ACTION_MODEL,
                };
                let speed = match p.as_str() {
                    "low" => ModelSpeed::Default,
                    _ => ModelSpeed::Fastest,
                };
                if p == "patch" {
                    parts.push(Part::ImageJpeg {
                        bytes: fs::read(dir.join(format!("{task}-crop.jpg"))).unwrap(),
                        detail: "high".into(),
                    })
                }
                parts.push(Part::ImageJpeg {
                    bytes: fs::read(dir.join(format!("{task}.jpg"))).unwrap(),
                    detail: "high".into(),
                });
                let tip = if p == "patch" {
                    "\n第一张图仅用于阅读前台窗口。最后一张是完整屏幕，点击必须使用完整屏幕坐标。"
                } else {
                    ""
                };
                parts.push(Part::Text(format!("{goal}{tip}")));
                let req = ResponsesTurnRequest {
                    read_only: false,
                    review_viewport: false,
                    allow_zoom: true,
                    context_tools: vec![],
                    model: model.into(),
                    mode: OperatingMode::Live,
                    speed,
                    custom_instructions: Settings::default().custom_instructions,
                    previous_response_id: None,
                    enable_session_cache: false,
                    tool_outputs: vec![],
                    parts,
                    max_output_tokens: Some(2400),
                };
                let c = client.clone();
                let task = task.clone();
                let p = p.clone();
                let boxes = item["boxes"].clone();
                let expected = item["correct"].as_i64().unwrap();
                pool.spawn(async move {
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    let start = Instant::now();
                    let options = doudive_ark::responses::InferenceOptions {
                        fast_tier: false,
                        disable_thinking: false,
                    };
                    let mut net =
                        tokio::spawn(
                            async move { c.stream_with_options(req, Some(tx), options).await },
                        );
                    let mut chosen = -1;
                    let mut ms = 0;
                    let mut used = 0;
                    let mut thinking = 0;
                    let collect = async {
                        while let Some(event) = rx.recv().await {
                            if let StreamEvent::ToolCallReady(inv) = event {
                                if ms != 0 {
                                    continue;
                                }
                                ms = start.elapsed().as_millis();
                                if let AgentAction::Click { x, y, target } = inv.action {
                                    let opts = boxes.as_array().unwrap();
                                    let named = opts
                                        .iter()
                                        .position(|v| target == v["anchor"].as_str().unwrap());
                                    let point = opts.iter().position(|v| {
                                        (x - v["x"].as_f64().unwrap()).abs()
                                            <= v["hw"].as_f64().unwrap()
                                            && (y - v["y"].as_f64().unwrap()).abs()
                                                <= v["hh"].as_f64().unwrap()
                                    });
                                    if let Some(idx) = named.or(point) {
                                        chosen = idx as i64
                                    }
                                } else {
                                    chosen = -2
                                }
                            }
                        }
                        if let Ok(Ok(c)) = (&mut net).await {
                            used = c.usage.output_tokens;
                            thinking = c.usage.reasoning_tokens;
                        }
                    };
                    if tokio::time::timeout(Duration::from_millis(cap), collect)
                        .await
                        .is_err()
                    {
                        net.abort()
                    }
                    println!(
                        "{task},{p},{ms},{},{chosen},{expected},{used},{thinking}",
                        u8::from(chosen == expected)
                    );
                });
            }
            while let Some(job) = pool.join_next().await {
                job.unwrap();
            }
        }
    }
}
