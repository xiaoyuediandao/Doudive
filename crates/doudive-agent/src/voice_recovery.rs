//! An interrupted output stream is not an input grant. At most one
//! untouched, previously admitted request can be checked against the
//! original audio. A new speaker, screen, task or recording revokes it.
use super::*;

pub(super) enum Cause {
    Early,
    Interrupted,
    Unanswered,
    SplitLaunch(String),
}

struct Checked {
    surface: focus::Surface,
    stamp: focus::Stamp,
    heard: Option<String>,
    same_transfer: Option<forms::verbatim::Transfer>,
    failure: Option<&'static str>,
    original: String,
    cause: Cause,
    review_ms: u128,
    prefetch: Option<desktop::Prime>,
}

#[derive(Default)]
pub(super) struct Recovery {
    window: Option<focus::Surface>,
    pending: tokio::task::JoinSet<Checked>,
    late: Option<String>,
    revision: Option<tokio::sync::watch::Sender<Option<String>>>,
}

pub(super) fn eligible(text: &str, settings: &Settings) -> bool {
    reviewable(text, settings, false)
}

// A missing response is weaker evidence than an admitted response that
// was interrupted. Only a read-only request to view a public release list
// may be rechecked in that case. All normal review checks still apply.
pub(super) fn public_lookup(text: &str) -> bool {
    focus::plain_request(text)
        && grounding::public_request(text)
        && !grounding::entry_requested(text)
        && research::viewing_releases(text)
}

fn reviewable(text: &str, settings: &Settings, premature: bool) -> bool {
    if settings.require_wake_word
        || settings.operating_mode != OperatingMode::Live
        || settings.capture_strategy == CaptureStrategy::ImageOnly
        || !settings.enable_ax_tree
        || !((if premature { 4 } else { 6 })..=180).contains(&text.chars().count())
        || unfinished_clause(text)
        || grounding::wants_reply(text)
        || crate::safety::ask_each(text)
        || focus::private_call(text)
    {
        return false;
    }
    // Never recover relative pointing or transactions. A short command
    // can only be reconsidered if no output was ever admitted, the
    // remote turn ended inside local speech, and a fresh audio review
    // independently agrees. It must get a new screen and planner.
    let words = text.to_ascii_lowercase();
    if [
        "这里",
        "那里",
        "这个位置",
        "当前光标",
        "鼠标",
        "提交",
        "发送",
        "购买",
        "删除",
        "付款",
        "支付",
        "下单",
        "授权",
        "登录",
        "confirm",
        "send",
        "submit",
        "delete",
        "purchase",
        "payment",
        "here",
        "pointer",
        "cursor",
    ]
    .iter()
    .any(|w| words.contains(w))
    {
        return false;
    }
    (premature && brief_pointer_caption(text))
        || grounding::needs_observation(text)
        || forms::verbatim::wanted(text)
        || sequence::Sequence::read(text, settings).is_some()
        || document::requested(text)
}

// Never fuzzy-match names, digits, polarity, decimals or command order.
// The recovered text cannot introduce new words, tool calls or targets.
fn review_failure(kind: &str) -> &'static str {
    match kind {
        "timeout" => "语音复核超时，未操作，请再说一次",
        "connect" | "transport" | "http" => "语音复核服务暂不可用，未操作",
        _ => "未能核对完整语音，请重新说一遍",
    }
}

fn normalized(s: &str) -> String {
    s.trim()
        .trim_end_matches(['。', '！', '!', '.'])
        .chars()
        .filter(|c| !matches!(c, '，' | ',' | '。' | '、' | '；' | ';') && !c.is_whitespace())
        .collect()
}

fn agrees(a: &str, b: &str) -> bool {
    let (left, right) = (normalized(a), normalized(b));
    !left.is_empty()
        && (left == right
            || grounding::public_request(a)
                && grounding::public_request(b)
                && research::same_spoken_browser(&left, &right))
}

