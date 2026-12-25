//! One opt-in diagnostic run. There are two independent data paths. Only a
//! fixed event name and numeric measurements can reach the incremental log.
//! Raw samples, display frames and transcripts never go through that writer.
use super::*;
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::{Cursor, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;

#[path = "voice_movie.rs"]
mod movie;

const LIMIT: Duration = Duration::from_secs(90);
const SAMPLES: usize = 90 * 16_000;
const LOG_LIMIT: usize = 512 * 1024;

// The cast also prevents accidentally passing a caption or an error message.
macro_rules! measure {
    ($probe:expr, $event:literal $(, $field:ident = $value:expr)* $(,)?) => {{
        let probe = &$probe;
        if probe.enabled() {
            probe.event($event, &[$((stringify!($field), ($value) as i64)),*]);
        }
    }}
}
pub(super) use measure;

#[derive(Default, Clone)]
pub(super) struct Probe(Option<Arc<Session>>);

struct Session {
    start: Instant,
    recording: Mutex<Option<Recording>>,
    log: Mutex<Option<Log>>,
    media: bool,
}

struct Log {
    path: PathBuf,
    file: File,
    cursor: usize,
}
impl Log {
    fn create(dir: &Path) -> std::io::Result<Self> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let path = dir.join(format!(
            "Doudive-voice-{stamp}-{}.jsonl",
            std::process::id()
        ));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)?;
        Ok(Self {
            path,
            file,
            cursor: 0,
        })
    }
    fn append(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.file.write_all(&data[self.cursor..])?;
        self.cursor = data.len();
        Ok(())
    }
}

#[derive(Default)]
struct Meter {
    blocks: u32,
    count: u32,
    nonzero: u32,
    clipped: u32,
    bad: u32,
    peak: f32,
    max_rms: f32,
}
pub(super) fn db(x: f32) -> i32 {
    (20. * x.max(0.000001).log10()).round() as i32
}
impl Meter {
    fn add(&mut self, pcm: &[f32]) {
        self.blocks += 1;
        self.count += pcm.len() as u32;
        let mut energy = 0.;
        for &x in pcm {
            if !x.is_finite() {
                self.bad += 1;
                continue;
            }
            self.nonzero += u32::from(x.abs() >= 1. / 32768.);
            self.clipped += u32::from(x.abs() >= 0.999);
            self.peak = self.peak.max(x.abs());
            energy += x * x;
        }
        self.max_rms = self.max_rms.max((energy / pcm.len().max(1) as f32).sqrt());
    }
    fn fields(&self) -> Value {
        json!({"blocks":self.blocks,"samples":self.count,"nonzero":self.nonzero,"clipped":self.clipped,
            "invalid":self.bad,"peak_db":db(self.peak),"max_rms_db":db(self.max_rms)})
    }
}

struct Media {
    input: Vec<i16>,
    realtime: Vec<i16>,
    texts: Vec<u8>,
    screen: movie::Screen,
}

#[derive(Default)]
struct Recording {
    events: Vec<u8>,
    status: crate::voice_status::Status,
    notices: Vec<String>,
    mic: Meter,
    queued: Meter,
    total_mic: u64,
    total_queued: u64,
    first_mic: Option<u64>,
    first_queued: Option<u64>,
    media: Option<Media>,
}

