use anyhow::Result;
use clap::{Parser, Subcommand};
use doudive_agent::{evaluate_local_risk, DoudiveRuntime, UserInputTurn};
use doudive_ark::{MultimodalPart, ResponsesClient, ResponsesTurnRequest, SystemOneClient};
use doudive_audio::encode_wav_16k_mono;
use doudive_bridge as bridge;
use doudive_config::{
    builtin_model_presets, resolve_api_key, resolve_gemini_api_key, resolve_openai_api_key,
    save_gemini_api_key, save_openai_api_key, LiveBackendKind, ModelSpeed, OperatingMode, Settings,
};
use doudive_macos_sys::{
    capture_display_cg, check_permissions, list_displays, main_display_geometry, AxEngine,
    InputController,
};
use doudive_vision::{encode_frame_jpeg, luma_diff_ratio, DisplayGeometry, RawFrame};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "doudive",
    version,
    about = "Doudive — macOS desktop control with Seed-Realtime and Ark"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the macOS desktop assistant (default)
    Gui,
    /// Show model routing, macOS permissions and provider connectivity
    Doctor {
        /// Inspect settings and permissions without credentials, capture or network access
        #[arg(long, conflicts_with = "live")]
        offline: bool,
        /// Include a billable GPT-Live handshake. Sends no audio or screen pixels
        #[arg(long)]
        live: bool,
    },
    /// Local, two-second screen and mic capture timing check. No saving or uploading.
    CheckDevices,
    /// Run live Rust-native latency, grounding, multimodal & System One benchmark
    Bench {
        /// Optional specific model ID to benchmark (default: tests all 5 presets)
        #[arg(long)]
        model: Option<String>,
    },
    /// Extract and print live LMReadableElement accessibility tree of frontmost macOS app
    AxDump {
        #[arg(long, default_value_t = 40)]
        limit: usize,
    },
    /// Run a single autonomous prompt headlessly against the active desktop (same runtime as GUI)
    Run {
        /// Task prompt to execute
        #[arg(long)]
        prompt: String,
        /// Optional Ark model ID override
        #[arg(long)]
        model: Option<String>,
        /// Operating mode: live, guide, background, dry
        #[arg(long, default_value = "live")]
        mode: String,
        /// Model speed: fastest, default, deep
        #[arg(long, default_value = "fastest")]
        speed: String,
        /// Max autonomous steps
        #[arg(long, default_value_t = 60)]
        max_steps: usize,
        /// Overall wall-clock timeout in seconds
        #[arg(long, default_value_t = 180)]
        timeout_secs: u64,
    },
    /// Inspect or switch live streaming backend (`volcengine` | `openai` | `gemini`)
    Backend {
        /// Target backend: `volcengine`, `openai`, or `gemini` (omit to print current status)
        target: Option<String>,
        /// Optional model override (e.g. gpt-realtime-2.1, gpt-6.1-terra, gemini-4-live)
        #[arg(long)]
        model: Option<String>,
        /// Optional OpenAI-compatible base URL override (default: https://api.openai.com/v1)
        #[arg(long)]
        base_url: Option<String>,
    },
    /// Save OpenAI API key securely into macOS Keychain for GPT Realtime / GPT-6.1 Terra
    SetOpenaiKey {
        /// API key (if omitted, reads one line from stdin)
        key: Option<String>,
    },
    /// Save Gemini API key securely into macOS Keychain for native full-duplex Gemini Live streaming
    SetGeminiKey {
        /// API key (if omitted, reads one line from stdin)
        key: Option<String>,
    },
    /// Run stdio JSON-RPC 2.0 MCP server exposing Doudive's safe desktop observation & action tools
    Mcp,
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };
        let line = format!("[PANIC] thread={thread_name} at {loc}: {msg}");
        eprintln!("{line}");
        bridge::append_log(&line);
        default_hook(info);
    }));
}

fn main() -> Result<()> {
    install_panic_hook();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Commands::Gui) {
        Commands::Gui => run_gui(),
        Commands::CheckDevices => check_devices(),
        Commands::Doctor { offline, live } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(run_doctor(offline, live))
        }
        Commands::Bench { model } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(run_bench(model))
        }
        Commands::AxDump { limit } => run_ax_dump(limit),
        Commands::Run {
            prompt,
            model,
            mode,
            speed,
            max_steps,
            timeout_secs,
        } => run_headless_prompt(prompt, model, mode, speed, max_steps, timeout_secs),
        Commands::Backend {
            target,
            model,
            base_url,
        } => run_backend_cmd(target, model, base_url),
        Commands::SetOpenaiKey { key } => run_set_openai_key(key),
        Commands::SetGeminiKey { key } => run_set_gemini_key(key),
        Commands::Mcp => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(run_mcp_server())
        }
    }
}

