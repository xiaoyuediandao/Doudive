//! Offline review of one explicitly chosen local numeric diagnostic file.
//! Never open a recording, start the app, or log arbitrary fields on error.
use doudive_agent::voice_status::Status;
use serde::Deserialize;
use serde_json::Value;
use std::{fmt::Write, io::Read, path::Path};

const LIMIT: u64 = 540_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry<'a> {
    ms: u64,
    event: &'a str,
    fields: Value,
}

fn render(data: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut status = Status::default();
    let mut stopped = false;
    let mut started = false;
    let mut last = 0;
    // A timed flush may still be writing the very last line.
    let end = data.iter().rposition(|&b| b == b'\n')?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    for row in data[..end].split(|&b| b == b'\n') {
        let Entry { ms, event, fields } = serde_json::from_slice(row).ok()?;
        if stopped
            || ms < last
            || ms > 90_000
            || (started && event == "begin")
            || (!started && (event != "begin" || fields["schema"] != 1))
            || fields
                .as_object()?
                .values()
                .any(|v| !v.is_i64() && !v.is_null())
        {
            return None;
        }
        started = true;
        stopped = event == "stop";
        last = ms;
        let note = match event {
            "asr" if fields["finalized"] == 1 => {
                Some(format!("最终字幕 {} 字", fields["chars"].as_u64()?))
            }
            "work_begin" => {
                let source = match fields["voice"].as_u64()? {
                    1 => "语音",
                    0 => "文字",
                    _ => return None,
                };
                Some(format!("启动{source}任务"))
            }
            _ => None,
        };
        if let Some(message) = status.observe(event, &fields).or(note) {
            writeln!(out, "{ms:>5} ms  {message}").ok()?;
        }
    }
    if !stopped || end + 1 != data.len() {
        writeln!(out, "当前仅汇总已写完的记录，日志尚不完整").ok()?;
    }
    writeln!(out, "{}", status.summary()).ok()?;
    Some(out)
}

fn read(path: &Path) -> Option<String> {
    if path.extension()? != "jsonl" || !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut data)
        .ok()?;
    render(&data)
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [file] = args.as_slice() {
        if let Some(text) = read(Path::new(file)) {
            print!("{text}");
            return std::process::ExitCode::SUCCESS;
        }
    }
    eprintln!("请指定一份本机语音诊断数字日志（.jsonl）");
    std::process::ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: &str = "{\"event\":\"begin\",\"ms\":0,\"fields\":{\"schema\":1}}\n";

    #[test]
    fn timeline_preserves_distinct_origins_and_skips_an_unflushed_tail() {
        let rows = format!(
            "{START}{}\n{}\n{}\n{{",
            r#"{"event":"asr","ms":10,"fields":{"finalized":1,"chars":12}}"#,
            r#"{"event":"work_begin","ms":20,"fields":{"voice":0}}"#,
            r#"{"event":"work_begin","ms":35,"fields":{"voice":1}}"#,
        );
        let report = render(rows.as_bytes()).unwrap();
        assert!(report.contains("10 ms  最终字幕 12 字"));
        assert!(report.contains("20 ms  启动文字任务"));
        assert!(report.contains("35 ms  启动语音任务"));
        assert!(report.contains("尚不完整"));
    }

    #[test]
    fn never_echo_unknown_data_or_mix_independent_sessions() {
        let row = |text: &str| render(format!("{START}{text}\n").as_bytes());
        assert!(row(r#"{"event":"asr","ms":40,"fields":{"text":"PRIVATE"}}"#).is_none());
        assert!(row(r#"{"event":"begin","ms":40,"fields":{"schema":1}}"#).is_none());
        assert!(row(r#"{"event":"PRIVATE","ms":50,"fields":{"SECRET":12}}"#)
            .is_some_and(|s| !s.contains("PRIVATE") && !s.contains("SECRET")));
        assert!(
            row(r#"{"event":"stop","ms":40,"fields":{"mic_start_ms":null}}"#)
                .is_some_and(|s| !s.contains("尚不完整"))
        );
    }
}
