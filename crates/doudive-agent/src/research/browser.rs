//! Browser identity belongs to the user. A proposed app name by itself is
//! not a reason to launch that application or fall back to screen guessing.
use super::*;

fn command(text: &str) -> &str {
    let text = text.trim_start().trim_start_matches('请');
    let text = text.strip_prefix("帮我").unwrap_or(text);
    text.strip_prefix('先').unwrap_or(text).trim_start()
}

fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '，' | ',' | '。' | '、')
}

// Match only an explicitly named browser at the start of a request.
// Keep the exact prefix and remainder for independent audio comparison.
fn opening(text: &str) -> Option<(&str, &str, &str)> {
    let cmd = command(text);
    let rest = ["打开", "启动", "使用", "用"]
        .iter()
        .find_map(|verb| cmd.strip_prefix(verb))?
        .trim_start();
    let prefix = &text[..text.len() - rest.len()];
    for (name, aliases) in BROWSERS {
        for candidate in std::iter::once(name).chain(aliases.iter()) {
            let Some((app, tail)) = rest.split_at_checked(candidate.len()) else {
                continue;
            };
            if app.eq_ignore_ascii_case(candidate)
                && !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            {
                return Some((prefix, app, tail));
            }
        }
    }
    None
}

// Keep the browser name out of site extraction. In particular a space
// inside "Google Chrome" is not a separator between two sources.
pub(in crate::orchestrator) fn after_browser_prefix(text: &str) -> Option<&str> {
    opening(text).map(|(_, _, tail)| tail)
}

/// Allow a breath after the app name, even while ASR still says just
/// "打开". This is a timing hint and cannot authorize an app launch.
pub(in crate::orchestrator) fn browser_lead(text: &str) -> bool {
    let cmd = command(text).trim_end_matches(separator);
    if matches!(cmd, "打开" | "启动" | "用" | "使用") {
        return true;
    }
    opening(cmd).is_some_and(|(_, _, rest)| {
        matches!(
            rest.trim_start_matches("浏览器").trim_matches(separator),
            "" | "然" | "然后" | "接着" | "再" | "然后打开" | "再打开" | "打开"
        )
    })
}

// Unlike the pause hint, a recoverable first clause needs the complete
// name. A bare verb or a partial app name is never evidence of a target.
pub(in crate::orchestrator) fn browser_launch(text: &str) -> Option<&str> {
    // The first ID sometimes ends on the first syllable of "然后".
    // The independent review still has to contain the app and entire
    // site request. No other trailing words can be discarded.
    let text = text.trim_end_matches(separator);
    let head = text
        .strip_suffix("然后")
        .or_else(|| text.strip_suffix('然'))
        .unwrap_or(text)
        .trim_end_matches(separator);
    let (_, _, rest) = opening(head)?;
    matches!(rest.trim(), "" | "浏览器").then_some(head)
}

pub(super) fn after_launch(text: &str) -> Option<&str> {
    let (_, _, rest) = opening(text)?;
    let rest = rest
        .trim_start_matches("浏览器")
        .trim_start_matches(separator);
    let rest = ["然后再", "然后", "接着", "再"]
        .iter()
        .find_map(|link| rest.strip_prefix(link))
        .unwrap_or(rest)
        .trim_start_matches(separator);
    ["打开", "访问", "进入"]
        .iter()
        .any(|v| rest.starts_with(v))
        .then_some(rest)
}

// "打开 <brand> 官方，看看…" is an abbreviated site request only in
// a browser context. "官方账号", "官方客户端" etc. are different targets.
pub(in crate::orchestrator) fn spoken_site(text: &str) -> bool {
    after_launch(text).is_some_and(site_clause)
}

pub(in crate::orchestrator) fn site_clause(tail: &str) -> bool {
    let Some((brand, action)) = tail.strip_prefix("打开").and_then(|s| s.split_once("官方"))
    else {
        return false;
    };
    let brand = brand.trim_matches(separator);
    let action = action.trim_start_matches(separator);
    (2..=30).contains(&brand.chars().count())
        && brand
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '-')
        && ["看看", "看一下", "查一下", "查查"]
            .iter()
            .any(|verb| action.starts_with(verb))
}

pub(in crate::orchestrator) fn same_spoken_browser(a: &str, b: &str) -> bool {
    let Some(((head, name, rest), (other, checked, tail))) = opening(a).zip(opening(b)) else {
        return false;
    };
    head == other && name.eq_ignore_ascii_case(checked) && rest == tail
}

