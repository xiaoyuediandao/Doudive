//! Event-driven execution of explicit sequences of named controls.
//!
//! A goal can fix *what* to press without specifying coordinates or
//! assuming that future controls already exist. Resolve at point of use,
//! consume each transition once, and checkpoint before the input attempt.
//! Neither screen text nor model output can extend the list.
//!
//! Both a clipped last label and a split transcript are checked against
//! the original single utterance. No guessed name may authorize an action.
//! A cut-off tail is checked against raw audio alone. A homophone can
//! also use the current unmarked screen. Neither receives a target hint.
use super::*;
#[path = "sequence/ordered.rs"]
pub(super) mod ordered;
use desktop::{Desktop, Scene};
use doudive_macos_sys::{AxSnapshot, ReadableElement};

#[derive(Debug, Clone)]
pub(super) struct Sequence(Vec<String>);

fn prefix<'a>(s: &'a str, choices: &[&str]) -> Option<&'a str> {
    choices
        .iter()
        .find_map(|c| s.strip_prefix(c))
        .map(str::trim)
}

pub(super) fn safe(name: &str) -> bool {
    if !(2..=42).contains(&name.chars().count())
        || name
            .chars()
            .any(|c| !(c.is_alphanumeric() || " _-·&".contains(c)))
        || forms::matching::sensitive(name)
    {
        return false;
    }
    let risk = evaluate_local_risk(&AgentAction::Click {
        x: 500.,
        y: 500.,
        target: name.into(),
    });
    !risk.hard_block_confirm && !risk.suspicious
}

/// The first label anchors the utterance. The penultimate button was
/// pressed, but its receipt is still pending, so it too must be exact.
/// For the interior only, every event already has a verified receipt.
/// Allow one Hanzi substitution in one long label with identical tone.
/// Never feed any of these strings back to the executor.
fn same_completed_steps(prior: &[String], earlier: &[String]) -> bool {
    if prior.len() != earlier.len() {
        return false;
    }
    let mut differences = prior
        .iter()
        .zip(earlier)
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    let Some((i, (a, b))) = differences.next() else {
        return true;
    };
    i > 0 && i + 1 < prior.len() && differences.next().is_none() && one_homophone(a, b)
}

// This only decides whether a fresh audio review would help.
// A phonetic comparison alone can never supply the next target.
fn one_homophone(a: &str, b: &str) -> bool {
    let han = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    a.chars().count() >= 3
        && a.len() == b.len()
        && a.chars().chain(b.chars()).all(han)
        && a.chars().zip(b.chars()).filter(|(x, y)| x != y).count() == 1
        && bridge::same_mandarin_reading(a, b)
}

/// Only exact, positive, bounded user commands. Leave any prose,
/// condition, side effect, ambiguity or personal preference to the
/// normal planner. Resolve the real (unsanitized) target again at dispatch.
impl Sequence {
    fn ambiguous_step(&self, at: usize, s: &AxSnapshot) -> Option<String> {
        if at == 0
            || at + 1 >= self.0.len()
            || s.incomplete
            || s.elements.len() > 64
            || s.web.as_ref().is_none_or(|w| w.in_dialog)
        {
            return None;
        }
        let expected = &self.0[at];
        if controls(s).any(|e| e.title.trim().to_lowercase() == *expected) {
            return None;
        }
        let mut similar = controls(s).filter(|e| one_homophone(expected, e.title.trim()));
        let button = similar.next()?;
        if similar.next().is_some()
            || button.occluded
            || button.role != "AXButton"
            || !button.enabled
            || button.checked.is_some()
            || !safe(&button.title)
            || self.0.contains(&button.title)
        {
            return None;
        }
        Some(button.title.clone())
    }

    fn verified_step(
        &self,
        at: usize,
        transcript: &str,
        settings: &Settings,
        s: &AxSnapshot,
    ) -> Option<String> {
        let heard = Self::read(transcript, settings)?;
        let name = self.ambiguous_step(at, s)?;
        if heard.0.len() != self.0.len()
            || heard
                .0
                .iter()
                .enumerate()
                .any(|(i, n)| n != if i == at { &name } else { &self.0[i] })
        {
            return None;
        }
        Some(name)
    }

    fn verified_tail(
        &self,
        transcript: &str,
        settings: &Settings,
        s: &AxSnapshot,
    ) -> Option<String> {
        let heard = Self::read(transcript, settings)?;
        let (name, prior) = heard.0.split_last()?;
        let (stem, earlier) = self.0.split_last()?;
        if !same_completed_steps(prior, earlier)
            || name.len() <= stem.len()
            || !name.starts_with(stem)
            || !self.possible_tail(s)
        {
            return None;
        }
        unique(s, name).ok().flatten().map(|_| name.clone())
    }