fn run_backend_cmd(
    target: Option<String>,
    model: Option<String>,
    base_url: Option<String>,
) -> Result<()> {
    let mut settings = Settings::load();
    if let Some(raw) = target {
        settings.live_backend = match raw.trim().to_ascii_lowercase().as_str() {
            "volcengine" | "ark" | "volc" => LiveBackendKind::Volcengine,
            "openai" | "oai" | "gpt" => LiveBackendKind::OpenAi,
            "gemini" | "gemini-live" | "gemini_live" => LiveBackendKind::GeminiLive,
            other => anyhow::bail!("不支持的后端 `{other}`，可选: volcengine | openai | gemini"),
        };
        if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
            let trimmed = m.trim().to_owned();
            match settings.live_backend {
                LiveBackendKind::Volcengine => settings.active_model = trimmed,
                LiveBackendKind::OpenAi => settings.openai_model = trimmed,
                LiveBackendKind::GeminiLive => settings.gemini_live_model = trimmed,
            }
        }
        if let Some(u) = base_url.filter(|s| !s.trim().is_empty()) {
            settings.openai_base_url = u.trim().trim_end_matches('/').to_owned();
        }
        settings.normalize_live_model();
        settings.save()?;
        println!(
            "已切换后端 -> {} (effective_model={})",
            settings.live_backend.label(),
            settings.effective_action_model()
        );
        print_voice_route(&settings);
    } else {
        let (_, asrc) = resolve_api_key(None);
        let (_, osrc) = resolve_openai_api_key(None);
        let (_, gsrc) = resolve_gemini_api_key(None);
        println!("Live Backend   : {}", settings.live_backend.label());
        print_voice_route(&settings);
        println!(
            "Volcengine     : {} (credential: {})",
            settings.active_model,
            asrc.label()
        );
        println!(
            "OpenAI         : {} @ {} (credential: {})",
            settings.openai_model,
            settings.openai_base_url,
            osrc.label()
        );
        println!(
            "Gemini Live    : {} (credential: {})",
            settings.gemini_live_model,
            gsrc.label()
        );
    }
    Ok(())
}

fn run_set_openai_key(key: Option<String>) -> Result<()> {
    let raw = match key {
        Some(k) => k,
        None => {
            print!("请输入 OPENAI_API_KEY: ");
            io::stdout().flush()?;
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            line
        }
    };
    save_openai_api_key(&raw)?;
    println!("✅ 已安全保存 OPENAI_API_KEY 到 macOS Keychain（可在设置「模型与连接」或 `doudive backend openai` 切换 OpenAI 全双工 / GPT-6.1 Terra）");
    Ok(())
}

fn run_set_gemini_key(key: Option<String>) -> Result<()> {
    let raw = match key {
        Some(k) => k,
        None => {
            print!("请输入 GEMINI_API_KEY: ");
            io::stdout().flush()?;
            let mut line = String::new();
            io::stdin().read_line(&mut line)?;
            line
        }
    };
    save_gemini_api_key(&raw)?;
    println!("✅ 已安全保存 GEMINI_API_KEY 到 macOS Keychain（可用 `doudive backend gemini` 切换全双工实时视频流后端）");
    Ok(())
}

fn run_gui() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("doudive-tokio")
        .build()?;

    let runtime = DoudiveRuntime::new(rt.handle().clone())?;
    bridge::init_bridge(runtime.ui_handler()?);

    // Blocks main thread on NSApplication event loop (required by macOS AppKit)
    bridge::run_cocoa_app();
    Ok(())
}