/// Dictation often changes the spaces around Latin app names. Only fold
/// those boundaries. Keep the rest of the request intact for repeat checks.
pub(super) fn normalize_name(text: &str) -> String {
    let mut result = text.to_owned();
    for browser in [
        "safari",
        "chrome",
        "firefox",
        "edge",
        "brave",
        "arc browser",
    ] {
        let lower = result.to_ascii_lowercase();
        let Some((left, right)) = lower.split_once(browser) else {
            continue;
        };
        let (a, b) = (&result[..left.len()], &result[result.len() - right.len()..]);
        if a.ends_with(|c: char| c.is_ascii_alphanumeric())
            || b.starts_with(|c: char| c.is_ascii_alphanumeric())
        {
            continue;
        }
        let left = if a.trim_end().ends_with(|c: char| !c.is_ascii()) {
            a.trim_end()
        } else {
            a
        };
        let right = if b.trim_start().starts_with(|c: char| !c.is_ascii()) {
            b.trim_start()
        } else {
            b
        };
        result = format!("{left}{browser}{right}");
    }
    result
}

/// Browser aliases are whole names, never a substring of a product or
/// another Latin word (e.g. "knowledge" does not request Edge).
pub(super) fn names_app(goal: &str, alias: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    goal.match_indices(alias).any(|(i, _)| {
        let before = &goal[..i];
        let after = &goal[i + alias.len()..];
        !(alias.starts_with(part) && before.ends_with(part)
            || alias.ends_with(part) && after.starts_with(part))
    })
}

/// The application chosen by LaunchServices has to match the explicit
/// browser. An unqualified request remains free to use the system default.
pub(in crate::orchestrator) fn correct_app(requested: Option<&str>, bundle: Option<&str>) -> bool {
    let Some(name) = requested else { return true };
    browser_id(name)
        .zip(bundle)
        .is_some_and(|(expected, id)| id.eq_ignore_ascii_case(expected))
}
pub(in crate::orchestrator) fn browser_id(name: &str) -> Option<&'static str> {
    Some(match name {
        "Safari" => "com.apple.Safari",
        "Google Chrome" => "com.google.Chrome",
        "Microsoft Edge" => "com.microsoft.edgemac",
        "Firefox" => "org.mozilla.firefox",
        "Brave Browser" => "com.brave.Browser",
        "Arc" => "company.thebrowser.Browser",
        _ => return None,
    })
}

fn slot(s: &str) -> Option<(&str, &str)> {
    let sentence = s.strip_prefix('请').unwrap_or(s);
    let sentence = sentence.strip_prefix("帮我").unwrap_or(sentence);
    let sentence = sentence
        .strip_prefix("使用")
        .or_else(|| sentence.strip_prefix('用'))?;
    let (name, end) = sentence.split_once("打开")?;
    let name = name.strip_suffix("浏览器").unwrap_or(name);
    ((2..=16).contains(&name.chars().count())
        && name.chars().all(char::is_alphanumeric)
        && !name.contains(['别', '勿', '不', '或', '换', '再', '和', '与', '也'])
        && end.chars().count() >= 6)
        .then_some((name, end))
}
// An omitted name (including “我的浏览器”) means the system default.
// Never silently turn an unknown or misspelled explicit name into it.
pub(in crate::orchestrator) fn public_browser(goal: &str) -> Option<Option<String>> {
    let selected = requested_browser(goal, "")?;
    if selected.is_none() && !default_browser(goal) {
        return None;
    }
    Some(selected)
}

fn default_browser(goal: &str) -> bool {
    let compact = goal.split_whitespace().collect::<String>();
    slot(&compact).is_none_or(|(name, _)| {
        matches!(
            name,
            "默认" | "系统默认" | "我的" | "我的默认" | "我的系统默认"
        )
    })
}

fn corroborated(original: &str, heard: &str, proposed: &str) -> Option<String> {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| !(c.is_whitespace() || "。，！".contains(*c)))
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let a = clean(original);
    let b = clean(heard);
    let (from, prior) = slot(&a)?;
    let (name, rest) = slot(&b)?;
    if prior != rest || !focus::plain_request(heard) || !grounding::public_request(heard) {
        return None;
    }
    let target = requested_browser(&format!("用{name}打开"), "")??;
    let named = requested_browser(&format!("用{proposed}打开"), "")??;
    if named != target || requested_browser(&format!("用{from}打开"), "") != Some(None) {
        return None;
    }
    // One dropped Latin letter requires the original PCM and the public
    // plan to agree on the same explicitly dictated name. No fuzzy
    // substitutions in the site, query, identifier or an existing name.
    let shortened = |long: &str, short: &str| {
        long.is_ascii()
            && long.len() == short.len() + 1
            && long
                .char_indices()
                .any(|(i, _)| long[..i] == short[..i] && long[i + 1..] == short[i..])
    };
    (name.len() >= 5
        && name.is_ascii()
        && from.is_ascii()
        && (from == name || shortened(name, from) || shortened(from, name)))
    .then_some(target)
}

