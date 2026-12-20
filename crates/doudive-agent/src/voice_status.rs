//! A read-only view of one opt-in diagnostic session. The live reporter
//! and the offline reader see the same numeric events. No textual payload,
//! inference about what the user said, or access to the executor.
use serde_json::Value;

#[derive(Default)]
pub struct Status {
    samples: u64,
    sound: bool,
    sent: bool,
    starts: u32,
    ends: u32,
    finals: u32,
    parallel: u32,
    failed: u32,
    superseded: u32,
    late: u32,
    voice: u32,
    typed: u32,
    controls: u32,
    wake: bool,
    held: bool,
}

impl Status {
    /// Use only direct evidence. An item ID can change across a pause and
    /// a late final may belong to the previous onset. Never attribute a
    /// task to a caption based on their proximity or equate either to success.
    pub fn observe(&mut self, event: &str, fields: &Value) -> Option<String> {
        let n = |key: &str| fields.get(key).and_then(Value::as_u64);
        let yes = |key| n(key) == Some(1);
        match event {
            "begin" => self.wake = yes("wake_word"),
            "input" => {
                self.samples = self.samples.saturating_add(n("samples").unwrap_or(0));
                self.sound |= n("nonzero").is_some_and(|v| v > 0);
            }
            "wire" => self.sent |= n("packets").is_some_and(|v| v > 0),
            "vad_started" => self.starts += 1,
            "vad_ended" => self.ends += 1,
            "missing_asr" => self.late += 1,
            "parallel_final" if n("chars")? > 0 => {
                self.parallel += 1;
                return Some(format!(
                    "第二路收到完整语音 {} 字，收尾后 {} 毫秒返回",
                    n("chars")?,
                    n("elapsed_ms")?
                ));
            }
            "parallel_unavailable" => return Some("第二路识别未完成，继续使用实时音视频".into()),
            "asr_failed" if yes("matched") => {
                self.failed += 1;
                return Some("实时语音服务报告本句转写失败".into());
            }
            "speech_superseded" => {
                self.superseded += 1;
                return Some("上一句尚未执行，开始接收新指令".into());
            }
            "voice_ready" => {
                let stage = if yes("check") {
                    "需要确认"
                } else if yes("quick") {
                    "单步操作"
                } else {
                    "准备规划"
                };
                return Some(format!(
                    "从最后一段人声到{stage}用了 {} 毫秒，共 {} 字",
                    n("quiet_ms")?,
                    n("chars")?
                ));
            }
            "voice_plan_reused" if yes("ok") => {
                return Some(format!(
                    "沿用同一句完整目标的规划，提前 {} 毫秒开始",
                    n("lead_ms")?
                ))
            }
            "voice_not_replaced" => return Some("当前任务仍保留，新指令未替换任务".into()),
            "speech_withdrawn" => return Some("已撤销或忽略本句，未操作".into()),
            "speech_reported" => return Some("识别到转述，未操作".into()),
            "speech_disputed" => return Some("语音结尾有冲突，已阻止操作".into()),
            "parallel_after_cancel" => return Some("实时回复中断，继续核对同一句语音".into()),
            "timeout" => return Some("语音处理超时，检查是否收到最终字幕和工具回复".into()),
            "onset" => {
                let was_held = self.held;
                self.held = yes("held");
                if self.held && !was_held {
                    let prefix = if self.wake { "豆豆，" } else { "" };
                    return Some(format!(
                        "发声时已有暂停任务。说「{prefix}继续」可接回原任务，只有要替换它时才说「{prefix}换个任务，…」"
                    ));
                }
            }
            "asr" if yes("finalized") && n("chars")? > 0 => self.finals += 1,
            "control_input" => {
                let chars = n("chars")?;
                self.controls += 1;
                let when = if yes("held") {
                    "暂停中"
                } else {
                    "执行中"
                };
                return Some(format!("{when}收到 {chars} 字，按已有任务的控制指令核对"));
            }
            "split_result" if n("ok") == Some(0) && n("chars") == Some(0) => {
                return Some("整句核对未通过，未用拆开的片段启动任务".into());
            }
            "speech_prompt" if yes("shown") => {
                return Some("整句需要确认，显示草稿时尚未执行".into());
            }
            "work_begin" => {
                self.held = false;
                match n("voice") {
                    Some(1) => self.voice += 1,
                    Some(0) => self.typed += 1,
                    _ => {}
                }
            }
            "live_during_work" => {
                let audio = n("audio_packets")?;
                let frames = n("video_frames")?;
                self.sent |= audio > 0;
                return Some(format!("执行期间发出 {audio} 个音频包和 {frames} 帧画面"));
            }
            _ => {}
        }
        None
    }

    pub fn summary(&self) -> String {
        let input = match (self.samples, self.sound) {
            (0, _) => "未记录到音频样本",
            (_, false) => "已收到音频，样本全为零",
            _ => "已收到非零音频",
        };
        let wire = if self.sent {
            "已发出实时音频包"
        } else {
            "未记录到实时发包"
        };
        let mut summary = format!(
            "{input} · {wire} · 检测发声 {} 次，收尾 {} 次 · 非空最终字幕 {} 条，未及时收到字幕 {} 次 · 核对插话 {} 次 · 启动语音任务 {} 次，文字任务 {} 次",
            self.starts, self.ends, self.finals, self.late, self.controls, self.voice, self.typed
        );
        if self.parallel + self.failed + self.superseded > 0 {
            summary.push_str(&format!(
                " · 第二路完整识别 {} 段，主路转写失败 {} 次，前句被替换 {} 次",
                self.parallel, self.failed, self.superseded
            ));
        }
        summary
    }
}