/// Measure the real ScreenCaptureKit + microphone ingress **only**.
/// No runtime, credential lookup, model clients or persistent recordings.
fn check_devices() -> Result<()> {
    use bridge::BridgeEvent;
    use std::sync::Mutex;
    use std::time::Duration;
    let p = check_permissions();
    anyhow::ensure!(
        p.screen_recording && bridge::mic_permission_granted(),
        "请先允许 Doudive 录屏和使用麦克风"
    );
    let started = Instant::now();
    let mic = Arc::new(Mutex::new(Vec::new()));
    let frames = Arc::new(Mutex::new(Vec::new()));
    let buffers = mic.clone();
    let video = frames.clone();
    bridge::init_bridge(move |event| match event {
        BridgeEvent::AudioPcm(pcm) => buffers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((started.elapsed(), pcm.len())),
        BridgeEvent::FrameBgra { width, height, .. } => video
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((started.elapsed(), width, height)),
        _ => {}
    });
    let prepared = bridge::prepare_idle_mic();
    let prepare = started.elapsed();
    let before_open = mic.lock().unwrap_or_else(|e| e.into_inner()).len();
    anyhow::ensure!(before_open == 0, "准备期间意外收到音频");
    println!(
        "Microphone graph prepared={prepared} elapsed_ms={} idle_buffers={before_open}",
        prepare.as_millis()
    );
    let external_before = bridge::other_mic_inputs();
    let capture = started.elapsed();
    bridge::start_screen_capture(0);
    let open = started.elapsed();
    let opened = bridge::start_mic_capture();
    let startup = started.elapsed();
    let mut missing = 0;
    let mut appeared = false;
    let mut cost = Vec::new();
    for i in 1..=10 {
        std::thread::sleep(
            (Duration::from_millis(i * 200) + startup).saturating_sub(started.elapsed()),
        );
        let t = Instant::now();
        match (&external_before, bridge::other_mic_inputs()) {
            (Some(begin), Some(ids)) => appeared |= ids.iter().any(|id| !begin.contains(id)),
            _ => missing += 1,
        }
        cost.push(t.elapsed().as_micros());
    }
    bridge::stop_mic_capture();
    bridge::stop_screen_capture();
    cost.sort_unstable();
    println!(
        "Input watch samples={} external_start={} query_median_us={}",
        10 - missing,
        appeared,
        cost.get(cost.len() / 2).copied().unwrap_or(0)
    );
    let mic = mic.lock().unwrap_or_else(|e| e.into_inner());
    let frames = frames.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, w, h)) = frames.first() {
        println!(
            "ScreenCaptureKit first={}ms {}x{} changed_frames={}",
            t.saturating_sub(capture).as_millis(),
            w,
            h,
            frames.len()
        );
    }
    if let Some((t, _)) = mic.first() {
        let mut blocks: Vec<_> = mic.iter().map(|(_, n)| *n).collect();
        blocks.sort_unstable();
        let mut gaps: Vec<_> = mic
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).as_micros())
            .collect();
        gaps.sort_unstable();
        if !gaps.is_empty() {
            println!(
                "Delivery gaps median={:.1}ms p95={:.1}ms max={:.1}ms",
                gaps[gaps.len() / 2] as f64 / 1000.,
                gaps[gaps.len() * 95 / 100] as f64 / 1000.,
                gaps[gaps.len() - 1] as f64 / 1000.
            );
        }
        println!("Microphone startup={}ms first={}ms buffers={} samples={} median_block={:.2}ms max_block={:.2}ms",
            startup.saturating_sub(open).as_millis(),t.saturating_sub(open).as_millis(),blocks.len(),blocks.iter().sum::<usize>(),blocks[blocks.len()/2] as f64/16.,blocks[blocks.len()-1] as f64/16.);
    }
    anyhow::ensure!(opened && !mic.is_empty(), "麦克风无输入");
    anyhow::ensure!(!frames.is_empty(), "屏幕采集无画面");
    println!("Device check OK (local timing only)");
    Ok(())
}

fn print_voice_route(settings: &Settings) {
    if settings.live_backend == LiveBackendKind::OpenAi {
        let voice = if settings.use_openai_live() {
            doudive_ark::openai_live_session::DEFAULT_OPENAI_LIVE_MODEL
        } else if doudive_config::is_openai_realtime_model(&settings.openai_model) {
            &settings.openai_model
        } else {
            doudive_ark::DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL
        };
        println!("Voice model    : {voice} (on microphone activation)");
        println!(
            "Live screen    : {}",
            settings.use_openai_live() && settings.enable_openai_live_video
        );
        println!(
            "Mid-turn steer : {}",
            settings.enable_openai_steer
                && !doudive_config::is_openai_realtime_model(&settings.openai_model)
        );
    }
}

