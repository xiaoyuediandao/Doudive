//! Public, fixed documentation endpoints only. This client has no bearer
//! token, cookie jar, redirect handling, query text, or browser state.
use super::plan::{Source, Topic, Vendor};
use anyhow::{ensure, Context, Result};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use std::io::Read;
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
    // Only the fixed anonymous GET is repeatable. Never carry a URL,
    // redirect or an instruction from the failed response into a retry.
    let get = || {
        client
            .get(source.address)
            .header(ACCEPT_ENCODING, "gzip")
            .send()
    };
    let response = get().await;
    let delay = doudive_ark::responses::read_backoff(&response);
    let mut response = if let Some(delay) = delay.filter(|d| *d <= Duration::from_secs(2)) {
        drop(response);
        tokio::time::sleep(delay).await;
        get().await?
    } else {
        response?
    }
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
    let encoding = response.headers().get_all(CONTENT_ENCODING);
    let mut encodings = encoding.iter();
    let gzip = match encodings.next() {
        None => false,
        Some(v) if v.as_bytes().eq_ignore_ascii_case(b"identity") => false,
        Some(v) if v.as_bytes().eq_ignore_ascii_case(b"gzip") => true,
        _ => anyhow::bail!("公告页使用了不支持的编码"),
    };
    ensure!(encodings.next().is_none(), "公告页使用了多重编码");
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(body.len() + chunk.len() <= MAX_PAGE, "公告页过大");
        body.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let page = decode(&body, gzip)?;
        evidence(source, &page).context("未找到带日期的公告正文")
    })
    .await?
}

// Some origins send gzip even without negotiation. Bound both the wire
// representation and decoded HTML, without changing other HTTP clients.
fn decode(body: &[u8], gzip: bool) -> Result<String> {
    let mut expanded = Vec::new();
    let bytes = if gzip {
        flate2::read::MultiGzDecoder::new(body)
            .take(MAX_PAGE as u64 + 1)
            .read_to_end(&mut expanded)?;
        expanded.as_slice()
    } else {
        body
    };
    ensure!(bytes.len() <= MAX_PAGE, "公告页过大");
    Ok(article(std::str::from_utf8(bytes)?))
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
        if at > 0
            && matches!(text.as_bytes()[at - 1], b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-')
        {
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

// Archive links, a page maintenance time and the actual notices may all
// contain dates. Skip empty headings, never merge adjacent intervals.
fn first_notice(source: Source, mut body: &str) -> Option<(&str, String)> {
    let trailing = source.vendor == Vendor::Tencent;
    if trailing && source.topic == Topic::Models {
        // This feed also carries non-model platform changes.
        body = &body[body.find("新增支持模型")?..];
    }
    for _ in 0..24 {
        let (entry, period) = leading(body, trailing)?;
        if entry.chars().take(19).count() == 19
            && [
                "发布", "升级", "上架", "新增", "支持", "更新", "模型", "API", "功能",
            ]
            .iter()
            .any(|phrase| entry.contains(phrase))
        {
            return Some((entry, period));
        }
        if trailing {
            return None;
        }
        body = body.split_once(entry)?.1.trim_start();
    }
    None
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
    let (entry, period) = first_notice(source, body)?;
    let text: String = entry.chars().take(EXCERPT).collect();
    Some(Evidence {
        source,
        text,
        period,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_html_has_the_same_limits_and_checks_as_plain_html() {
        use std::io::Write;
        let encode = |data: &[u8]| {
            let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            gzip.write_all(data).unwrap();
            gzip.finish().unwrap()
        };
        let plain = "<nav>导航</nav><p>新增支持模型 2026-12-14</p>".as_bytes();
        let mut zipped = encode(plain);
        let text = decode(plain, false).unwrap();
        assert!(text.contains("新增支持模型") && !text.contains("导航"));
        assert_eq!(decode(&zipped, true).unwrap(), text);
        zipped.pop();
        assert!(decode(&zipped, true).is_err());
        assert!(decode(&encode(&[0xff]), true).is_err());
        assert!(decode(&encode(&vec![b'a'; MAX_PAGE + 1]), true).is_err());
    }

    #[tokio::test]
    #[ignore = "contacts the public announcement catalog"]
    async fn live_release_documents_have_dated_evidence() {
        let http = public_client().unwrap();
        let mut tasks = tokio::task::JoinSet::new();
        for vendor in [Vendor::Volcengine, Vendor::Aliyun, Vendor::Tencent] {
            for mut source in vendor.sources(Topic::Both) {
                if source.topic == Topic::Both {
                    source.topic = Topic::Models;
                }
                let client = http.clone();
                tasks.spawn(async move {
                    let item = match fetch(&client, source).await {
                        Ok(item) => item,
                        Err(e) => {
                            eprintln!("{source:?} retry after {e:#}");
                            fetch(&client, source)
                                .await
                                .unwrap_or_else(|e| panic!("{source:?}: {e:#}"))
                        }
                    };
                    assert_eq!(item.source, source);
                    let models = source.models(&item.text);
                    if source.topic == Topic::Models {
                        assert!(!models.is_empty(), "no model row for {source:?}");
                    }
                    eprintln!(
                        "{} {} {} ({} chars, {} models)",
                        source.vendor.name(),
                        source.topic.label(),
                        item.period,
                        item.text.chars().count(),
                        models.len(),
                    );
                });
            }
        }
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
        }
    }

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
        assert!(evidence(
            source,
            "动态 模型 A-202612 新发布，支持处理图像和文本的输入。"
        )
        .is_none());
        assert!(evidence(source, "202612 202611 202610 202609 加载中").is_none());
        assert!(dated("2026 年 12 月").is_some());
    }
}
