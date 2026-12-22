//! A stream is eligible for at most one fresh connection while no response
//! headers have arrived, or for explicit transient gateway errors. Nothing
//! below this boundary sees a tool, partial SSE item, or executable action.
use anyhow::{Context, Result};
use reqwest::{RequestBuilder, Response};
use std::time::Duration;
use tokio::time::{sleep, timeout_at, Instant};

fn temporary(response: &Response) -> bool {
    matches!(response.status().as_u16(), 408 | 502 | 503 | 504)
        && !response
            .headers()
            .contains_key(reqwest::header::RETRY_AFTER)
}

fn transient(result: &reqwest::Result<Response>) -> bool {
    match result {
        Ok(resp) => temporary(resp),
        Err(e) => {
            e.is_connect()
                || e.is_timeout()
                || (e.is_request() && !e.is_builder() && e.status().is_none())
        }
    }
}

// A read-only default audio review has one spare. If the connection
// remains silent past the measured slow tail, keep the first in flight:
// an answer just beyond the threshold is still useful. No API tools,
// duplicate writes or retries after a response body are possible here.
pub(super) async fn review(
    request: RequestBuilder,
    budget: Duration,
    available: &mut bool,
) -> Result<Response> {
    let Some(spare) = available.then(|| request.try_clone()).flatten() else {
        return send(request, budget, false, available).await;
    };
    let start = Instant::now();
    let deadline = start + budget;
    let first = request.send();
    tokio::pin!(first);
    let early = timeout_at(start + budget / 2, &mut first).await;
    if let Ok(response) = early {
        if !transient(&response) {
            return response.context("语音复核连接失败");
        }
        *available = false;
        drop(response);
        sleep(Duration::from_millis(85)).await;
        return timeout_at(deadline, spare.send())
            .await
            .context("语音复核重新连接超时")?
            .context("语音复核重新连接失败");
    }
    *available = false;
    tracing::debug!("audio review still awaiting headers, using spare request");
    timeout_at(deadline, async move {
        let later = spare.send();
        tokio::pin!(later);
        tokio::select! {
            biased;
            r=&mut first=>if transient(&r){later.await}else{r},
            r=&mut later=>if transient(&r){first.await}else{r},
        }
    })
    .await
    .context("语音复核超时")?
    .context("语音复核连接不可用")
}

/// Only for repeatable reads or planning with no dispatched tool.
/// A server's Retry-After always wins over the local backoff. Callers
/// must skip an out-of-budget delay instead of shortening it.
pub fn read_backoff(result: &reqwest::Result<Response>) -> Option<Duration> {
    match result {
        Ok(r) if matches!(r.status().as_u16(), 408 | 429 | 500..=599) => {
            if let Some(value) = r.headers().get(reqwest::header::RETRY_AFTER) {
                return Some(Duration::from_secs(
                    value.to_str().ok()?.trim().parse().ok()?,
                ));
            }
            Some(Duration::from_millis(if r.status().as_u16() == 429 {
                650
            } else {
                160
            }))
        }
        Err(_) if transient(result) => Some(Duration::from_millis(155)),
        _ => None,
    }
}