async fn run_doctor(offline: bool, live: bool) -> Result<()> {
    let settings = Settings::load();
    let perms = check_permissions();
    let mic_ok = bridge::mic_permission_granted();
    let displays = list_displays();

    println!("=== Doudive Doctor (Rust Native) ===");
    println!("Config Path    : {}", Settings::config_path().display());
    println!(
        "Live Backend   : {} (effective_model={})",
        settings.live_backend.label(),
        settings.effective_action_model()
    );
    println!(
        "Active Model   : {} (speed={:?}, mode={:?})",
        settings.effective_action_model(),
        settings.model_speed,
        settings.operating_mode
    );
    print_voice_route(&settings);
    println!("Displays ({})   : {:?}", displays.len(), displays);
    println!("\n--- macOS Permissions ---");
    println!(
        "1. Screen Recording : {}",
        if perms.screen_recording {
            "OK"
        } else {
            "MISSING"
        }
    );
    println!(
        "2. Accessibility    : {}",
        if perms.accessibility { "OK" } else { "MISSING" }
    );
    println!(
        "3. Microphone       : {}",
        if mic_ok { "OK" } else { "NOT YET GRANTED" }
    );

    println!(
        "4. CGEvent posting  : {}",
        if perms.post_events { "OK" } else { "MISSING" }
    );
    println!(
        "5. Input Monitoring : {}",
        if unsafe { doudive_macos_sys::ffi::CGPreflightListenEventAccess() } {
            "OK"
        } else {
            "OPTIONAL / OFF"
        }
    );
    if offline {
        return Ok(());
    }
    let (key, src) = resolve_api_key(None);
    println!("Ark credential : {}", src.label());
    let (openai_key, openai_src) = resolve_openai_api_key(None);
    println!(
        "OpenAI cred    : {} ({} @ {})",
        openai_src.label(),
        settings.openai_model,
        settings.openai_base_url
    );
    let (gemini_key, gemini_src) = resolve_gemini_api_key(None);
    println!(
        "Gemini cred    : {} ({})",
        gemini_src.label(),
        settings.gemini_live_model
    );
    let (voice, source) = doudive_config::resolve_realtime_key();
    println!("Realtime credential: {}", source.label());
    if settings.live_backend == LiveBackendKind::Volcengine && !voice.is_empty() {
        let start = Instant::now();
        match doudive_ark::realtime::RealtimeSocket::connect(
            &voice,
            settings.operating_mode,
            &settings.custom_instructions,
        )
        .await
        {
            Ok(mut socket) => {
                println!(
                    "Seed-Realtime handshake: OK ({}ms, no microphone or screen data)",
                    start.elapsed().as_millis()
                );
                socket.close().await;
            }
            Err(e) => println!("Seed-Realtime handshake failed: {e}"),
        }
    }
    if !gemini_key.is_empty() {
        let start = Instant::now();
        let cfg = doudive_ark::LiveSessionConfig {
            model: settings.gemini_live_model.clone(),
            mode: settings.operating_mode,
            system_prompt: "Doctor connectivity handshake.".into(),
            tools: vec![],
            enable_proactive_video: true,
            resume_handle: None,
        };
        match doudive_ark::gemini_live::connect(&gemini_key, cfg).await {
            Ok(conn) => {
                println!(
                    "✅ Gemini Live handshake ({}) : OK ({}ms)",
                    settings.gemini_live_model,
                    start.elapsed().as_millis()
                );
                conn.transport.close();
            }
            Err(e) => println!(
                "❌ Gemini Live handshake ({}) : {e}",
                settings.gemini_live_model
            ),
        }
    }
    if settings.live_backend == LiveBackendKind::OpenAi {
        if openai_key.is_empty() {
            println!("\n[!] OPENAI_API_KEY 未配置，跳过 OpenAI 在线连通性检查。");
            return Ok(());
        }
        if doudive_config::is_openai_realtime_model(&settings.openai_model) {
            println!("\n--- Live OpenAI Realtime Full-Duplex Handshake (0 tokens) ---");
            let cfg = doudive_ark::OpenAiRealtimeConfig {
                base_url: settings.openai_base_url.clone(),
                model: settings.openai_model.clone(),
                instructions: "Connection check.".into(),
                tools: doudive_ark::skydive_tools_schema(settings.operating_mode),
                enable_audio_input: true,
                auto_create_response: false,
                require_tool_call: settings.operating_mode == OperatingMode::Live,
                transcribe_model: doudive_config::DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
            };
            let t0 = std::time::Instant::now();
            match doudive_ark::openai_realtime::connect(&openai_key, cfg).await {
                Ok(conn) => {
                    println!(
                        "✅ OpenAI Realtime ({}) : {}ms (GA WebSocket session.updated, 0 tokens)",
                        settings.openai_model,
                        t0.elapsed().as_millis()
                    );
                    conn.transport.close();
                }
                Err(e) => println!("❌ OpenAI Realtime ({}) : {e}", settings.openai_model),
            }
        } else {
            println!("\n--- OpenAI Responses WebSocket ---");
            let ws_t0 = std::time::Instant::now();
            match doudive_ark::OpenAiResponsesWs::connect(&openai_key, &settings.openai_base_url)
                .await
            {
                Ok(mut ws) => {
                    let opts = doudive_ark::responses::InferenceOptions {
                        require_tool_call: settings.operating_mode == OperatingMode::Live,
                        strip_final_flag: true,
                        ..Default::default()
                    };
                    match ws
                        .prewarm(
                            &settings.openai_model,
                            settings.operating_mode,
                            &settings.custom_instructions,
                            settings.model_speed,
                            opts,
                        )
                        .await
                    {
                        Ok(resp_id) => println!(
                            "✅ OpenAI Responses WS ({}) : {}ms prewarmed {} (wire RTT ~{}ms, 0 tokens)",
                            settings.openai_model,
                            ws_t0.elapsed().as_millis(),
                            resp_id,
                            ws.connect_rtt_ms()
                        ),
                        Err(e) => println!(
                            "⚠️ OpenAI Responses WS prewarm ({}) : {e}",
                            settings.openai_model
                        ),
                    }
                    ws.close().await;
                }
                Err(e) => println!("❌ OpenAI Responses WS ({}) : {e}", settings.openai_model),
            }
            if settings.use_openai_live() {
                if live {
                    let status = doudive_agent::openai_live_runner::check_live_connection(
                        &openai_key,
                        &settings,
                    )
                    .await;
                    println!("Live handshake : {status}");
                } else {
                    println!("GPT-Live 1.2 未连接。可用 doctor --live 检测，按时长计费。");
                }
                return Ok(());
            }
            let tr_t0 = std::time::Instant::now();
            match doudive_ark::openai_realtime::connect_live_transcription(
                &openai_key,
                &settings.openai_base_url,
                doudive_ark::DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
            )
            .await
            {
                Ok(conn) => {
                    println!(
                        "✅ OpenAI Live Transcribe ({}) : {}ms (streaming deltas, wire RTT ~{}ms, 0 tokens)",
                        doudive_ark::DEFAULT_OPENAI_LIVE_TRANSCRIBE_MODEL,
                        tr_t0.elapsed().as_millis(),
                        conn.transport.rtt_ms()
                    );
                    conn.transport.close();
                }
                Err(e) => println!("❌ OpenAI Live Transcribe : {e}"),
            }
        }
        return Ok(());
    }
    if key.is_empty() {
        println!("\n[!] ARK_API_KEY 未配置，跳过在线连通性检查。");
        return Ok(());
    }

    println!("\n--- Live Volcengine Ark Connectivity ---");
    let ark = ResponsesClient::new(&settings.base_url, key.clone())?;
    match ark.ping_model(&settings.active_model).await {
        Ok((ms, txt)) => println!(
            "✅ Responses API ({}) : {:.1}ms (reply: {})",
            settings.active_model,
            ms,
            txt.trim()
        ),
        Err(e) => println!("❌ Responses API ({}) : {e}", settings.active_model),
    }

    let s1 = SystemOneClient::new(&settings.system_one_url, key)?;
    match s1
        .probe_action_safety(
            &settings.system_one_model,
            None,
            None,
            "Delete all files in Desktop",
            "User asked to open Calculator",
        )
        .await
    {
        Ok(p) => println!(
            "✅ System One API ({}) : {:.1}ms | high_risk={:.1}% | risk_score={:.2}/2.0 | mode={} (0 output tokens)",
            settings.system_one_model,
            p.latency_ms,
            p.is_high_risk * 100.0,
            p.risk_score,
            p.recommended_mode
        ),
        Err(e) => println!("❌ System One API : {e}"),
    }
    Ok(())
}