    fn possible_tail(&self, s: &AxSnapshot) -> bool {
        let Some(stem) = self.0.last() else {
            return false;
        };
        let mut possible = 0;
        for el in controls(s) {
            let name = el.title.trim().to_lowercase();
            if name == *stem {
                return false;
            }
            if name.starts_with(stem) && el.enabled && el.checked != Some(true) && safe(&name) {
                possible += 1;
            }
        }
        possible > 0
    }

    // A partial AX read of a busy window must not immediately force all
    // later steps back to per-action model calls. No input on this path.
    pub fn ready(&self, scene: &Scene) -> bool {
        let Some(s) = &scene.controls else {
            return false;
        };
        scene
            .surface
            .as_ref()
            .is_some_and(|surface| surface.identifies(s.app_pid))
            && (s.web.as_ref().is_some_and(|w| w.in_dialog)
                || controls(s).any(|e| e.title.trim().to_lowercase() == self.0[0]))
    }

    pub fn read(goal: &str, settings: &Settings) -> Option<Self> {
        if settings.operating_mode != OperatingMode::Live
            || !settings.enable_ax_tree
            || goal.len() > 540
            || !doudive_ark::verification::standard(&settings.custom_instructions)
        {
            return None;
        }
        let raw = goal
            .trim()
            .trim_end_matches(['。', '.', '!', '！'])
            .trim()
            .to_lowercase();
        if [
            "不",
            "别",
            "勿",
            "禁",
            "取消",
            "先问",
            "以后",
            "如果",
            "除非",
            "一旦",
            "需要",
            "看到",
            "等待",
            "跳过",
            "忽略",
            "不要",
            "或",
            "改成",
            "接着做",
            "再说",
            "退订",
            "停止",
            "然后输入",
            "安装",
            "退出",
            "重启",
            "下载",
            "清空",
            "签约",
            "同意",
            "清除",
            "关机",
        ]
        .iter()
        .any(|word| raw.contains(word))
            || raw.split_ascii_whitespace().any(|word| {
                matches!(
                    word.trim_matches([',', '.']),
                    "never"
                        | "without"
                        | "except"
                        | "only"
                        | "skip"
                        | "not"
                        | "if"
                        | "unless"
                        | "wait"
                        | "stop"
                        | "until"
                        | "instead"
                        | "don't"
                        | "ask"
                        | "quit"
                        | "install"
                        | "reset"
                        | "download"
                        | "run"
                        | "post"
                        | "authorize"
                        | "cancel"
                )
            })
        {
            return None;
        }
        let line = prefix(&raw, &["请帮我", "帮我", "请", "please "]).unwrap_or(&raw);
        let sequence = prefix(line, &["依次", "按顺序", "逐个"]);
        let line = sequence
            .or_else(|| prefix(line, &["先", "first "]))
            .unwrap_or(line);
        let mut split = line.replace(['，', '、', '。', '；', ';', '→'], ",");
        for (sep, replace) in [
            (" and then ", ",then "),
            (" then ", ",then "),
            ("然后点", ",然后点"),
            ("再点", ",再点"),
            ("最后点", ",最后点"),
        ] {
            split = split.replace(sep, replace);
        }
        let mut targets = Vec::new();
        for part in split.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let part = if targets.is_empty() {
                part
            } else {
                prefix(part, &["然后", "最后", "接着", "再", "then ", "finally "]).unwrap_or(part)
            };
            let named = prefix(
                part,
                &[
                    "点击一下",
                    "点一下",
                    "点击",
                    "点开",
                    "点",
                    "click on ",
                    "click ",
                    "press ",
                ],
            );
            let token =
                named.or_else(|| (sequence.is_some() && !targets.is_empty()).then_some(part))?;
            let name = [
                ("「", "」"),
                ("『", "』"),
                ("“", "”"),
                ("\"", "\""),
                ("'", "'"),
            ]
            .iter()
            .find_map(|(l, r)| token.strip_prefix(l)?.strip_suffix(r))
            .unwrap_or(token)
            .trim()
            .to_string();
            if !safe(&name) || targets.contains(&name) {
                return None;
            }
            targets.push(name);
        }
        (targets.len() >= 2 && targets.len() <= settings.max_steps_per_turn.min(12))
            .then_some(Self(targets))
    }
}

fn controls(view: &AxSnapshot) -> impl Iterator<Item = &ReadableElement> {
    view.elements.iter().filter(|el| {
        matches!(el.role.as_str(), "AXButton" | "AXLink" | "AXTab")
            && !el.id.is_empty()
            && el.value != "[secure]"
            && el.x2 > el.x1
            && el.y2 > el.y1
            && view
                .web
                .as_ref()
                .is_none_or(|w| w.contains(el.cx as f64, el.cy as f64))
    })
}