// Seed can return two question IDs for a single VAD recording, omitting
// "然后" at the boundary. Only the independent reading of the whole PCM
// may supply a goal. Both original clauses must be present, in order.
fn verifies_launch(launch: &str, tail: &str, heard: &str) -> bool {
    let Some(launch) = research::browser_launch(launch) else {
        return false;
    };
    if !public_lookup(heard) {
        return false;
    }
    let (head, rest, full) = (normalized(launch), normalized(tail), normalized(heard));
    let Some((app, site)) = full.split_at_checked(head.len()) else {
        return false;
    };
    app.eq_ignore_ascii_case(&head)
        && (site == rest || site.strip_prefix("然后") == Some(rest.as_str()))
        && public_lookup(&format!("{launch}{tail}"))
}

// An interruption has a special failure mode: the interim transcript
// may disagree about a *measure word*. Never accept two fuzzy captions.
// The two audio models must agree exactly on the whole request, which
// must already have the identical transfer on screen either way.
#[derive(Debug)]
struct Scope<'a> {
    alternate: &'a str,
    name: &'a str,
}
const QUALIFIERS: [&str; 7] = ["整段", "整条", "全文", "完整", "全部", "全段", "整篇"];
fn may_need_scope_check(text: &str) -> bool {
    if !(20..=150).contains(&text.chars().count())
        || !forms::verbatim::wanted(text)
        || !focus::plain_request(text)
    {
        return false;
    }
    // Only a suspicious two-syllable modifier in a spoken list warrants
    // sending a second blind audio request. No labels are guessed here.
    text.split(['和', '与', '及', '跟', '、'])
        .skip(1)
        .take(8)
        .any(|phrase| {
            let start: String = phrase.chars().take(2).collect();
            start.chars().count() == 2
                && !QUALIFIERS.contains(&start.as_str())
                && QUALIFIERS
                    .iter()
                    .any(|word| bridge::may_review_qualifier(&start, word))
        })
}
fn entire_text<'a>(original: &'a str, check: &'a str) -> Option<Scope<'a>> {
    if !(20..=150).contains(&original.chars().count())
        || !forms::verbatim::wanted(original)
        || !forms::verbatim::wanted(check)
        || !focus::plain_request(original)
        || !focus::plain_request(check)
    {
        return None;
    }
    for word in QUALIFIERS {
        let Some((prior, rest)) = check.split_once(word) else {
            continue;
        };
        if check.matches(word).count() != 1 || !prior.ends_with(['和', '与', '及', '跟', '、'])
        {
            continue;
        }
        let Some(label) = ["逐字复制", "完整复制", "原样复制", "一字不改地复制"]
            .iter()
            .find_map(|w| rest.split_once(w).map(|p| p.0))
        else {
            continue;
        };
        if !(2..=18).contains(&label.chars().count())
            || !label.chars().all(char::is_alphanumeric)
            || original.matches(label).count() != 1
            || check.matches(label).count() != 1
        {
            continue;
        }
        let (before, after) = original.split_once(label)?;
        let index = before.char_indices().rev().nth(1)?.0;
        let (prefix, alt) = before.split_at(index);
        if alt == word
            || alt.contains([
                '别', '不', '勿', '未', '禁', '先', '停', '无', '非', '一', '二', '三', '四', '五',
                '六', '七', '八', '九', '十',
            ])
            || !agrees(&format!("{prefix}{word}{label}{after}"), check)
            || !bridge::may_review_qualifier(alt, word)
        {
            continue;
        }
        return Some(Scope {
            alternate: alt,
            name: label,
        });
    }
    None
}