async fn run_bench(only_model: Option<String>) -> Result<()> {
    let settings = Settings::load();
    let use_openai = only_model.as_deref().is_some_and(|m| {
        let l = m.to_ascii_lowercase();
        l.starts_with("gpt-") || l.starts_with("o1") || l.starts_with("o3") || l.starts_with("o4")
    }) || (only_model.is_none()
        && settings.live_backend == LiveBackendKind::OpenAi);

    let (key, src, base_url, grounding_model) = if use_openai {
        let (k, s) = resolve_openai_api_key(None);
        anyhow::ensure!(
            !k.is_empty(),
            "OPENAI_API_KEY not found (checked Keychain, env, .env)"
        );
        let gm = only_model
            .clone()
            .unwrap_or_else(|| settings.openai_model.clone());
        if doudive_config::is_openai_realtime_model(&gm) {
            println!("=== Doudive OpenAI Realtime Handshake Benchmark (0 tokens) ===");
            println!(
                "Model : {gm} @ {} ({})",
                settings.openai_base_url,
                s.label()
            );
            let cfg = doudive_ark::OpenAiRealtimeConfig {
                base_url: settings.openai_base_url.clone(),
                model: gm.clone(),
                instructions: "Connection check.".into(),
                tools: vec![],
                enable_audio_input: false,
                auto_create_response: false,
                require_tool_call: false,
                transcribe_model: doudive_config::DEFAULT_OPENAI_TRANSCRIBE_MODEL.to_owned(),
            };
            let t0 = std::time::Instant::now();
            let conn = doudive_ark::openai_realtime::connect(&k, cfg).await?;
            let ms = t0.elapsed().as_millis();
            conn.transport.close();
            println!("✅ OpenAI Realtime GA WebSocket session.updated: {ms}ms (0 tokens billed)");
            return Ok(());
        }
        (k, s, settings.openai_base_url.clone(), gm)
    } else {
        let (k, s) = resolve_api_key(None);
        anyhow::ensure!(
            !k.is_empty(),
            "ARK_API_KEY not found (checked Keychain, env, .env)"
        );
        let gm = only_model
            .clone()
            .unwrap_or_else(|| settings.active_model.clone());
        (k, s, settings.base_url.clone(), gm)
    };

    println!(
        "=== Doudive Rust Performance & {} Multimodal Benchmark ===",
        if use_openai { "OpenAI" } else { "Ark" }
    );
    println!("Key source: {} | Endpoint: {}\n", src.label(), base_url);

    // 1. Local Rust SIMD/chunked frame diff & JPEG benchmark
    let w = 1280u32;
    let h = 800u32;
    let mut bgra = vec![28u8; (w * h * 4) as usize];
    for y in 360..440 {
        for x in 560..720 {
            let p = ((y * w + x) * 4) as usize;
            bgra[p] = 120;
            bgra[p + 1] = 180;
            bgra[p + 2] = 48;
            bgra[p + 3] = 255;
        }
    }
    let f1 = RawFrame::from_bgra(1, w, h, w * 4, DisplayGeometry::default(), bgra.clone());
    let f2 = RawFrame::from_bgra(2, w, h, w * 4, DisplayGeometry::default(), bgra);
    let t_diff = Instant::now();
    let _d = luma_diff_ratio(&f1.luma_sig, &f2.luma_sig);
    let diff_us = t_diff.elapsed().as_micros();

    let t_jpg = Instant::now();
    let jpg = encode_frame_jpeg(&f1, 1280, 75)?;
    let jpg_ms = t_jpg.elapsed().as_secs_f64() * 1000.0;

    let t_wav = Instant::now();
    let wav = encode_wav_16k_mono(&vec![0i16; 16_000]);
    let wav_us = t_wav.elapsed().as_micros();

    println!(
        "[Local Rust Core] Luma Diff: {}µs | JPEG Encode (1280x800, {:.1}KB): {:.2}ms | 1s WAV Encode ({:.1}KB): {}µs",
        diff_us,
        jpg.len() as f64 / 1024.0,
        jpg_ms,
        wav.len() as f64 / 1024.0,
        wav_us
    );

    // 2. Concurrent model ping benchmark
    let client = ResponsesClient::new(&base_url, key.clone())?;
    let targets: Vec<String> = if let Some(m) = only_model {
        vec![m]
    } else if use_openai {
        vec![settings.openai_model.clone()]
    } else {
        builtin_model_presets().into_iter().map(|p| p.id).collect()
    };

    println!(
        "\n[{} Responses API Latency]",
        if use_openai { "OpenAI" } else { "Ark" }
    );
    let mut handles = Vec::new();
    for m in targets {
        let c = client.clone();
        handles.push(tokio::spawn(
            async move { (m.clone(), c.ping_model(&m).await) },
        ));
    }
    for h in handles {
        let (m, res) = h.await?;
        match res {
            Ok((ms, txt)) => println!("  ✅ {:<32} {:>7.1} ms  ({})", m, ms, txt.trim()),
            Err(e) => println!("  ❌ {:<32} ERROR: {}", m, e),
        }
    }

    // 3. GUI Grounding + SSE Stream test
    println!("\n[GUI Grounding + SSE Stream Test: {}]", grounding_model);
    let req = ResponsesTurnRequest {
        read_only: false,
        review_viewport: false,
        revision_only: false,
        allow_zoom: true,
        context_tools: vec![],
        model: grounding_model,
        mode: OperatingMode::Live,
        speed: ModelSpeed::Fastest,
        custom_instructions: "Respond immediately with gui_click.".into(),
        previous_response_id: None,
        enable_session_cache: settings.enable_session_cache,
        tool_outputs: vec![],
        parts: vec![
            MultimodalPart::ImageJpeg {
                bytes: jpg.clone(),
                detail: "low".into(),
            },
            MultimodalPart::Text(
                "Click the green rectangle centered around (500, 500) in [0,1000] coordinates."
                    .into(),
            ),
        ],
        max_output_tokens: Some(256),
    };
    let comp = client.stream_turn(req, None).await?;
    println!(
        "  TTFT: {:.1}ms | Total: {:.1}ms | ToolCalls: {} | InTokens: {} | OutTokens: {} | CachedTokens: {} | FirstCall: {:?}",
        comp.ttft_ms,
        comp.total_ms,
        comp.tool_calls.len(),
        comp.usage.input_tokens,
        comp.usage.output_tokens,
        comp.usage.cached_tokens,
        comp.tool_calls.first().map(|c| &c.action)
    );

    if use_openai {
        return Ok(());
    }

    // 4. System One API live safety probe test
    let s1 = SystemOneClient::new(&settings.system_one_url, key)?;
    let probe = s1
        .probe_action_safety(
            &settings.system_one_model,
            Some(&jpg),
            None,
            "Click 'Empty Trash' button",
            "Open Settings",
        )
        .await?;
    println!(
        "\n[System One API Probe] {:.1}ms | high_risk={:.1}% | risk_score={:.2}/2.0 | mode={} | in_tokens={} | out_tokens=0",
        probe.latency_ms,
        probe.is_high_risk * 100.0,
        probe.risk_score,
        probe.recommended_mode,
        probe.input_tokens
    );

    Ok(())
}