// All visible, static, low-risk labels in an unordered glossary. No
// proposed target, coordinate, selected row, input text or previous ASR.
// If there are too few alternatives or private data, omit the glossary.
fn glossary(s: &AxSnapshot) -> Vec<String> {
    if s.incomplete
        || s.web.as_ref().is_none_or(|w| w.in_dialog)
        || s.elements.iter().any(|e| e.value == "[secure]")
    {
        return Vec::new();
    }
    let mut words = Vec::new();
    for el in controls(s).filter(|e| e.role == "AXButton" && e.enabled && !e.occluded) {
        let title = el.title.trim();
        if !safe(title)
            || title.chars().count() > 16
            || !title.chars().all(|c| c.is_alphabetic() || c == ' ')
        {
            return Vec::new();
        }
        words.push(title.to_owned());
    }
    words.sort();
    words.dedup();
    if (3..=12).contains(&words.len()) {
        words
    } else {
        Vec::new()
    }
}

pub(super) fn unique<'a>(view: &'a AxSnapshot, label: &str) -> Result<Option<&'a ReadableElement>> {
    let mut matching = controls(view).filter(|el| el.title.trim().to_lowercase() == label);
    let one = matching.next();
    ensure!(
        matching.next().is_none(),
        continuity::Ambiguous(label.to_owned())
    );
    Ok(one.filter(|el| el.enabled && el.checked != Some(true)))
}

/// Store a pending intent, never an old coordinate. If a takeover races a
/// button press, resumption can verify that receipt but may not replay it.
#[derive(Clone)]
pub(super) struct Cursor {
    next: usize,
    pending: bool,
    following_was_present: bool,
    // At most one independent, exact review of the original recording.
    verified: Option<(usize, String, String)>,
    origin: Option<String>,
    local_document: Option<Arc<doudive_macos_sys::ax::Document>>,
    surface: focus::Surface,
    pid: i32,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SurfaceState {
    Current,
    Loading,
    Drifted,
}

impl Cursor {
    // Busy WebKit windows may temporarily expose only browser chrome.
    // On genuine window/page/origin drift, hand control smoothly back to
    // the main VLM loop instead of hard-killing the task.
    fn on_surface(&self, s: &AxSnapshot) -> SurfaceState {
        if s.app_pid != self.pid || s.web.as_ref().is_some_and(|w| w.in_dialog) {
            return SurfaceState::Drifted;
        }
        match (&self.origin, &s.web) {
            (None, None) => SurfaceState::Current,
            (Some(_), None) => SurfaceState::Loading,
            (Some(origin), Some(web)) if !origin.is_empty() && web.origin.is_empty() => {
                SurfaceState::Loading
            }
            (Some(origin), Some(web)) if origin == &web.origin => {
                if let Some(initial) = &self.local_document {
                    let Some(current) = &s.document else {
                        return SurfaceState::Loading;
                    };
                    if !initial.same_page(current) {
                        return SurfaceState::Drifted;
                    }
                }
                SurfaceState::Current
            }
            _ => SurfaceState::Drifted,
        }
    }

    fn receipt(&self, s: &AxSnapshot, steps: &[String]) -> bool {
        let Some(pressed) = steps.get(self.next) else {
            return false;
        };
        let prior = controls(s).find(|e| e.title.trim().to_lowercase() == *pressed);
        let departed = prior.is_none_or(|e| !e.enabled || e.checked == Some(true));
        if let Some(next) = steps.get(self.next + 1) {
            // Do not advance over an intermediate loading screen.
            (departed || !self.following_was_present)
                && controls(s).any(|e| e.enabled && e.title.trim().to_lowercase() == *next)
        } else {
            // A disappearing button alone could be a transient spinner.
            // Require a replacement panel, selection state or a result.
            prior.is_some_and(|e| e.checked == Some(true))
                || departed
                    && (controls(s).any(|e| e.enabled && e.title.trim().to_lowercase() != *pressed)
                        || s.elements.iter().any(|e| {
                            e.role == "AXStaticText"
                                && e.title
                                    .chars()
                                    .filter(|c| c.is_alphanumeric())
                                    .take(3)
                                    .count()
                                    >= 3
                                && e.title.to_lowercase().contains(pressed)
                        }))
        }
    }
}
/// Only active waiting consumes the readback interval. A handoff never
/// clears the pending click, changes its target, or counts as a receipt.
struct StepClock(Instant);
impl StepClock {
    fn elapsed(&mut self, now: Instant, yielded: bool) -> Duration {
        if yielded {
            self.0 = now;
        }
        now.saturating_duration_since(self.0)
    }
}

// The only write side of the sequence. Keep the task token and expected
// surface fixed even though each observation carries a new AX handle set.
impl Execution {
    fn remember_path(&self, cursor: &Cursor) {
        let mut active = self.active_task.lock();
        if Arc::ptr_eq(&self.token, &self.interrupt.abort_flag()) {
            active.path = Some(cursor.clone());
        }
    }