impl Recovery {
    pub fn reset(&mut self) {
        if self.running() {
            *self = Self::default()
        } else {
            self.window = None
        }
    }
    pub fn arm(&mut self, surface: Option<focus::Surface>) {
        self.reset();
        self.window = surface.filter(focus::Surface::has_window);
    }
    // A recognized partial is sometimes revised after a response was
    // interrupted. The caller matches the exact ID of the original turn.
    // Never join two revisions or fall back to an invalidated fragment.
    pub fn final_caption(&mut self, text: &str) {
        if !self.running() {
            return;
        }
        let saved = &mut self.late;
        match saved.as_ref() {
            None => *saved = Some(text.chars().take(181).collect()),
            Some(old) if old != text => *saved = Some(String::new()),
            _ => {}
        }
        if let Some(tx) = &self.revision {
            let _ = tx.send(saved.clone());
        }
    }
    pub fn running(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn start(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        stamp: focus::Stamp,
        caption: &str,
        recording: &mut Option<(Vec<i16>, u64)>,
        cause: Cause,
    ) -> bool {
        let Some(surface) = self.window.clone() else {
            return false;
        };
        if stamp.paused || stamp.occupied || rt.stamp() != stamp || rt.api_key.read().0.is_empty() {
            return false;
        }
        let settings = rt.settings.read().clone();
        let goal = match &cause {
            Cause::SplitLaunch(launch) => format!("{launch}{caption}"),
            _ => caption.to_owned(),
        };
        if !reviewable(&goal, &settings, matches!(cause, Cause::Early))
            || matches!(cause, Cause::Unanswered | Cause::SplitLaunch(_)) && !public_lookup(&goal)
        {
            return false;
        }
        let Some((samples, ms)) = recording
            .take()
            .filter(|(p, d)| (650..=20_000).contains(d) && p.len() <= 16_000 * 21 && !p.is_empty())
        else {
            return false;
        };
        self.window = None;
        let client = rt.ark.read().clone();
        // The opt-in synthetic fixture drops the final revision and
        // corrupts one qualifier only. Both cloud checks get the real PCM.
        #[cfg(feature = "desktop-check")]
        let goal = if rt.has_fixture()
            && rt.fixture_navigation.lock().as_ref().is_some_and(|p| {
                p.join("scope-loss").is_file() && p.join("synthetic-supervision").is_file()
            }) {
            eprintln!("RECOVERY simulated qualifier");
            goal.replacen("整段", "诊断", 1)
        } else {
            goal
        };
        self.late = None;
        // A late final can settle the first review or invalidate the
        // interim claim. Never wait for a second opinion on superseded text.
        let (tx, mut revision) = tokio::sync::watch::channel(None);
        self.revision = Some(tx);
        #[cfg(feature = "desktop-check")]
        let no_final = rt.has_fixture()
            && rt.fixture_navigation.lock().as_ref().is_some_and(|p| {
                p.join("scope-loss").is_file() && p.join("synthetic-supervision").is_file()
            });
        #[cfg(not(feature = "desktop-check"))]
        let no_final = false;
        let rt = rt.clone();
        self.pending.spawn(async move {
            let start = Instant::now();
            let original = surface.clone();
            let mut failure = None;
            let mut same_transfer = None;
            let review = async {
                let compact = client.accepts_compact_review(&settings);
                let encoded = tokio::task::spawn_blocking(move || {
                    if !original.current() {
                        return None;
                    }
                    Some(encode_review(samples, compact))
                })
                .await
                .ok()??;
                let qualified = matches!(cause, Cause::Interrupted)
                    && compact
                    && doudive_ark::verification::standard(&settings.custom_instructions)
                    && may_need_scope_check(&goal);
                let result = if qualified {
                    let superseded = async {
                        if no_final {
                            std::future::pending::<()>().await;
                        }
                        let _ = revision
                            .wait_for(|late| late.as_deref().is_some_and(|text| text != goal))
                            .await;
                    };
                    super::coverage::opinions(
                        &client,
                        &settings,
                        &encoded.0,
                        encoded.1.as_deref(),
                        |text| agrees(&goal, text),
                        superseded,
                    )
                    .await
                } else {
                    client
                        .review_recording(&settings, &encoded.0, encoded.1.as_deref())
                        .await
                        .map(|a| (a, None))
                };
                let (heard, second) = result
                    .inspect_err(|e| failure = Some(ResponsesClient::audio_failure(e)))
                    .ok()?;
                if !agrees(&goal, &heard)
                    && qualified
                    && eligible(&heard, &settings)
                    && rt.stamp() == stamp
                {
                    if let Some(dispute) = entire_text(&goal, &heard) {
                        if let Some(other) = second {
                            #[cfg(feature = "desktop-check")]
                            eprintln!(
                                "RECOVERY audio_agreement={} admitted={} current={}",
                                agrees(&other, &heard),
                                eligible(&other, &settings),
                                rt.stamp() == stamp
                            );
                            if agrees(&other, &heard)
                                && eligible(&other, &settings)
                                && rt.stamp() == stamp
                            {
                                let alt = dispute.alternate.to_owned();
                                let label = dispute.name.to_owned();
                                let pair = (goal.clone(), heard.clone());
                                let surface = surface.clone();
                                let g = rt.display_geom();
                                same_transfer = tokio::task::spawn_blocking(move || {
                                    if !surface.current() {
                                        return None;
                                    }
                                    let _pass = bridge::PillPassThrough::acquire();
                                    let (pid, name) = bridge::frontmost_app_info()?;
                                    let ax = AxEngine::new();
                                    let s = ax.capture_frontmost_with_hint(
                                        Some(pid),
                                        Some(&name),
                                        g,
                                        168,
                                    );
                                    if !surface.identifies(s.app_pid) {
                                        return None;
                                    }
                                    forms::verbatim::same_transfer(
                                        &s, &pair.0, &pair.1, &alt, &label, g, &ax,
                                    )
                                    .filter(|_| surface.current())
                                })
                                .await
                                .ok()
                                .flatten();
                            }
                        }
                        #[cfg(feature = "desktop-check")]
                        eprintln!("RECOVERY scope_confirmed={}", same_transfer.is_some());
                    }
                }
                Some(heard)
            };
            let (heard, prefetch) = desktop::Prime::during(&rt, &surface, stamp, ms, review).await;
            Checked {
                surface,
                stamp,
                heard,
                same_transfer,
                failure,
                original: goal,
                cause,
                review_ms: start.elapsed().as_millis(),
                prefetch,
            }
        });
        true
    }
    // Called on the audio clock. No socket round trip, encoding, AX or
    // inference is allowed to block that clock.
    pub fn poll(&mut self, rt: &Arc<DoudiveRuntime>, active: &Arc<AtomicBool>) {
        let Some(joined) = self.pending.try_join_next() else {
            return;
        };
        let Ok(Checked {
            surface,
            stamp,
            heard,
            same_transfer,
            failure,
            original,
            cause,
            review_ms,
            prefetch,
        }) = joined
        else {
            rt.idle_if_free();
            return;
        };
        self.revision.take();
        if !active.load(Ordering::Acquire) || stamp != rt.stamp() {
            return;
        }
        // Resolve revisions on the receiving side, after the review has
        // finished. An intervening final caption must never be ignored
        // just because the background task finished first.
        #[cfg(feature = "desktop-check")]
        if self.late.is_some() {
            eprintln!("RECOVERY late final");
        }
        #[cfg(feature = "desktop-check")]
        if rt.has_fixture()
            && rt.fixture_navigation.lock().as_ref().is_some_and(|p| {
                p.join("scope-loss").is_file() && p.join("synthetic-supervision").is_file()
            })
        {
            self.late = None;
        }
        let confirmed =
            same_transfer.is_some() && self.late.as_deref().is_none_or(|text| text == original);
        let premature = matches!(cause, Cause::Early);
        let late = self.late.take();
        let (goal, matched) = match cause {
            Cause::SplitLaunch(head) => {
                let tail = original.strip_prefix(&head).unwrap_or_default();
                let ok = heard.as_ref().is_some_and(|text| {
                    late.as_ref()
                        .is_none_or(|revision| agrees(tail, revision) || agrees(text, revision))
                        && verifies_launch(&head, tail, text)
                });
                (heard.clone().unwrap_or_default(), ok)
            }
            Cause::Unanswered => {
                let ok = late.as_ref().is_none_or(|text| agrees(&original, text))
                    && heard.as_ref().is_some_and(|text| agrees(&original, text));
                (original, ok)
            }
            _ => {
                // Keep the original user words, numbers and control labels.
                let goal = late.unwrap_or(original);
                let ok = heard
                    .as_ref()
                    .is_some_and(|text| confirmed || agrees(&goal, text));
                (goal, ok)
            }
        };
        let ok = matched && {
            let settings = rt.settings.read();
            reviewable(&goal, &settings, premature)
                && heard
                    .as_ref()
                    .is_some_and(|text| reviewable(text, &settings, premature))
        };
        #[cfg(feature = "desktop-check")]
        {
            eprintln!(
                "RECOVERY compared left={} right={} match={matched}",
                goal.chars().count(),
                heard.as_ref().map_or(0, |v| v.chars().count())
            );
            eprintln!("RECOVERY checked={ok} ms={review_ms}");
            if !matched
                && rt.has_fixture()
                && rt
                    .fixture_navigation
                    .lock()
                    .as_ref()
                    .is_some_and(|d| d.join("synthetic-supervision").is_file())
            {
                eprintln!(
                    "SYNTHETIC review={:?} caption={:?}",
                    heard
                        .as_deref()
                        .unwrap_or("")
                        .chars()
                        .take(190)
                        .collect::<String>(),
                    goal.chars().take(190).collect::<String>()
                );
            }
        }
        tracing::debug!(
            verified = ok,
            ms = review_ms,
            "Interrupted response reviewed"
        );
        if !ok {
            rt.idle_if_free();
            if let Some(kind) = failure {
                tracing::debug!(kind, "interrupted voice review unavailable");
                #[cfg(feature = "desktop-check")]
                eprintln!("RECOVERY failure={kind}");
                rt.tip(review_failure(kind));
            } else {
                rt.tip("没听清完整指令，请再说一次");
            }
            return;
        };
        let Some(request) = rt.admit(&goal, stamp, Some(active)).map(str::to_owned) else {
            rt.idle_if_free();
            return;
        };
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("admitted");
        let started = rt.start_work(
            Origin::Voice(active, stamp),
            Some(request.clone()),
            move |mut job| async move {
                job.accept_voice_window(Some(surface.clone()), Some(&surface))
                    .await?;
                if confirmed {
                    if let Some(proof) = same_transfer {
                        job.scope = super::Scope::Transfer(Box::new(proof));
                    }
                    return job.start_caption(request, None, None).await;
                }
                job.start_caption(request, None, prefetch).await
            },
            false,
        );
        if !started {
            rt.idle_if_free()
        }
    }
}

// A failed live transport has no more question IDs. In the automatic
// fallback, obtain the whole request from the cloud before choosing the
// first tool. Keep user-selected direct video/voice sessions independent.
#[derive(Default)]
pub(in crate::orchestrator) struct Backup {
    token: Arc<AtomicBool>,
    window: Option<JoinHandle<Option<focus::Surface>>>,
    review: Option<JoinHandle<()>>,
}
impl Backup {
    pub fn clear(&mut self) {
        self.token.store(false, Ordering::Release);
        if let Some(t) = self.window.take() {
            t.abort()
        }
        if let Some(t) = self.review.take() {
            t.abort()
        }
    }
    pub fn begin(&mut self, rt: &Arc<DoudiveRuntime>) {
        self.clear();
        self.token = Arc::new(AtomicBool::new(true));
        let ax = rt.settings.read().enable_ax_tree;
        self.window = Some(
            rt.rt_handle
                .spawn_blocking(move || focus::Surface::capture(ax)),
        );
    }
    pub fn finish(
        &mut self,
        rt: &Arc<DoudiveRuntime>,
        stamp: focus::Stamp,
        pcm: Vec<i16>,
        ms: u64,
    ) {
        let Some(window) = self.window.take() else {
            return;
        };
        let session = self.token.clone();
        let runtime = rt.clone();
        self.review = Some(rt.rt_handle.spawn(async move {
            let rt = runtime;
            let valid = || {
                session.load(Ordering::Acquire)
                    && rt.stamp() == stamp
                    && rt.fallback_active.load(Ordering::Acquire)
            };
            if !valid() {
                return;
            }
            let settings = rt.settings.read().clone();
            let client = rt.ark.read().clone();
            let start = Instant::now();
            let mut failure = None;
            let checked = async {
                if ms > 20_000
                    || pcm.len() > 21 * 16_000
                    || settings.require_wake_word
                    || settings.capture_strategy == CaptureStrategy::ImageOnly
                {
                    return None;
                }
                let compact = client.accepts_compact_review(&settings);
                let ((wav, aac), pcm) =
                    tokio::task::spawn_blocking(move || (encode_review_ref(&pcm, compact), pcm))
                        .await
                        .ok()?;
                let surface = window.await.ok()??;
                let request = client.review_recording(&settings, &wav, aac.as_deref());
                let (text, prefetch) =
                    desktop::Prime::during(&rt, &surface, stamp, ms, request).await;
                let text = text
                    .inspect_err(|e| failure = Some(ResponsesClient::audio_failure(e)))
                    .ok()?;
                (!text.is_empty() && !unfinished_clause(&text))
                    .then_some((surface, text, prefetch, pcm))
            }
            .await;
            if !valid() {
                return;
            }
            tracing::debug!(
                verified = checked.is_some(),
                ms = start.elapsed().as_millis(),
                "Backup voice review"
            );
            let Some((surface, text, prefetch, pcm)) = checked else {
                rt.idle_if_free();
                rt.tip(review_failure(failure.unwrap_or("incomplete")));
                return;
            };
            #[cfg(feature = "desktop-check")]
            eprintln!(
                "BACKUP heard={} local_ms={ms} review_ms={}",
                text.chars().count(),
                start.elapsed().as_millis()
            );
            if rt.settings.read().require_wake_word {
                rt.idle_if_free();
                return;
            }
            // Retain the exact same focus, phone-call, wake and interruption
            // policy as a live turn. No raw voice tools can bypass admission.
            let Some(goal) = rt.admit(&text, stamp, Some(&session)).map(str::to_owned) else {
                rt.idle_if_free();
                return;
            };
            if !valid() {
                return;
            }
            // Keep the original only for a possible independent read of
            // an unrecognized intermediate step. Never persist audio.
            let voice = sequence::Sequence::read(&goal, &settings).map(|_| (pcm, ms));
            let accepted = rt.start_work(
                Origin::Voice(&session, stamp),
                Some(goal.clone()),
                move |mut job| async move {
                    job.accept_voice_window(Some(surface.clone()), Some(&surface))
                        .await?;
                    job.start_caption(goal, voice, prefetch).await
                },
                false,
            );
            if !accepted {
                rt.idle_if_free()
            }
        }));
    }
}
impl Drop for Backup {
    fn drop(&mut self) {
        self.clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_live_revision_and_no_reviving_an_interrupted_request() {
        let mut r = Recovery::default();
        r.final_caption("unclaimed");
        assert!(r.late.is_none());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        r.pending.spawn(std::future::pending());
        r.final_caption("confirmed");
        r.final_caption("confirmed");
        assert_eq!(r.late.as_deref(), Some("confirmed"));
        r.final_caption("changed");
        r.final_caption("confirmed");
        assert_eq!(r.late.as_deref(), Some(""));
        r.reset();
        assert!(!r.running() && r.late.is_none());
    }
    #[test]
    fn parallel_review_is_limited_to_disputed_words_in_a_list() {
        assert!(may_need_scope_check(
            "把报告的编号和诊断编制说明逐字复制到对应输入框，注意保留标题"
        ));
        assert!(!may_need_scope_check(
            "把报告的编号和整段编制说明逐字复制到对应输入框，注意保留标题"
        ));
        assert!(!may_need_scope_check(
            "把报告的编号和审核编制说明逐字复制到对应输入框，注意保留标题"
        ));
        assert!(!may_need_scope_check("去医院看看诊断报告"));
    }

    #[test]
    fn disagreement_cannot_reassign_a_target_or_negation() {
        let heard = "把仓库中的资产编号和整段检查记录逐字复制到右侧对应位置，保留日期。";
        let original = heard.replace("整段", "诊断");
        let scope = entire_text(&original, heard).unwrap();
        assert_eq!(scope.name, "检查记录");
        assert_eq!(scope.alternate, "诊断");
        for variant in [
            original.replace("检查记录", "检查备注"),
            original.replace("逐字复制", "不要逐字复制"),
            original.replace("诊断", "其他"),
            original.replace("保留日期", "修改日期"),
            original.replace("资产", "余额"),
            original.replace("诊断", "第二"),
        ] {
            assert!(entire_text(&variant, heard).is_none(), "{variant}")
        }
        assert!(!bridge::same_mandarin_reading("诊断", "整段"));
    }
    #[test]
    fn only_an_unclaimed_prediction_can_recover_a_short_named_command() {
        let s = Settings::default();
        assert!(reviewable("点击工具栏", &s, true));
        assert!(!reviewable("点击工具栏", &s, false));
        for request in [
            "点击这里",
            "请点击提交",
            "点击鼠标所在位置",
            "点击删除记录",
            "点击发送按钮",
        ] {
            assert!(!reviewable(request, &s, true));
        }
        let s = Settings {
            require_wake_word: true,
            ..s
        };
        assert!(!reviewable("点击工具栏", &s, true));
    }
    #[test]
    fn a_split_browser_request_requires_both_clauses_in_the_independent_audio() {
        let head = "打开 Safari。";
        let tail = "打开火山引擎官方看看发布了什么新模型";
        let full = "打开 safari，然后打开火山引擎官方看看发布了什么新模型。";
        assert!(verifies_launch(head, tail, full));
        assert!(verifies_launch("打开 Safari 然", tail, full));
        assert!(verifies_launch("打开 Safari，然后", tail, full));
        assert!(!verifies_launch("打开 Safari 不要", tail, full));
        assert!(!verifies_launch("打开", tail, full));
        assert!(!verifies_launch("打开 Chrome", tail, full));
        assert!(!verifies_launch(head, tail, tail));
        assert!(!verifies_launch(
            head,
            tail,
            &full.replace("然后", "然后不要")
        ));
        assert!(!verifies_launch(head, tail, &full.replace("引擎", "公司")));
        assert!(!verifies_launch(head, tail, &format!("{full}再点击第一条")));
        assert!(!verifies_launch(
            head,
            "打开我的订单",
            "打开 Safari 然后打开我的订单"
        ));
    }

    #[test]
    fn only_the_explicit_browser_name_can_change_case_during_a_public_lookup() {
        let original = "打开 Safari，然后打开火山引擎官方看看发布了什么新模型。";
        let replay = "打开 safari 然后打开火山引擎官方看看发布了什么新模型";
        assert!(agrees(original, replay));
        assert!(public_lookup(original) && eligible(original, &Settings::default()));
        for different in [
            "打开 Chrome，然后打开火山引擎官方看看发布了什么新模型",
            "打开 safari 然后打开其他公司官方看看发布了什么新模型",
            "打开 safari 然后不要打开火山引擎官方看看发布了什么新模型",
            "打开 safari 然后打开火山引擎官方看看发布了什么新模型？",
            "打开火山引擎官方看看发布了什么新模型",
        ] {
            assert!(!agrees(original, different), "{different}");
        }
        assert!(!agrees(
            "打开 Safari，打开 ABC 官网看看最近的更新",
            "打开 safari，打开 abc 官网看看最近的更新"
        ));
        assert!(!agrees("输入 Safari", "输入 safari"));
        for text in [
            "点击按钮",
            "打开 Safari",
            "删除所有文件",
            "打开官网看看最近发布的模型并发送",
            "打开我的订单核对价格",
        ] {
            assert!(!public_lookup(text), "{text}");
        }
    }
    #[test]
    fn exact_agreement_not_a_partial_or_changed_instruction() {
        assert!(agrees("复制原件，然后检查 2.3。", "复制原件然后检查2.3"));
        for different in [
            "复制原件",
            "复制原件然后检查2.30",
            "复制原件然后检查23",
            "复制原件然后不检查2.3",
            "复制原件然后检查2.3？",
        ] {
            assert!(!agrees("复制原件，然后检查 2.3。", different));
        }
        for command in [
            "点击这里",
            "把条目逐字复制后发送",
            "复制文本后删除原文",
            "然后",
            "完成后付款",
        ] {
            assert!(!eligible(command, &Settings::default()))
        }
        assert!(eligible(
            "把左侧的收据编号逐字复制到核对栏，然后点检查。",
            &Settings::default()
        ));
    }
}