fn line(bytes: &mut Vec<u8>, item: Value) {
    if bytes.len() < LOG_LIMIT {
        // All inputs here are finite integer/string/bool JSON values.
        if serde_json::to_writer(&mut *bytes, &item).is_ok() {
            bytes.push(b'\n');
        }
    }
}
impl Recording {
    fn measure(&mut self, ms: u64, event: &'static str, fields: Value) {
        if let Some(note) = self.status.observe(event, &fields) {
            // The existing meter worker drains these once a second. Never
            // call into AppKit from a speech or task callback under lock.
            if self.notices.len() < 8 {
                self.notices.push(note);
            }
        }
        line(
            &mut self.events,
            json!({"ms":ms,"event":event,"fields":fields}),
        );
    }
    fn tick(&mut self, ms: u64) -> (i32, u32) {
        let mic = std::mem::take(&mut self.mic);
        let queued = std::mem::take(&mut self.queued);
        self.measure(ms, "input", mic.fields());
        self.measure(ms, "queued", queued.fields());
        (db(mic.max_rms), mic.count)
    }
    fn finish(&mut self, ms: u64) {
        self.tick(ms);
        self.measure(
            ms,
            "stop",
            json!({"mic_samples":self.total_mic,"queued_samples":self.total_queued,
            "mic_start_ms":self.first_mic,"queue_start_ms":self.first_queued,
            "screen_frames":self.media.as_ref().map_or(0,|m|m.screen.len())}),
        );
    }
    fn zip(self, duration: u64) -> Result<Vec<u8>> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o600);
        archive.start_file("events.jsonl", options)?;
        archive.write_all(&self.events)?;
        if let Some(media) = self.media {
            for (name, pcm) in [
                ("microphone.wav", media.input),
                ("realtime-queue.wav", media.realtime),
            ] {
                if !pcm.is_empty() {
                    archive.start_file(name, options)?;
                    archive.write_all(&encode_wav_16k_mono(&pcm))?;
                }
            }
            archive.start_file("transcript.jsonl", options)?;
            archive.write_all(&media.texts)?;
            if media.screen.len() > 0 {
                archive.start_file("screen.mov", options)?;
                media.screen.write(&mut archive, duration)?;
            }
        }
        Ok(archive.finish()?.into_inner())
    }
}

impl Probe {
    fn new(media: bool, dir: Option<&Path>) -> Self {
        let rec = Recording {
            media: media.then(|| Media {
                input: Vec::with_capacity(SAMPLES),
                realtime: Vec::with_capacity(SAMPLES),
                texts: Vec::new(),
                screen: movie::Screen::default(),
            }),
            ..Recording::default()
        };
        Self(Some(Arc::new(Session {
            start: Instant::now(),
            media,
            recording: Mutex::new(Some(rec)),
            log: Mutex::new(dir.and_then(|path| Log::create(path).ok())),
        })))
    }
    pub(super) fn enabled(&self) -> bool {
        self.0.is_some()
    }
    fn record(&self, run: impl FnOnce(&mut Recording, u64)) {
        let Some(session) = &self.0 else { return };
        let mut slot = session.recording.lock();
        if let Some(rec) = slot.as_mut() {
            let age = session.start.elapsed();
            if age < LIMIT {
                run(rec, age.as_millis() as u64);
            }
        }
    }
    pub(super) fn event(&self, name: &'static str, fields: &[(&'static str, i64)]) {
        self.record(|rec, ms| {
            let values = fields
                .iter()
                .map(|(k, v)| (k.to_string(), Value::from(*v)))
                .collect();
            rec.measure(ms, name, Value::Object(values));
        });
    }
    // The only route for free-form text. Never called with settings or key fields.
    pub(super) fn text(&self, source: &'static str, text: &str) {
        if self.0.as_ref().is_some_and(|s| s.media) {
            self.record(|rec, ms| {
                if let Some(raw) = &mut rec.media {
                    let text = text.chars().take(4096).collect::<String>();
                    line(
                        &mut raw.texts,
                        json!({"ms":ms, "source":source, "text":text}),
                    );
                }
            });
        }
    }
    pub(super) fn audio(&self, pcm: &[f32], queued: bool) {
        self.record(|rec, ms| {
            if queued {
                rec.queued.add(pcm);
                rec.first_queued.get_or_insert(ms);
                rec.total_queued += pcm.len() as u64;
            } else {
                rec.mic.add(pcm);
                rec.first_mic.get_or_insert(ms);
                rec.total_mic += pcm.len() as u64;
            }
            if let Some(raw) = &mut rec.media {
                let dst = if queued {
                    &mut raw.realtime
                } else {
                    &mut raw.input
                };
                dst.extend(
                    pcm.iter()
                        .take(SAMPLES - dst.len())
                        .map(|x| (x.clamp(-1., 1.) * 32767.) as i16),
                );
            }
        });
    }
    fn flush(&self) {
        let Some(session) = &self.0 else { return };
        // Only the worker touches disk. Never hold the callback's lock over I/O.
        let mut sink = session.log.lock();
        if let Some(out) = sink.as_mut() {
            let bytes = {
                let slot = session.recording.lock();
                let Some(rec) = slot.as_ref() else { return };
                rec.events[out.cursor..].to_vec()
            };
            if out.file.write_all(&bytes).is_ok() {
                out.cursor += bytes.len();
            } else {
                *sink = None;
            }
        }
    }
    fn seal(&self) -> Option<(Recording, u64)> {
        let session = self.0.as_ref()?;
        let mut rec = session.recording.lock().take()?;
        let ms = session.start.elapsed().min(LIMIT).as_millis() as u64;
        rec.finish(ms);
        Some((rec, ms))
    }
    pub(super) fn finish(self, rt: &tokio::runtime::Handle) {
        let Some((mut rec, ms)) = self.seal() else {
            return;
        };
        let Some(session) = self.0 else { return };
        for message in rec.notices.drain(..) {
            bridge::append_log(&message);
        }
        bridge::append_log(&format!("语音诊断 · {}", rec.status.summary()));
        bridge::voice_report(false, false);
        rt.spawn_blocking(move || {
            let path = session
                .log
                .lock()
                .take()
                .and_then(|mut out| out.append(&rec.events).ok().map(|_| out.path));
            // The raw bundle stays in memory until the native save dialog is accepted.
            let zip = if session.media || path.is_none() {
                rec.zip(ms).unwrap_or_default()
            } else {
                Vec::new()
            };
            bridge::export_voice_report(&zip, path.as_deref(), session.media);
        });
    }
}

