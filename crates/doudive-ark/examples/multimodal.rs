//! Run via scripts/bench_live.sh. Synthetic video + spoken color + text-only
//! marker. No desktop capture and no OS actions. A ping or HTTP 200 is not a pass.
use anyhow::{ensure, Result};
use doudive_ark::responses::InferenceOptions;
use doudive_ark::{
    AgentAction, MultimodalPart as Part, ResponsesClient, ResponsesTurnRequest, StreamEvent,
};
use doudive_config::{builtin_model_presets, resolve_api_key, ModelSpeed, OperatingMode, Settings};
use std::{env, fs, path::Path, time::Instant};
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<()> {
    let dir = env::args().nth(1).expect("fixture directory");
    let dir = Path::new(&dir);
    let (key, _) = resolve_api_key(None);
    ensure!(!key.is_empty(), "missing ARK_API_KEY");
    let base_url = if env::var_os("CATALOG_MODELS").is_some() {
        doudive_config::DEFAULT_ARK_BASE_URL.to_owned()
    } else {
        Settings::load().base_url
    };
    let client = ResponsesClient::new(base_url, key)?;
    let filter = env::var("MODELS").unwrap_or_default();
    let modes = env::var("FORMATS").unwrap_or_else(|_| "video+wav,embedded,frame+wav".to_owned());
    let repeats = env::var("REPEATS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1);
    let exact = env::var("CATALOG_MODELS").ok();
    let models =
        if let Some(ids) = exact {
            let models = ids
                .split(',')
                .map(str::trim)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            ensure!(
                (1..=8).contains(&models.len())
                    && models.iter().all(|s| !s.is_empty()
                        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')),
                "expected 1..8 model names"
            );
            models
        } else {
            builtin_model_presets()
                .into_iter()
                .filter(|p| filter.is_empty() || filter.split(',').any(|k| p.id.contains(k)))
                .map(|p| p.id)
                .collect()
        };
    let options = InferenceOptions {
        fast_tier: env::var("BENCH_TIER").as_deref() == Ok("fast"),
        disable_thinking: env::var("BENCH_REASONING").as_deref() == Ok("disabled"),
        ..Default::default()
    };
    let formats: Vec<_> = modes.split(',').map(str::trim).collect();
    for (i, format) in formats
        .iter()
        .copied()
        .cycle()
        .take(formats.len() * repeats)
        .enumerate()
    {
        let (color, expected) =
            [("蓝", 833.), ("绿", 167.), ("红", 500.)][(i % formats.len() + i / formats.len()) % 3];
        let mut parts = match format {
            "video+wav" => vec![Part::VideoMp4 {
                bytes: fs::read(dir.join("example.mp4"))?,
                fps: 1.,
            }],
            "embedded" => vec![Part::VideoMp4 {
                bytes: fs::read(dir.join(format!("{color}.mp4")))?,
                fps: 1.,
            }],
            "frame" | "frame+wav" => vec![Part::ImageJpeg {
                bytes: fs::read(dir.join("screen3.jpg"))?,
                detail: "low".into(),
            }],
            _ => anyhow::bail!("unknown format"),
        };
        if !matches!(format, "embedded" | "frame") {
            parts.push(Part::AudioWav {
                bytes: fs::read(dir.join(format!("{color}.wav")))?,
            });
        }
        let marker = format!("T{}", 137 + 29 * i);
        let instruction = if format == "frame" {
            format!("点击{color}色按钮")
        } else {
            "执行语音指令".into()
        };
        parts.push(Part::Text(format!("{instruction}，仅调用一次 gui_click。按钮位置以最后一帧为准，target 字段只填 {marker}。")));
        let mut jobs = tokio::task::JoinSet::new();
        for model in &models {
            let model = model.clone();
            let req = ResponsesTurnRequest {
                read_only: false,
                review_viewport: false,
                revision_only: false,
                allow_zoom: true,
                context_tools: vec![],
                model: model.clone(),
                mode: OperatingMode::Live,
                speed: ModelSpeed::Fastest,
                custom_instructions: String::new(),
                previous_response_id: None,
                enable_session_cache: false,
                tool_outputs: vec![],
                parts: parts.clone(),
                max_output_tokens: Some(768),
            };
            let client = client.clone();
            let marker = marker.clone();
            let format = format.to_owned();
            jobs.spawn(async move {
                let (tx, mut rx) = mpsc::unbounded_channel();
                let start = Instant::now();
                let network = tokio::spawn(async move {client.stream_with_options(req,Some(tx),options).await});
                let mut first = None;
                while let Some(event) = rx.recv().await {
                    if let StreamEvent::ToolCallReady(inv) = event {
                        first.get_or_insert((start.elapsed().as_millis(), inv.action));
                    }
                }
                match network.await.unwrap() {
                    Err(err) => println!("{format} {color} {model} error {}",err.to_string().chars().take(280).collect::<String>()),
                    Ok(comp) => {
                        let valid = matches!(&first, Some((_,AgentAction::Click{x,y,target})) if (x-expected).abs() < 108. && (y-500.).abs() < 86. && target==&marker);
                        println!("{format} {color} {model} {} first_action={}ms first_token={:.0}ms total={:.0}ms in={} out={} audio={} think={} served={} requested={} reasoning={} {:?}",
                            if valid && comp.tool_calls.len()==1 && (format=="frame" || comp.usage.audio_tokens>0) {"PASS"}else{"FAIL"},first.as_ref().map(|f|f.0).unwrap_or(0),comp.ttft_ms,comp.total_ms,comp.usage.input_tokens,comp.usage.output_tokens,comp.usage.audio_tokens,comp.usage.reasoning_tokens,comp.service_tier.as_deref().unwrap_or("unknown"),
                            if options.fast_tier{"fast"}else{"standard"}, if options.disable_thinking{"disabled"}else{"default"},first.map(|f|f.1));
                    }
                }
            });
        }
        while let Some(job) = jobs.join_next().await {
            job?;
        }
    }
    Ok(())
}
