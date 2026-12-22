//! Backend-agnostic full-duplex streaming desktop session abstraction.
//!
//! Decouples the desktop agent loop from any single cloud protocol so Doudive can drive
//! native bidirectional video + audio + non-blocking tool sessions (such as Gemini 4 Live
//! over WebSockets) alongside the Volcengine Ark reactive stream engine.

use crate::types::AgentAction;
use anyhow::Result;
use doudive_config::OperatingMode;
use serde_json::Value;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::sync::{mpsc, Notify};

/// Configuration for opening a full-duplex live streaming session.
#[derive(Debug, Clone)]
pub struct LiveSessionConfig {
    pub model: String,
    pub mode: OperatingMode,
    pub system_prompt: String,
    pub tools: Vec<Value>,
    pub enable_proactive_video: bool,
    pub resume_handle: Option<String>,
}

/// A parsed tool invocation streamed from a live full-duplex model.
#[derive(Debug, Clone)]
pub struct LiveToolCall {
    pub id: String,
    pub name: String,
    pub arguments_raw: String,
    pub action: AgentAction,
}

/// Scheduling hint for non-blocking tool responses in a live session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolScheduling {
    /// Fold the tool output silently into the live context without interrupting speech/flow.
    #[default]
    Silent,
    /// Respond once the current output finishes.
    WhenIdle,
    /// Immediately steer / interrupt the model with this tool result.
    Interrupt,
}

impl ToolScheduling {
    pub fn as_gemini_str(self) -> &'static str {
        match self {
            Self::Silent => "SILENT",
            Self::WhenIdle => "WHEN_IDLE",
            Self::Interrupt => "INTERRUPT",
        }
    }
}

/// Result returned to the live model after executing a desktop action.
#[derive(Debug, Clone)]
pub struct LiveToolResponse {
    pub id: String,
    pub name: String,
    pub output: String,
    pub scheduling: ToolScheduling,
}

/// Events streamed asynchronously from any live full-duplex backend.
#[derive(Debug, Clone)]
pub enum LiveEvent {
    SetupComplete,
    InputTranscript { text: String, is_final: bool },
    OutputTranscript { text: String, is_final: bool },
    TextDelta(String),
    ToolCalls(Vec<LiveToolCall>),
    ToolCallCancelled(Vec<String>),
    TurnComplete { interrupted: bool, idle: bool },
    SessionResumption(String),
    GoAway { time_left: Option<String> },
    Closed(String),
}

/// Outbound ordered control / audio commands (kept decoupled from drop-stale video frames).
#[derive(Debug)]
pub(crate) enum OutboundCommand {
    AudioPcm(Vec<u8>),
    AudioStreamEnd,
    Text(String),
    ToolResponses(Vec<LiveToolResponse>),
    Close,
}

/// Latest-only, drop-stale video frame slot so desktop video never blocks audio or tool results.
#[derive(Default)]
pub(crate) struct LatestVideoSlot {
    pending: Mutex<Option<Arc<Vec<u8>>>>,
    notify: Notify,
    closed: AtomicBool,
}

impl LatestVideoSlot {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn push(&self, jpeg: Arc<Vec<u8>>) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            anyhow::bail!("live video channel closed");
        }
        let mut slot = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(jpeg);
        drop(slot);
        self.notify.notify_one();
        Ok(())
    }

    pub(crate) async fn next(&self) -> Option<Arc<Vec<u8>>> {
        loop {
            let wake = self.notify.notified();
            {
                let mut slot = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(frame) = slot.take() {
                    return Some(frame);
                }
            }
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            wake.await;
        }
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut slot) = self.pending.lock() {
            slot.take();
        }
        self.notify.notify_waiters();
    }
}

/// Cloneable full-duplex handle for pushing video frames, PCM audio, text, and tool results.
#[derive(Clone)]
pub struct LiveTransport {
    cmd_tx: mpsc::UnboundedSender<OutboundCommand>,
    video: Arc<LatestVideoSlot>,
}

impl LiveTransport {
    pub(crate) fn new(
        cmd_tx: mpsc::UnboundedSender<OutboundCommand>,
        video: Arc<LatestVideoSlot>,
    ) -> Self {
        Self { cmd_tx, video }
    }

    /// Enqueues the latest desktop JPEG frame, replacing any unsent older frame immediately.
    pub fn send_video_frame(&self, jpeg: Arc<Vec<u8>>) -> Result<()> {
        self.video.push(jpeg)
    }

    /// Streams raw 16 kHz mono 16-bit LE PCM audio.
    pub fn send_audio_pcm(&self, pcm16_16k: Vec<u8>) -> Result<()> {
        self.cmd_tx
            .send(OutboundCommand::AudioPcm(pcm16_16k))
            .map_err(|_| anyhow::anyhow!("live session command channel closed"))
    }

    /// Signals end of an active microphone utterance.
    pub fn send_audio_stream_end(&self) -> Result<()> {
        self.cmd_tx
            .send(OutboundCommand::AudioStreamEnd)
            .map_err(|_| anyhow::anyhow!("live session command channel closed"))
    }

    /// Sends a real-time text goal or mid-action steering instruction.
    pub fn send_text(&self, text: impl Into<String>) -> Result<()> {
        self.cmd_tx
            .send(OutboundCommand::Text(text.into()))
            .map_err(|_| anyhow::anyhow!("live session command channel closed"))
    }

    /// Returns desktop tool execution outcomes back to the live session.
    pub fn send_tool_responses(&self, responses: Vec<LiveToolResponse>) -> Result<()> {
        if responses.is_empty() {
            return Ok(());
        }
        self.cmd_tx
            .send(OutboundCommand::ToolResponses(responses))
            .map_err(|_| anyhow::anyhow!("live session command channel closed"))
    }

    /// Cleanly terminates the upstream live connection.
    pub fn close(&self) {
        self.video.close();
        let _ = self.cmd_tx.send(OutboundCommand::Close);
    }
}

/// Active bidirectional live session returning both the outbound transport and inbound event stream.
pub struct LiveConnection {
    pub transport: LiveTransport,
    pub events: mpsc::UnboundedReceiver<LiveEvent>,
}

impl Drop for LiveConnection {
    fn drop(&mut self) {
        self.transport.close();
    }
}