impl DoudiveRuntime {
    pub(super) fn diagnostic(&self) -> Probe {
        self.voice_report.lock().clone()
    }

    /// Bind to this diagnostic session. A late result must not reach a
    /// subsequent report. Only fixed field names and integers are accepted.
    pub(crate) fn openai_step_recorder(&self) -> impl Fn(&[(&'static str, i64)]) + 'static {
        let probe = self.diagnostic();
        move |fields| probe.event("openai_step", fields)
    }

    // Called under voice_change. A timer or worker from a previous diagnosis
    // can neither close a newly opened mic nor write into the next report.
    pub(super) fn start_diagnosis(
        self: &Arc<Self>,
        media: bool,
        session: Arc<()>,
        settings: &Settings,
    ) {
        let dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|p| p.join("Library/Logs/DoudiveVoice"));
        let probe = Probe::new(media, dir.as_deref());
        let before = self.frames.latest().map_or(0, |frame| frame.seq);
        *self.voice_report.lock() = probe.clone();
        bridge::voice_report(true, media);
        let realtime = self.realtime_key.read().1;
        let ark = self.api_key.read().1;
        let source = |v| match v {
            KeySource::Missing => 0,
            KeySource::Keychain => 1,
            KeySource::EnvVar => 2,
            KeySource::DotEnvFile => 3,
        };
        measure!(
            probe,
            "begin",
            schema = 1,
            version_patch = env!("CARGO_PKG_VERSION_PATCH")
                .parse::<u32>()
                .unwrap_or_default(),
            version_major = env!("CARGO_PKG_VERSION_MAJOR")
                .parse::<u32>()
                .unwrap_or_default(),
            version_minor = env!("CARGO_PKG_VERSION_MINOR")
                .parse::<u32>()
                .unwrap_or_default(),
            include_media = media,
            real_source = source(realtime),
            ark_source = source(ark),
            prefer_realtime = settings.prefer_realtime,
            parallel_speech = settings.parallel_speech,
            wake_word = settings.require_wake_word,
            other_mic = settings.pause_on_other_mic,
            video_mode = settings.capture_strategy == CaptureStrategy::AutoVideoAudio,
            ax = settings.enable_ax_tree,
            fixture = self.has_fixture(),
            arm64 = cfg!(target_arch = "aarch64")
        );
        let weak = Arc::downgrade(self);
        let start = probe.0.as_ref().expect("new diagnostic").start;
        let deadline = tokio::time::Instant::from_std(start + LIMIT);
        let stop_session = session.clone();
        self.rt_handle.spawn(async move {
            tokio::time::sleep_until(deadline).await;
            if let Some(rt) = weak.upgrade() {
                if rt.mute_session(Some(&stop_session)) {
                    rt.tip("语音诊断已满 90 秒，麦克风已关");
                }
            }
        });
        let weak = Arc::downgrade(self);
        self.rt_handle.spawn(async move {
            let mut timer = tokio::time::interval_at(
                tokio::time::Instant::from_std(start + Duration::from_millis(500)),
                Duration::from_secs(1),
            );
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut previous = before;
            loop {
                timer.tick().await;
                let Some(rt) = weak.upgrade() else { return };
                if start.elapsed() >= LIMIT
                    || rt
                        .voice_mode
                        .lock()
                        .as_ref()
                        .is_none_or(|s| !Arc::ptr_eq(s, &session))
                {
                    return;
                }
                let probe = probe.clone();
                let frame = if media {
                    rt.frames.latest().filter(|f| f.seq > previous)
                } else {
                    None
                };
                if let Some(f) = &frame {
                    previous = f.seq;
                }
                let fixture = rt.has_fixture();
                if tokio::task::spawn_blocking(move || {
                    let stats = (!fixture).then(bridge::mic_stats);
                    let mut notices = Vec::new();
                    probe.record(|rec, ms| {
                        if let Some(stats) = stats {
                            rec.measure(ms, "driver", json!(stats));
                        }
                        let (db, n) = rec.tick(ms);
                        notices = std::mem::take(&mut rec.notices);
                        bridge::voice_meter(db, n, (LIMIT.as_secs() - ms / 1000) as u32);
                    });
                    for message in notices {
                        bridge::append_log(&message);
                    }
                    probe.flush();
                    if let Some(frame) = frame {
                        let ms = start.elapsed().as_millis() as u64;
                        if let Ok(jpeg) = frame.jpeg(1280, 76) {
                            probe.record(|rec, _| {
                                if let Some(raw) = &mut rec.media {
                                    raw.screen.add(ms, frame.width, frame.height, jpeg);
                                }
                            });
                        }
                    }
                })
                .await
                .is_err()
                {
                    return;
                }
            }
        });
    }
}

impl Probe {
    pub(super) fn driver_error(&self) {
        self.record(|rec, ms| rec.measure(ms, "driver", json!(bridge::mic_stats())));
    }

    pub(super) fn vad(&self, v: &VadEvent, armed: bool, response: bool) {
        match v {
            VadEvent::SpeechStarted => {
                measure!(self, "vad_started", armed = armed, response = response)
            }
            VadEvent::SpeechEnded {
                duration_ms,
                peak_rms,
                ..
            } => measure!(
                self,
                "vad_ended",
                duration_ms = *duration_ms,
                peak_db = db(*peak_rms),
                armed = armed,
                response = response
            ),
            VadEvent::Discarded => measure!(self, "vad_discarded"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;

    const PRIVATE: &str = "只在本地出现的文字 Test-42";

    #[test]
    fn held_speech_is_distinct_from_a_new_task_and_contains_no_transcript() {
        let probe = Probe::new(false, None);
        measure!(probe, "begin", schema = 1, wake_word = true);
        probe.text("asr_final", PRIVATE);
        for _ in 0..2 {
            measure!(probe, "onset", held = true, occupied = false);
        }
        measure!(probe, "asr", finalized = true, chars = 19);
        measure!(probe, "control_input", chars = 19, held = true);
        measure!(probe, "work_begin", voice = false, chars = 19);
        measure!(
            probe,
            "live_during_work",
            audio_packets = 52,
            video_frames = 2
        );
        let (rec, _) = probe.seal().unwrap();
        assert_eq!(rec.notices.len(), 3);
        assert!(rec.notices[0].contains("豆豆，继续"));
        assert!(rec.notices[1].contains("暂停中收到 19 字"));
        assert!(rec.notices[2].contains("52 个音频包和 2 帧画面"));
        assert!(!rec.notices.concat().contains(PRIVATE));
        assert!(rec
            .status
            .summary()
            .contains("核对插话 1 次 · 启动语音任务 0 次，文字任务 1 次"));
        assert!(validate(&rec.events).contains(&"control_input".to_owned()));
    }

    #[test]
    fn late_final_and_a_draft_cannot_be_counted_as_dispatch() {
        let probe = Probe::new(false, None);
        probe.audio(&[0.25; 320], false);
        measure!(probe, "wire", packets = 49);
        measure!(probe, "wire", packets = 0);
        measure!(probe, "asr", finalized = false, chars = 12);
        measure!(probe, "asr", finalized = true, chars = 20);
        measure!(probe, "asr", finalized = true, chars = 17);
        measure!(probe, "split_result", ok = false, chars = 0);
        measure!(probe, "split_result", ok = false, chars = 32);
        measure!(probe, "speech_prompt", shown = true);
        measure!(probe, "missing_asr", held = false);
        let (rec, _) = probe.seal().unwrap();
        assert_eq!(rec.notices.len(), 2);
        assert!(rec.notices[0].contains("未通过"));
        assert!(rec.notices[1].contains("需要确认"));
        let summary = rec.status.summary();
        assert!(summary.contains("已收到非零音频 · 已发出实时音频包"));
        assert!(summary.contains("最终字幕 2 条，未及时收到字幕 1 次"));
        assert!(summary.contains("启动语音任务 0 次"));
    }

    fn validate(bytes: &[u8]) -> Vec<String> {
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(!text.contains(PRIVATE));
        text.lines()
            .map(|s| {
                let row: Value = serde_json::from_str(s).unwrap();
                assert!(row["ms"].is_u64());
                let fields = row["fields"].as_object().unwrap();
                assert!(fields.values().all(|v| v.is_number() || v.is_null()));
                row["event"].as_str().unwrap().to_owned()
            })
            .collect()
    }
    #[test]
    fn ordinary_voice_does_not_record_and_a_stopped_probe_cannot_restart() {
        let disabled = Probe::default();
        disabled.audio(&[1.; 160], false);
        disabled.text("typed", PRIVATE);
        assert!(disabled.seal().is_none());
        let probe = Probe::new(false, None);
        let old = probe.clone();
        probe.text("asr_final", PRIVATE);
        probe.audio(&[0.; 160], false);
        probe.audio(&[0.; 320], true);
        let (rec, ms) = probe.seal().unwrap();
        assert!(rec.media.is_none());
        old.audio(&[1.; 320], false);
        old.text("late", PRIVATE);
        assert!(old.seal().is_none());
        let mut archive = zip::ZipArchive::new(Cursor::new(rec.zip(ms).unwrap())).unwrap();
        assert_eq!(archive.len(), 1);
        let mut data = Vec::new();
        archive
            .by_name("events.jsonl")
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        assert_eq!(validate(&data), ["input", "queued", "stop"]);
    }

    #[test]
    fn incremental_log_is_private_numeric_and_has_no_raw_fields() {
        let dir = std::env::temp_dir().join(format!(
            "doudive-test-log-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let probe = Probe::new(true, Some(&dir));
        measure!(probe, "begin", schema = 1);
        probe.text("typed", PRIVATE);
        probe.flush();
        let path = probe
            .0
            .as_ref()
            .unwrap()
            .log
            .lock()
            .as_ref()
            .unwrap()
            .path
            .clone();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(validate(&std::fs::read(&path).unwrap()), ["begin"]);
        probe.text("asr_partial", PRIVATE);
        probe.vad(&VadEvent::SpeechStarted, false, false);
        probe.flush();
        probe.flush();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(validate(&bytes), ["begin", "vad_started"]);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        drop(probe);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn raw_bundle_separates_input_queue_and_asr() {
        let probe = Probe::new(true, None);
        probe.text("asr_final", PRIVATE);
        for i in 0..100 {
            let samples: Vec<f32> = (0..320)
                .map(|j| ((i * 320 + j) as f32 * std::f32::consts::TAU / 64.).sin() * 0.1)
                .collect();
            probe.audio(&samples, false);
            probe.audio(if i < 50 { &samples } else { &[0.; 320] }, true);
        }
        for i in 0..2 {
            let frame = RawFrame::from_bgra(
                i,
                320,
                180,
                1280,
                DisplayGeometry::default(),
                vec![if i == 0 { 42 } else { 210 }; 320 * 180 * 4],
            );
            let jpeg = frame.jpeg(1280, 76).unwrap();
            probe.record(|r, _| {
                r.media
                    .as_mut()
                    .unwrap()
                    .screen
                    .add(250 + i * 1000, 320, 180, jpeg)
            });
        }
        let (rec, _) = probe.seal().unwrap();
        let zip = rec.zip(2000).unwrap();
        // Optional developer check with AVFoundation or ffprobe. All bytes
        // above are artificial; this test never accesses desktop or mic.
        if let Some(file) = std::env::var_os("DOUDIVE_TEST_REPORT_OUT") {
            OpenOptions::new()
                .create_new(true)
                .mode(0o600)
                .write(true)
                .open(file)
                .unwrap()
                .write_all(&zip)
                .unwrap();
        }
        let mut archive = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
        assert_eq!(archive.len(), 5);
        let mut read = |name: &str| {
            let mut bytes = Vec::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_end(&mut bytes)
                .unwrap();
            bytes
        };
        let input = read("microphone.wav");
        let queue = read("realtime-queue.wav");
        assert_eq!(&input[..4], b"RIFF");
        assert_eq!(input.len(), 64044);
        assert_eq!(input[..32044], queue[..32044]);
        assert!(input[32044..].iter().any(|v| *v != 0));
        assert!(queue[32044..].iter().all(|v| *v == 0));
        assert_eq!(validate(&read("events.jsonl")), ["input", "queued", "stop"]);
        assert!(std::str::from_utf8(&read("transcript.jsonl"))
            .unwrap()
            .contains(PRIVATE));
        assert_eq!(&read("screen.mov")[4..8], b"ftyp");
    }
    #[test]
    fn deadline_rejects_every_late_source() {
        let mut probe = Probe::new(true, None);
        Arc::get_mut(probe.0.as_mut().unwrap()).unwrap().start -= LIMIT;
        probe.audio(&[0.75; 320], false);
        probe.audio(&[0.75; 320], true);
        probe.text("asr_final", PRIVATE);
        measure!(probe, "late");
        let (rec, ms) = probe.seal().unwrap();
        assert_eq!(ms, 90000);
        assert_eq!(validate(&rec.events), ["input", "queued", "stop"]);
        let media = rec.media.unwrap();
        assert!(media.input.is_empty() && media.realtime.is_empty() && media.texts.is_empty());
    }
    #[test]
    fn silence_failed_driver_and_quiet_speech_remain_distinct() {
        let mut meter = Meter::default();
        assert_eq!(meter.count, 0);
        meter.add(&[0.; 160]);
        assert_eq!(meter.nonzero, 0);
        assert_eq!(db(meter.max_rms), -120);
        meter.add(&[0.003; 160]);
        assert_eq!(meter.count, 320);
        assert_eq!(meter.nonzero, 160);
        assert_eq!(db(meter.max_rms), -50);
        meter.add(&[f32::NAN, 1.]);
        assert_eq!((meter.bad, meter.clipped), (1, 1));
    }
}