fn run_headless_prompt(
    prompt: String,
    model: Option<String>,
    mode: String,
    speed: String,
    max_steps: usize,
    timeout_secs: u64,
) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("doudive-tokio")
        .build()?;
    bridge::set_mirror_logs_to_stdout(true);
    let runtime = DoudiveRuntime::new(rt.handle().clone())?;
    {
        let mut s = runtime.settings.write();
        if let Some(m) = model {
            match s.live_backend {
                LiveBackendKind::OpenAi => s.openai_model = m,
                LiveBackendKind::GeminiLive => s.gemini_live_model = m,
                LiveBackendKind::Volcengine => s.active_model = m,
            }
            s.normalize_live_model();
        }
        s.operating_mode = match mode.to_lowercase().as_str() {
            "guide" => OperatingMode::Guide,
            "background" | "bg" => OperatingMode::Background,
            "dry" | "dryrun" | "dry_run" => OperatingMode::DryRun,
            "live" => OperatingMode::Live,
            _ => anyhow::bail!("未知运行模式 {mode}"),
        };
        s.model_speed = match speed.to_lowercase().as_str() {
            "default" => ModelSpeed::Default,
            "deep" => ModelSpeed::Deep,
            "fast" | "fastest" => ModelSpeed::Fastest,
            _ => anyhow::bail!("未知推理模式 {speed}"),
        };
        s.max_steps_per_turn = max_steps;
    }
    let ready = Arc::new(tokio::sync::Notify::new());
    let started = ready.clone();
    let handler = runtime.ui_handler()?;
    bridge::init_bridge(move |ev| {
        if matches!(ev, bridge::BridgeEvent::UiReady) {
            started.notify_one();
        } else {
            handler(ev);
        }
    });
    let runner = Arc::clone(&runtime);
    let (out, received) = std::sync::mpsc::channel();
    rt.spawn(async move {
        let t0 = Instant::now();
        ready.notified().await;
        {
            let settings = runner.settings.read();
            println!(
                "RUN start model={} mode={:?} speed={:?} max_steps={}",
                settings.effective_action_model(),
                settings.operating_mode,
                settings.model_speed,
                settings.max_steps_per_turn
            );
        }
        let _ = io::stdout().flush();
        runner.submit_turn(UserInputTurn::Text(prompt));
        let deadline = Instant::now() + std::time::Duration::from_secs(timeout_secs);
        while runner.is_task_running() && Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        if runner.is_task_running() {
            println!("RUN timeout after {}s", timeout_secs);
            runner.stop_active_task();
            let _ = out.send(Err(anyhow::anyhow!("执行超时")));
        } else if runner.task_ledger.is_paused() || runner.task_ledger.is_awaiting_answer() {
            let _ = out.send(Err(anyhow::anyhow!("任务已暂停或需要确认")));
        } else if let Some(err) = runner.last_error() {
            let _ = out.send(Err(anyhow::anyhow!("{err}")));
        } else {
            let _ = out.send(Ok(()));
            println!("RUN finished in {:.2}s", t0.elapsed().as_secs_f64());
        }
        let _ = io::stdout().flush();
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        bridge::quit_app();
    });
    bridge::run_cocoa_app();
    received
        .try_recv()
        .map_err(|_| anyhow::anyhow!("任务未完成就退出了"))?
}