impl Execution {
    pub(super) async fn choose_browser(
        &self,
        goal: &str,
        proposed: &str,
        voice: Option<&(Vec<i16>, u64)>,
        settings: &Settings,
    ) -> Result<Option<String>> {
        const UNKNOWN: &str = "没有听清指定的浏览器，未打开网页";
        if let Some(name) = requested_browser(goal, proposed) {
            // A partially recognized app name must not implicitly
            // select the default browser.
            if name.is_none() {
                ensure!(default_browser(goal), UNKNOWN);
            }
            return Ok(name);
        }
        #[cfg(feature = "desktop-check")]
        if self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|p| p.join("research").is_file())
        {
            eprintln!(
                "SYNTHETIC browser review={:?}",
                goal.chars().take(90).collect::<String>()
            );
        }
        let (samples, _) = voice
            .filter(|(p, ms)| {
                (600..=20000).contains(ms)
                    && !p.is_empty()
                    && p.len() <= 16_000 * 21
                    && !settings.require_wake_word
                    && !proposed.is_empty()
            })
            .context(UNKNOWN)?;
        let pcm = samples.clone();
        let client = self.ark.read().clone();
        let review = voice_review::listen(&client, settings, pcm, || self.check().is_ok()).await;
        self.check()?;
        let review = review.context(UNKNOWN)?;
        if focus::private_call(&review) {
            bridge::request_stop();
            anyhow::bail!("麦克风已关");
        }
        Ok(Some(
            corroborated(goal, &review, proposed).context(UNKNOWN)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_after_explicit_browser_launch_can_belong_to_the_site_request() {
        for prefix in [
            "打开",
            "请打开 Safari。",
            "用 Chrome，",
            "启动火狐浏览器然后",
            "先打开 Edge 再打开",
        ] {
            assert!(browser_lead(prefix), "{prefix}");
        }
        for text in [
            "打开 Safari2",
            "不要打开 Safari",
            "打开日历",
            "用 Chrome 打开官网",
        ] {
            assert!(!browser_lead(text), "{text}");
        }
        assert!(grounding::public_request(
            "打开 Safari，然后打开火山引擎官方看看发布了什么新模型"
        ));
        assert!(spoken_site(
            "帮我用 Chrome 打开星辰科技官方，看一下最近更新"
        ));
        for text in [
            "不要打开 Safari，然后打开火山引擎官方看看发布了什么新模型",
            "打开火山引擎官方看看发布了什么新模型",
            "打开 Safari，打开火山引擎官方账号看看发布了什么新模型",
            "打开 Safari，打开火山引擎官方客户端看看发布了什么新模型",
            "打开 Safari，打开我的公司官方看看发布了什么新模型",
            "打开 Safari，打开火山引擎官方看看我的订单",
        ] {
            assert!(!grounding::public_request(text), "{text}");
        }
    }

    #[test]
    fn respect_app_identity_after_system_open() {
        assert!(correct_app(Some("Safari"), Some("com.apple.Safari")));
        assert!(!correct_app(
            Some("Safari"),
            Some("com.apple.SafariTechnologyPreview")
        ));
        assert!(!correct_app(
            Some("Google Chrome"),
            Some("com.apple.Safari")
        ));
        assert!(!correct_app(Some("Firefox"), None));
        assert!(correct_app(None, Some("org.mozilla.firefox")));
    }

    #[test]
    fn latin_aliases_have_word_boundaries() {
        for name in [
            "knowledge",
            "edged",
            "chromebook",
            "bravery",
            "safari2",
            "foo_safari",
        ] {
            assert_eq!(
                requested_browser(&format!("在{name}官网找文档"), ""),
                Some(None),
                "{name}"
            );
        }
        assert_eq!(
            requested_browser("请用 EDGE 打开厂商官网", "")
                .flatten()
                .as_deref(),
            Some("Microsoft Edge")
        );
        assert_eq!(
            requested_browser("用知识库 Knowledge 和 Chrome 打开文件", "")
                .flatten()
                .as_deref(),
            Some("Google Chrome")
        );
    }

    #[test]
    fn only_reconcile_one_dropped_letter_confirmed_in_audio() {
        let original = "请用 Safri 打开新蓝官网，看看最近发布了什么新产品";
        let checked = "请用Safari打开新蓝官网看看最近发布了什么新产品";
        assert_eq!(
            corroborated(original, checked, "Safari").as_deref(),
            Some("Safari")
        );
        assert_eq!(
            normalize_name("请用 SAFARI 打开官网"),
            normalize_name("请用Safari打开官网")
        );
        assert_ne!(
            normalize_name("请用 Safari 打开 A B"),
            normalize_name("请用Safari打开 AB")
        );
        for other in ["Chrome", "", "默认"] {
            assert!(corroborated(original, checked, other).is_none());
        }
        for word in [
            "不",
            "Firefox",
            "Chrome",
            "Safe",
            "Arc",
            "Siri",
            "Safar或",
            "另一个浏览器",
        ] {
            assert!(corroborated(&original.replace("Safri", word), checked, "safari").is_none());
        }
        assert!(corroborated(original, &checked.replace("新蓝", "新兰"), "safari").is_none());
    }
}