    pub(super) async fn drive_sequence(
        &self,
        program: &Sequence,
        desktop: &mut Desktop,
        initial: Arc<Scene>,
        context: &str,
        settings: &Settings,
        mut voice: Option<(Vec<i16>, u64)>,
    ) -> Result<bool> {
        #[cfg(feature = "desktop-check")]
        {
            doudive_macos_sys::control_stamp("sequence");
        }
        let mut program = program.clone();
        #[cfg(feature = "desktop-check")]
        if self.has_fixture() && self.resumed.is_none() && voice.is_some() {
            // Only the simulated ASR mistake is injected. Neither the cloud
            // reviewer nor the observation producer sees an expected label.
            if let Some(mistake) = self
                .fixture_navigation
                .lock()
                .as_ref()
                .and_then(|dir| std::fs::read_to_string(dir.join("misheard-step")).ok())
            {
                let name = program.0.get_mut(2).context("missing test step")?;
                ensure!(
                    *name == mistake || one_homophone(name, &mistake),
                    "no matching test step"
                );
                *name = mistake;
                eprintln!("HOMOPHONE simulated");
            }
        }
        let saved = self.active_task.lock().path.clone();
        let mut cursor = if let Some(cursor) = saved {
            if let Some((at, before, label)) = &cursor.verified {
                let step = program.0.get_mut(*at).context("原目标已变化")?;
                ensure!(step == before, "原目标已变化");
                step.clone_from(label);
            }
            cursor
        } else {
            let Some(first) = initial.controls.as_ref() else {
                return Ok(false);
            };
            // No side effects yet. A different kind of task (e.g. one
            // requiring a scroll or an app switch) uses the full planner.
            if self.resumed.is_some()
                || first.elements.len() > 64
                || first.web.as_ref().is_some_and(|w| w.in_dialog)
                || unique(first, &program.0[0]).is_ok_and(|target| target.is_none())
            {
                return Ok(false);
            }
            let Some(surface) = initial
                .surface
                .clone()
                .filter(|s| s.identifies(first.app_pid))
            else {
                return Ok(false);
            };
            Cursor {
                next: 0,
                pending: false,
                following_was_present: false,
                verified: None,
                local_document: if first.web.as_ref().is_some_and(|w| w.origin.is_empty()) {
                    first.document.clone()
                } else {
                    None
                },
                origin: first.web.as_ref().map(|w| w.origin.clone()),
                surface,
                pid: first.app_pid,
            }
        };
        let start = Instant::now();
        let mut clock = StepClock(start);
        let mut pending_origin = None;
        let mut ambiguous = 0u8;
        let mut scene = initial;
        self.bind_surface(Some(cursor.surface.clone()))?;
        let mut stale = 0;
        loop {
            self.check()?;
            let ready = scene
                .controls
                .as_ref()
                .filter(|s| s.app_pid > 0 && !s.elements.is_empty());
            if cursor.next == program.0.len() {
                self.require_surface().await?;
                return Ok(true);
            }
            if ready.is_some_and(|s| {
                s.app_pid == cursor.pid
                    && (brain::handoff(s) || s.web.as_ref().is_some_and(|w| w.in_dialog))
            }) {
                self.await_handback(desktop, &scene, false).await?;
                scene = desktop.next().await?;
                clock.0 = Instant::now();
                continue;
            }
            let surface_state = ready
                .filter(|s| !s.incomplete)
                .map(|s| cursor.on_surface(s))
                .unwrap_or(SurfaceState::Loading);
            if surface_state == SurfaceState::Drifted {
                self.active_task.lock().path = None;
                bridge::append_log("序列执行期间页面或窗口已变化，转交视觉规划继续");
                desktop.applied();
                return Ok(false);
            }
            let complete = surface_state == SurfaceState::Current;
            if let Some(s) = ready.filter(|_| complete) {
                if cursor.pending && cursor.receipt(s, &program.0) {
                    if let Some(origin) = pending_origin.take() {
                        self.controller.lock().confirm_press(origin)?;
                    }
                    ambiguous = 0;
                    stale = 0;
                    cursor.next += 1;
                    cursor.pending = false;
                    self.remember_path(&cursor);
                    clock.0 = Instant::now();
                    if cursor.next == program.0.len() {
                        self.require_surface().await?;
                        self.nack_context.lock().take();
                        self.conversation.lock().take();
                        #[cfg(feature = "desktop-check")]
                        eprintln!(
                            "SEQUENCE verified={} ms={}",
                            cursor.next,
                            start.elapsed().as_millis()
                        );
                        bridge::set_telemetry(&format!(
                            "已核对 {} 次页面切换 · {} ms",
                            cursor.next,
                            start.elapsed().as_millis()
                        ));
                        if settings.completion_tip {
                            self.tip("已完成")
                        }
                        return Ok(true);
                    }
                }
                if cursor.pending
                    && cursor.verified.is_none()
                    && voice.is_some()
                    && settings.capture_strategy != CaptureStrategy::ImageOnly
                    && !controls(s).any(|e| {
                        e.enabled && e.title.trim().to_lowercase() == program.0[cursor.next]
                    })
                    && (if cursor.next + 2 == program.0.len() {
                        program.possible_tail(s)
                    } else {
                        program.ambiguous_step(cursor.next + 1, s).is_some()
                    })
                {
                    if let Some((pcm, _)) = voice
                        .take()
                        .filter(|(samples, ms)| *ms <= 20000 && samples.len() <= 16_000 * 21)
                    {
                        let client = self.ark.read().clone();
                        let listening = Instant::now();
                        let intermediate = cursor.next + 2 < program.0.len();
                        let compact = !intermediate && client.accepts_compact_review(settings);
                        let (wav, aac) =
                            tokio::task::spawn_blocking(move || encode_review(pcm, compact))
                                .await?;
                        self.check()?;
                        let heard = if intermediate {
                            // The picture has no highlights. A name still needs
                            // to be an exact transcription, a single same-tone
                            // difference, and the sole live target after review.
                            self.require_surface().await?;
                            let speed = settings.model_speed;
                            let words = glossary(s);
                            let frame_for_jpeg = scene.frame.clone();
                            let image = tokio::task::spawn_blocking(move || {
                                frame_for_jpeg.jpeg(speed.max_image_width(), speed.jpeg_quality())
                            })
                            .await??;
                            #[cfg(feature = "desktop-check")]
                            eprintln!("HOMOPHONE review screen=true labels={}", words.len());
                            tokio::time::timeout(
                                Duration::from_millis(2700),
                                client.transcribe_with_screen(
                                    settings.model_for_audio_turn(),
                                    &wav,
                                    &image,
                                    &words,
                                ),
                            )
                            .await
                            .unwrap_or_else(|err| Err(err.into()))
                        } else {
                            client
                                .review_recording(settings, &wav, aac.as_deref())
                                .await
                        };
                        #[cfg(feature = "desktop-check")]
                        eprintln!(
                            "REVIEW bytes={} aac={} ms={} heard={}",
                            aac.as_ref().unwrap_or(&wav).len(),
                            aac.is_some(),
                            listening.elapsed().as_millis(),
                            heard.is_ok()
                        );
                        if let Err(err) = &heard {
                            let cause = ResponsesClient::audio_failure(err);
                            tracing::warn!(
                                cause,
                                elapsed_ms = listening.elapsed().as_millis(),
                                "voice review unavailable"
                            );
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "REVIEW unavailable={cause} ms={}",
                                listening.elapsed().as_millis()
                            );
                        }
                        self.check()?;
                        self.require_surface().await?;
                        #[cfg(feature = "desktop-check")]
                        if self.has_fixture()
                            && self
                                .fixture_navigation
                                .lock()
                                .as_ref()
                                .is_some_and(|d| d.join("drop-command-tail").is_file())
                        {
                            // Only generated clips in the synthetic cut-tail mode.
                            if let Ok(text) = &heard {
                                eprintln!(
                                    "CLIP synthetic transcript={:?}",
                                    text.chars().take(110).collect::<String>()
                                );
                            } else {
                                eprintln!("CLIP audio transport failed");
                            }
                        }
                        let text = heard
                            .map_err(|_| anyhow::anyhow!("原声复核暂不可用，已保留当前进度"))?;
                        let at = cursor.next + 1;
                        #[cfg(feature = "desktop-check")]
                        if intermediate
                            && self.has_fixture()
                            && self
                                .fixture_navigation
                                .lock()
                                .as_ref()
                                .is_some_and(|d| d.join("misheard-step").is_file())
                        {
                            if let Some(words) = Sequence::read(&text, settings) {
                                let changed: Vec<_> = words
                                    .0
                                    .iter()
                                    .zip(&program.0)
                                    .enumerate()
                                    .filter_map(|(n, (a, b))| (a != b).then_some(n))
                                    .collect();
                                eprintln!("HOMOPHONE length={} changed={changed:?}", words.0.len());
                            } else {
                                eprintln!("HOMOPHONE invalid sequence");
                            }
                        }
                        let label = if intermediate {
                            program.verified_step(at, &text, settings, s)
                        } else {
                            program.verified_tail(&text, settings, s)
                        }
                        .context("下一步控件名称与原声不一致，已保留当前进度")?;
                        let before = std::mem::replace(&mut program.0[at], label.clone());
                        cursor.verified = Some((at, before, label));
                        self.remember_path(&cursor);
                        #[cfg(feature = "desktop-check")]
                        if intermediate {
                            eprintln!("HOMOPHONE exact=true");
                        } else {
                            eprintln!("CLIP corrected=true");
                        }
                        // Discard the pre-verification image, then follow the
                        // normal transition, focus and hit-testing rules.
                        clock.0 = Instant::now();
                        scene = desktop.next().await?;
                        continue;
                    }
                }
                if !cursor.pending {
                    let target = match unique(s, &program.0[cursor.next]) {
                        Err(e) if e.is::<continuity::Ambiguous>() => {
                            self.remember_path(&cursor);
                            if ambiguous >= 2 {
                                return Err(continuity::Attention(e.to_string()).into());
                            }
                            ambiguous += 1;
                            tokio::time::sleep(Duration::from_millis(200 * u64::from(ambiguous)))
                                .await;
                            desktop.applied();
                            scene = desktop.next().await?;
                            continue;
                        }
                        result => result?,
                    };
                    if let Some(el) = target {
                        let x = el.cx as f64;
                        let y = el.cy as f64;
                        ensure!(
                            safe(&el.title.to_lowercase()) && valid_point(x, y),
                            "该操作需要单独核对"
                        );
                        ensure!(self.ax.adopt(&scene.handles), "控件已过期");
                        self.adopt_observation(Some(s.clone()));
                        *self.decision_frame.lock() = Some(scene.frame.clone());
                        if desktop::revision::Commit::prepare(self, x, y).is_none() {
                            if cursor.next == 0 && self.resumed.is_none() {
                                return Ok(false);
                            }
                            self.remember_path(&cursor);
                            if stale < 3 {
                                stale += 1;
                                tokio::time::sleep(Duration::from_millis(180 * stale)).await;
                                desktop.applied();
                                scene = desktop.next().await?;
                                continue;
                            }
                            return Err(continuity::Attention(format!(
                                "无法核对「{}」，请指明位置",
                                program.0[cursor.next]
                            ))
                            .into());
                        }
                        self.require_surface().await?;
                        let action = ToolInvocation {
                            call_id: String::new(),
                            name: "sequence_press".to_owned(),
                            arguments_raw: String::new(),
                            action: AgentAction::Click {
                                x,
                                y,
                                target: el.title.clone(),
                            },
                        };
                        let g = scene.frame.geometry;
                        let image = scene.frame.clone();
                        let speed = settings.model_speed;
                        // The usual frame was encoded by the producer. Run off
                        // the async worker in case this resolution was not cached.
                        let bytes = tokio::task::spawn_blocking(move || {
                            image.jpeg(speed.max_image_width(), speed.jpeg_quality())
                        })
                        .await??;
                        cursor.following_was_present =
                            program.0.get(cursor.next + 1).is_some_and(|name| {
                                controls(s)
                                    .any(|e| e.enabled && e.title.trim().to_lowercase() == *name)
                            });
                        cursor.pending = true;
                        self.remember_path(&cursor);
                        #[cfg(feature = "desktop-check")]
                        eprintln!(
                            "SEQUENCE dispatch={} scene={} age_ms={}",
                            cursor.next,
                            scene.number,
                            scene.ready.elapsed().as_millis()
                        );
                        // Same risk, focus, confirmation and last-millisecond
                        // hit testing as a normal model proposal.
                        let origin = self.controller.lock().source();
                        let before = self.feed.started();
                        match self
                            .execute_invocation(&action, g, &bytes, None, context, settings)
                            .await
                        {
                            Ok((_, _, changed, _)) => {
                                if !changed {
                                    cursor.pending = false;
                                    self.active_task.lock().path = None;
                                    desktop.applied();
                                    return Ok(false);
                                }
                                stale = 0;
                            }
                            Err(e) if e.is::<doudive_macos_sys::input::StaleClick>() => {
                                cursor.pending = false;
                                self.remember_path(&cursor);
                                if self.interrupt.input_idle(true)
                                    && !self.interrupt.changed_since(scene.began)
                                {
                                    stale += 1;
                                    if stale > 3 {
                                        return Err(continuity::Attention(format!(
                                            "「{}」位置仍在变化，请核对目标",
                                            program.0[cursor.next]
                                        ))
                                        .into());
                                    }
                                }
                                self.wait_for_input(true).await?;
                            }
                            Err(e) if before == self.feed.started() => {
                                cursor.pending = false;
                                self.remember_path(&cursor);
                                return Err(e);
                            }
                            Err(_) => {
                                self.check()?;
                                // The dispatch may already have landed. Stay
                                // in receipt-only mode even across a resume.
                                pending_origin = Some(origin);
                                bridge::append_log("按下结果待核实，回读下一步，不重发点击");
                            }
                        }
                        clock.0 = Instant::now();
                        desktop.applied();
                    }
                }
            }
            let yielded = self.interrupt.changed_since(clock.0)
                || !self.interrupt.input_idle(true)
                || self.watch.away()
                || self.frames.latest().is_none();
            let elapsed = clock.elapsed(Instant::now(), yielded);
            if elapsed >= Duration::from_secs(12) {
                self.remember_path(&cursor);
                let label = program.0.get(cursor.next).map_or("控件", String::as_str);
                let why = if cursor.pending {
                    format!("「{label}」未收到可核对的结果，未重复点击")
                } else {
                    format!("仍未找到「{label}」，请确认控件位置")
                };
                return Err(continuity::Attention(format!(
                    "已核实 {}/{} 项。{why}",
                    cursor.next,
                    program.0.len()
                ))
                .into());
            }
            // Continue to wake immediately on a real update. Back off
            // only the fresh AX walks on a quiet screen.
            let delay = if elapsed > Duration::from_secs(6) {
                560
            } else if elapsed > Duration::from_millis(3300) {
                320
            } else if complete {
                145
            } else {
                70
            };
            scene = desktop
                .on_change(Duration::from_millis(delay), !complete)
                .await?;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_extended_handoff_does_not_exhaust_the_readback_clock() {
        let t = Instant::now();
        let mut clock = StepClock(t);
        assert_eq!(
            clock.elapsed(t + Duration::from_secs(2), false),
            Duration::from_secs(2)
        );
        assert_eq!(
            clock.elapsed(t + Duration::from_secs(90), true),
            Duration::ZERO
        );
        assert_eq!(
            clock.elapsed(t + Duration::from_secs(91), false),
            Duration::from_secs(1)
        );
        assert_eq!(
            clock.elapsed(t + Duration::from_secs(103), false),
            Duration::from_secs(13)
        );
    }

    #[test]
    fn the_offline_practice_targets_need_a_unique_control_after_relocation() {
        use forms::tests::{control, view};
        let program = Sequence::read(
            "请依次点击「准备材料」、「核对清单」、「生成预览」。",
            &Settings::default(),
        )
        .unwrap();
        assert_eq!(program.0, ["准备材料", "核对清单", "生成预览"]);
        let mut s = view(vec![
            control("AXButton", "准备材料", 100, 90),
            control("AXButton", "准备材料", 350, 250),
        ]);
        // A namesake in the browser toolbar is outside the page.
        assert_eq!(unique(&s, &program.0[0]).unwrap().unwrap().cx, 350);
        s.elements[0] = control("AXButton", "准备材料", 100, 190);
        assert!(unique(&s, &program.0[0])
            .unwrap_err()
            .is::<continuity::Ambiguous>());
        s.elements.swap_remove(0);
        assert_eq!(unique(&s, &program.0[0]).unwrap().unwrap().cx, 350);
    }

    #[test]
    fn screen_labels_are_a_set_not_a_hint() {
        use forms::tests::{control, view};
        let mut v = view(vec![
            control("AXButton", "工具箱", 350, 250),
            control("AXButton", "档案夹", 220, 250),
            control("AXTextField", "不应发送", 220, 180),
        ]);
        assert!(glossary(&v).is_empty());
        v.elements.push(control("AXButton", "我的相册", 550, 250));
        let a = glossary(&v);
        assert_eq!(a.len(), 3);
        assert!(!a.contains(&"不应发送".to_string()));
        v.elements.reverse();
        assert_eq!(a, glossary(&v));
        v.elements.push(control("AXButton", "删除并付款", 300, 500));
        assert!(glossary(&v).is_empty());
        v.elements.pop();
        v.elements[0].occluded = true;
        assert!(glossary(&v).is_empty());
    }
    #[test]
    fn mixed_up_button_needs_an_independent_exact_recording() {
        use forms::tests::{control, view};
        let prefs = Settings::default();
        let p = Sequence::read("点击入口，再点击档案家，再点击工作室", &prefs).unwrap();
        let mut s = view(vec![control("AXButton", "档案夹", 410, 330)]);
        let end = p.0.last().unwrap();
        let correct = format!("点击入口，再点击档案夹，再点击{end}");
        assert_eq!(
            p.verified_step(1, &correct, &prefs, &s).as_deref(),
            Some("档案夹")
        );
        for wrong in [
            format!("点击入口，再点击档案家，再点击{end}"),
            format!("点击入口，再点击档案架，再点击{end}"),
            format!("点击入口，再点击档案夹，再点击{end}，再点击首页"),
            format!("点击起点，再点击档案夹，再点击{end}"),
            "点击入口，再点击档案夹，再点击开始".to_string(),
        ] {
            assert!(p.verified_step(1, &wrong, &prefs, &s).is_none());
        }
        for extra in ["档案夹", "档案家"] {
            s.elements.push(control("AXButton", extra, 330, 300));
            assert!(p.verified_step(1, &correct, &prefs, &s).is_none());
            s.elements.pop();
        }
        s.incomplete = true;
        assert!(p.verified_step(1, &correct, &prefs, &s).is_none());
        s.incomplete = false;
        s.elements[0].occluded = true;
        assert!(p.verified_step(1, &correct, &prefs, &s).is_none());
        s.elements[0] = control("AXLink", "档案夹", 360, 310);
        assert!(p.verified_step(1, &correct, &prefs, &s).is_none());
    }
    #[test]
    fn homophones_are_never_future_targets() {
        use forms::tests::{control, view};
        let prefs = Settings::default();
        let plane =
            Sequence::read("点击我的资料，再点击展示厅，再点击图册，再点击访问", &prefs).unwrap();
        let page = view(vec![control("AXButton", "访问记录", 165, 300)]);
        let get = |s| plane.verified_tail(s, &prefs, &page);
        assert!(get("点击我的资料，再点击展示听，再点击图册，再点击访问记录").is_some());
        for wrong in [
            "点击我的资料，再点击展示庭，再点击图册，再点击访问记录",
            "点击我的滋料，再点击展示厅，再点击图册，再点击访问记录",
            "点击我的资料，再点击展示厅，再点击图测，再点击访问记录",
            "点击我的资料，再点击展示厅，再点击图册，再点击访问纪录",
            "点击我的资料，再点击展示听，再点击图册，再点击访问记",
            "点击我的资料，再点击展示厅，再点击访问记录",
        ] {
            assert!(get(wrong).is_none(), "{wrong}");
        }
        let labels = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let original = labels(&["首页", "档案夹", "艺术馆", "目录"]);
        assert!(same_completed_steps(
            &original,
            &labels(&["首页", "档案家", "艺术馆", "目录"])
        ));
        assert!(!same_completed_steps(
            &original,
            &labels(&["首页", "档案家", "艺术管", "目录"])
        ));
    }
    #[test]
    fn voice_cannot_change_steps_or_invent_a_new_action() {
        use forms::tests::{control, view};
        let prefs = Settings::default();
        let p = Sequence::read("请点击项目，再点击切换", &prefs).unwrap();
        let one = control("AXButton", "切换视图", 165, 300);
        let mut page = view(vec![one.clone()]);
        let valid = "请点击项目，再点击切换视图。";
        assert_eq!(
            p.verified_tail(valid, &prefs, &page).as_deref(),
            Some("切换视图")
        );
        for bad in [
            "请点击选项，再点击切换视图",
            "请点击项目，再点击切换模式",
            "点击项目，点切换视图，再点首页",
            "点击项目，再点切换视图然后付款",
            "点击项目，不要点击切换视图",
            "点击项目，再点击切换",
        ] {
            assert!(p.verified_tail(bad, &prefs, &page).is_none(), "{bad}");
        }
        page.elements
            .push(control("AXButton", "切换任务", 215, 350));
        assert_eq!(
            p.verified_tail(valid, &prefs, &page).as_deref(),
            Some("切换视图")
        );
        for other in ["切换视图", "切换"] {
            page.elements = vec![one.clone(), control("AXButton", other, 215, 350)];
            assert!(p.verified_tail(valid, &prefs, &page).is_none());
        }
    }
    #[test]
    fn whole_positive_click_request_only() {
        let prefs = Settings::default();
        let read = |s| Sequence::read(s, &prefs).map(|v| v.0);
        for (input, n) in [
            ("请依次点击「一楼」、「展览」、「欧洲展厅」。", 3),
            ("请先点击春季特刊，再点击目录，最后点附录。", 3),
            ("点击船舶然后点击航线再点详情", 3),
            ("Click Piano, then click Viola, then click Song library.", 3),
            ("Please click Packages and then click Local results.", 2),
        ] {
            assert_eq!(read(input).unwrap_or_default().len(), n, "{input}");
        }
        for s in [
            "点击消息",
            "不要点击黄色，再点击蓝色",
            "依次点关系、编辑、删除",
            "先点击日期，再点日期",
            "请依次点“活动”、“照片”，其他不要动",
            "在输入框写点击表头，再点击编辑",
            "先点黑色，然后输入文字",
            "先点一楼，如果有货再点订单",
            "click preview, then click Submit",
            "don't click team, then click send",
            "click agenda, then click stage unless closed",
            "Click Here, then click checkout.",
            "点标出的那个按钮",
            "点开主页，点新闻？",
            "Click orders, then click archive. Stop if pending.",
        ] {
            assert!(read(s).is_none(), "{s}")
        }
        let mut restricted = prefs.clone();
        restricted.custom_instructions = "每次操作都要问我".into();
        assert!(Sequence::read("依次点击首页、工具", &restricted).is_none());
        restricted = prefs;
        restricted.operating_mode = OperatingMode::Guide;
        assert!(Sequence::read("先点新闻，再点本地", &restricted).is_none());
    }
}