pub(super) async fn send(
    request: RequestBuilder,
    budget: Duration,
    fast: bool,
    available: &mut bool,
) -> Result<Response> {
    let start = Instant::now();
    let deadline = start + budget;
    let backup = available.then(|| request.try_clone()).flatten();
    let first = if backup.is_some() {
        start
            + if fast {
                (budget / 2).min(Duration::from_millis(2400))
            } else {
                budget * 2 / 3
            }
    } else {
        deadline
    };
    let primary = request.send();
    tokio::pin!(primary);
    let result = timeout_at(first, &mut primary).await;
    // A slow first byte does not imply failure. Keep the original request
    // alive and race the one already-budgeted spare, never the SSE tools.
    if result.is_err() {
        if let Some(spare) = backup {
            *available = false;
            return timeout_at(deadline, async {
                let other = spare.send();
                tokio::pin!(other);
                tokio::select! {
                    biased;
                    r = &mut primary => if transient(&r) { other.await } else { r },
                    r = &mut other => if transient(&r) { primary.await } else { r },
                }
            })
            .await
            .context("方舟响应超时，未执行本次请求")?
            .context("连接方舟失败");
        }
    }
    let delay = result.as_ref().ok().and_then(read_backoff);
    const MIN: Duration = Duration::from_millis(250);
    if let Some((fresh, delay)) = backup.zip(delay).filter(|(_, delay)| {
        deadline.saturating_duration_since(Instant::now()) > delay.saturating_add(MIN)
    }) {
        *available = false;
        drop(result);
        tracing::warn!("retrying unanswered model request within the original budget");
        sleep(delay).await;
        return timeout_at(deadline, fresh.send())
            .await
            .context("方舟重新连接超时，未执行本次请求")?
            .context("方舟重新连接失败");
    }
    result
        .context("方舟响应超时，未执行本次请求")?
        .context("连接方舟失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn exercise(code: u16, headers: &'static str, slow: bool) -> (u16, bool) {
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/test", local.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut pending = None;
            for status in [code, 200] {
                let (mut socket, _) = local.accept().await.unwrap();
                let mut buf = [0; 2048];
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                if status == code && slow {
                    pending = Some(socket);
                    continue;
                }
                socket.write_all(format!("HTTP/1.1 {status} test\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            }
            drop(pending);
        });
        let mut available = true;
        let request = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(url)
            .body("fixture");
        let reply = send(request, Duration::from_millis(1300), true, &mut available)
            .await
            .unwrap();
        server.abort();
        (reply.status().as_u16(), available)
    }
    #[tokio::test]
    async fn audio_has_one_spare_but_never_replays_a_completed_reply() {
        for mode in [
            "late-primary",
            "silent",
            "rate-limited",
            "fast",
            "both-silent",
            "no-permission",
        ] {
            let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/clip", local.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let mut buf = [0; 2048];
                let (mut a, _) = local.accept().await.unwrap();
                assert!(a.read(&mut buf).await.unwrap() > 0);
                match mode {
                    "rate-limited" => a
                        .write_all(
                            b"HTTP/1.1 429 Slow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .unwrap(),
                    "fast" => a.write_all(reply).await.unwrap(),
                    _ => {}
                }
                let (mut b, _) = local.accept().await.unwrap();
                assert!(b.read(&mut buf).await.unwrap() > 0);
                match mode {
                    "late-primary" => a.write_all(reply).await.unwrap(),
                    "silent" => b.write_all(reply).await.unwrap(),
                    "both-silent" => {}
                    _ => panic!("unexpected spare request"),
                }
                std::future::pending::<()>().await
            });
            let req = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(url)
                .body("fixture");
            let mut spare = mode != "no-permission";
            let res = review(req, Duration::from_millis(346), &mut spare).await;
            assert!(!server.is_finished(), "{mode}");
            server.abort();
            if matches!(mode, "both-silent" | "no-permission") {
                assert!(res.is_err());
            } else {
                assert_eq!(
                    res.unwrap().status().as_u16(),
                    if mode == "rate-limited" { 429 } else { 200 }
                );
            }
            assert_eq!(spare, matches!(mode, "rate-limited" | "fast"));
        }
    }

    #[tokio::test]
    async fn fail_once_before_any_stream_can_recover() {
        assert_eq!(exercise(503, "", false).await, (200, false));
        assert_eq!(exercise(502, "", true).await, (200, false));
    }
    #[tokio::test]
    async fn rate_limits_and_gateway_errors_share_a_single_bounded_retry() {
        for code in [408, 429, 500, 599] {
            assert_eq!(exercise(code, "", false).await, (200, false));
        }
        assert_eq!(
            exercise(429, "Retry-After: 60\r\n", false).await,
            (429, true)
        );
        assert_eq!(
            exercise(429, "Retry-After: 0\r\n", false).await,
            (200, false)
        );
    }

    #[tokio::test]
    async fn never_replay_an_accepted_or_rejected_stream() {
        for code in [200, 400, 401, 403, 404, 422] {
            assert_eq!(exercise(code, "", false).await, (code, true));
        }
        assert_eq!(
            exercise(503, "Retry-After: 2\r\n", false).await,
            (503, true)
        );
    }
}
