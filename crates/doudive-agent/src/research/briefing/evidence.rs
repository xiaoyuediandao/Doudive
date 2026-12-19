//! Public, fixed documentation endpoints only. This client has no bearer
//! token, cookie jar, redirect handling, query text, or browser state.
use super::plan::{Source, Vendor};
use anyhow::{ensure, Context, Result};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use std::time::Duration;

const MAX_PAGE: usize = 3 * 1024 * 1024;
const EXCERPT: usize = 1800;

#[derive(Debug, Clone)]
pub(in crate::orchestrator) struct Evidence {
    pub source: Source,
    pub text: String,
    pub period: String,
}

pub(in crate::orchestrator) fn public_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .user_agent(concat!("Doudive/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(7))
        .build()?)
}

pub(in crate::orchestrator) async fn fetch(
    client: &reqwest::Client,
    source: Source,
) -> Result<Evidence> {
    let target = reqwest::Url::parse(source.address)?;
    ensure!(
        target.host_str().is_some_and(|h| h
            .strip_suffix(source.vendor.site())
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with('.'))),
        "公告域名不匹配"
    );
    let mut response = client
        .get(source.address)
        .send()
        .await?
        .error_for_status()?;
    ensure!(
        response.status() == reqwest::StatusCode::OK && response.url().as_str() == source.address,
        "公告地址已变化"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|l| l <= MAX_PAGE as u64)
            && response
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .is_some_and(|v| v
                    .split(';')
                    .next()
                    .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/html"))),
        "没有收到可阅读的公告页"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(body.len() + chunk.len() <= MAX_PAGE, "公告页过大");
        body.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let page = article(std::str::from_utf8(&body)?);
        evidence(source, &page).context("未找到带日期的公告正文")
    })
    .await?
}

fn article(html: &str) -> String {
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    let mut out = String::new();
    let mut skip = Vec::new();
    for token in Tokenizer::new_with_emitter(html, emitter).flatten() {
        match token {
            Token::StartTag(t)
                if matches!(
                    t.name.as_slice(),
                    b"head"
                        | b"script"
                        | b"style"
                        | b"noscript"
                        | b"template"
                        | b"aside"
                        | b"nav"
                        | b"footer"
                        | b"form"
                        | b"textarea"
                        | b"svg"
                        | b"iframe"
                ) =>
            {
                if skip.len() > 64 {
                    break;
                }
                skip.push(t.name);
            }
            Token::EndTag(t) if skip.last() == Some(&t.name) => {
                skip.pop();
            }
            Token::String(s) if skip.is_empty() => {
                if let Ok(text) = std::str::from_utf8(&s) {
                    out.push_str(text);
                    out.push(' ');
                }
                if out.len() > 80_000 {
                    break;
                }
            }
            _ => {}
        }
    }
    out
}

// Discard headers, navigation and year-only archives. Do not infer an
// exact day from e.g. a model's numeric suffix or a monthly heading.
fn dated(text: &str) -> Option<usize> {
    for (at, _) in text.match_indices("20") {
        if at > 0 && text.as_bytes()[at - 1].is_ascii_digit() {
            continue;
        }
        let rest = &text[at..];
        let Some(year) = rest.get(..4).and_then(|y| y.parse::<u16>().ok()) else {
            continue;
        };
        if !(2020..=2099).contains(&year) {
            continue;
        }
        let month = rest[4..].trim_start_matches(['年', ' ', '-', '/', '.']);
        let Some(m) = month.get(..2).and_then(|m| m.parse::<u8>().ok()) else {
            continue;
        };
        if (1..=12).contains(&m) && !month.as_bytes().get(2).is_some_and(u8::is_ascii_digit) {
            return Some(at);
        }
    }
    None
}