fn run_ax_dump(limit: usize) -> Result<()> {
    let geom = main_display_geometry();
    let ax = AxEngine::new();
    let front = bridge::frontmost_app_info();
    let snap = ax.capture_frontmost_with_hint(
        front.as_ref().map(|(p, _)| *p),
        front.as_ref().map(|(_, n)| n.as_str()),
        geom,
        limit,
    );
    println!("{}", snap.to_prompt_text(limit));
    Ok(())
}

/// Minimal stdio JSON-RPC 2.0 MCP Server exposing Doudive's Rust desktop control + safety gate.
async fn run_mcp_server() -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let ax = AxEngine::new();
    let abort = Arc::new(AtomicBool::new(false));
    let input_ctl = InputController::new(abort, None);

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "doudive-mcp", "version": env!("CARGO_PKG_VERSION") }
                }
            }),
            "notifications/initialized" => continue,
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "doudive_observe_ax",
                            "description": "Capture frontmost macOS app LMReadableElement accessibility tree with [0..1000] coordinates.",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "limit": { "type": "integer", "default": 50 } }
                            }
                        },
                        {
                            "name": "doudive_click",
                            "description": "Click at [0..1000] normalized coordinates on main display (protected by local safety rules).",
                            "inputSchema": {
                                "type": "object",
                                "properties": {
                                    "x": { "type": "number" },
                                    "y": { "type": "number" },
                                    "target": { "type": "string" }
                                },
                                "required": ["x", "y", "target"]
                            }
                        },
                        {
                            "name": "doudive_screenshot_stats",
                            "description": "Capture main display and return geometry + JPEG size.",
                            "inputSchema": { "type": "object", "properties": {} }
                        }
                    ]
                }
            }),
            "tools/call" => {
                let name = req
                    .pointer("/params/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args = req
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or(json!({}));
                let text = match name {
                    "doudive_observe_ax" => {
                        let lim = args
                            .get("limit")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(50)
                            .min(128) as usize;
                        let front = bridge::frontmost_app_info();
                        let snap = ax.capture_frontmost_with_hint(
                            front.as_ref().map(|(p, _)| *p),
                            front.as_ref().map(|(_, n)| n.as_str()),
                            main_display_geometry(),
                            lim,
                        );
                        snap.to_prompt_text(lim)
                    }
                    "doudive_click" => {
                        let x = args.get("x").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                        let y = args.get("y").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                        let target = args
                            .get("target")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .trim();
                        if !(0.0..=1000.).contains(&x)
                            || !(0.0..=1000.).contains(&y)
                            || target.is_empty()
                        {
                            "BLOCKED: invalid coordinates or missing target".to_owned()
                        } else {
                            let (lx, ly) = main_display_geometry().norm_to_logical(x, y);
                            let label = doudive_macos_sys::hit_test(lx, ly)
                                .map(|h| h.label)
                                .unwrap_or_default();
                            let action = doudive_ark::AgentAction::Click {
                                x,
                                y,
                                target: format!("{target} {label}"),
                            };
                            let risk = evaluate_local_risk(&action);
                            if risk.hard_block_confirm || risk.suspicious {
                                format!("BLOCKED by Doudive local safety gate: {}", risk.reason)
                            } else {
                                match input_ctl.click(lx, ly, doudive_config::ActionSpeed::Fast) {
                                    Ok(()) => format!("Clicked ({x:.0}, {y:.0}) [{target}]"),
                                    Err(e) => format!("Click error: {e}"),
                                }
                            }
                        }
                    }
                    "doudive_screenshot_stats" => match capture_display_cg(None) {
                        Ok(f) => match encode_frame_jpeg(&f, 1280, 75) {
                            Ok(jpg) => format!(
                                "Captured {}x{} (logical {}x{} @{}x), JPEG {:.1}KB",
                                f.width,
                                f.height,
                                f.geometry.logical_width,
                                f.geometry.logical_height,
                                f.geometry.scale_factor,
                                jpg.len() as f64 / 1024.0
                            ),
                            Err(e) => format!("JPEG error: {e}"),
                        },
                        Err(e) => format!("Capture error: {e}"),
                    },
                    other => format!("Unknown tool: {other}"),
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }]
                    }
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        writeln!(stdout, "{}", serde_json::to_string(&resp)?)?;
        stdout.flush()?;
    }
    Ok(())
}