/// Extract one leading dated interval. Some tables place the date
/// after the description. Never attach a later row to the first date.
fn leading(text: &str, trailing: bool) -> Option<(&str, String)> {
    let start = dated(text)?;
    let rest = &text[start..];
    let mut period = rest.get(..4)?.to_owned();
    let month = rest[4..].trim_start_matches(['年', ' ', '-', '/', '.']);
    period.push('-');
    period.push_str(month.get(..2)?);
    let tail = &month[2..];
    let day = tail.trim_start_matches(['月', ' ', '-', '/', '.']);
    let mut end = text.len() - tail.len();
    if day.len() < tail.len()
        && day
            .get(..2)
            .and_then(|s| s.parse::<u8>().ok())
            .is_some_and(|d| (1..=31).contains(&d))
        && !day.as_bytes().get(2).is_some_and(u8::is_ascii_digit)
        && (tail.starts_with(['-', '/', '.']) || day[2..].starts_with('日'))
    {
        period.push('-');
        period.push_str(&day[..2]);
        end = text.len() - day.len() + 2;
    }
    let body = if trailing && start > 0 {
        &text[..end]
    } else {
        let stop = dated(&text[end..]).map_or(text.len(), |next| end + next);
        &text[start..stop]
    };
    Some((body.trim(), period))
}

pub(in crate::orchestrator) fn evidence(source: Source, raw: &str) -> Option<Evidence> {
    let clean: String = raw.chars()
        .filter(|c| !matches!(*c,'\u{200b}'..='\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    // The last update of the documentation shell is not a release date.
    let clean = clean
        .split_once("复制 MD 格式")
        .map_or(clean.as_str(), |(_, rest)| rest);
    let body = if source.vendor == Vendor::Tencent {
        clean.split_once("动态名称").map_or(clean, |(_, tail)| tail)
    } else {
        &clean[dated(clean)?..]
    };
    if body.chars().take(55).count() < 55 {
        return None;
    }
    let (entry, period) = leading(body, source.vendor == Vendor::Tencent)?;
    let text: String = entry.chars().take(EXCERPT).collect();
    if text.chars().count() < 19
        || ![
            "发布", "升级", "上架", "新增", "支持", "更新", "模型", "API", "功能",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
    {
        return None;
    }
    Some(Evidence {
        source,
        text,
        period,
    })
}

#[cfg(test)]
mod tests {
    use super::super::plan::Topic;
    use super::*;

    #[test]
    fn keeps_exact_period_without_mixing_neighbors() {
        for (input, end, date) in [
            ("202612 新增 A1 202611 新增 B2", false, "2026-12"),
            (
                "2026 年 12 月 新增 A1 2026 年 10 月 新增 B2",
                false,
                "2026-12",
            ),
            ("2026-12-14 新增 A1 2026-12-13 新增 B2", false, "2026-12-14"),
            ("新增 A1 2026-12-14 新增 B2 2026-12-13", true, "2026-12-14"),
        ] {
            let (line, p) = leading(input, end).unwrap();
            assert_eq!(p, date);
            assert!(line.contains("A1") && !line.contains("B2"));
        }
    }

    #[test]
    fn source_is_text_only_and_requires_actual_dated_content() {
        let page = article(
            r#"<head><title>假日期</title></head><body><nav>历史</nav>
            <script>let t='<div>假的</div>'</script><style>x { color: red }</style>
            <section><b>202612</b> 模型上新&nbsp;云端支持 A &amp; B，新增多语言文字处理能力。
            这次更新还提供模型调用示例、定价说明和详细的适用范围。</section>
            <form><textarea>输入框的内容</textarea></form></body>"#,
        );
        let source = Source {
            vendor: Vendor::Volcengine,
            topic: Topic::Models,
            address: "https://example.org/",
        };
        let e = evidence(source, &page).unwrap();
        assert!(e.text.starts_with("202612 模型上新 云端支持 A & B"));
        for bad in ["历史", "输入框", "假的", "color"] {
            assert!(!page.contains(bad));
        }
        assert!(evidence(source, "2026 年 文档中心 需要登录").is_none());
        assert!(evidence(source, &article("<script>2026-12-15 模型</script>")).is_none());
        assert!(evidence(source, "20261235").is_none());
        assert!(dated("2026 年 12 月").is_some());
    }
}
