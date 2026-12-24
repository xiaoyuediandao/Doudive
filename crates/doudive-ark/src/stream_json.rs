//! Streaming top-level JSON string field extractor.
//!
//! Incrementally decodes a single named top-level string field (e.g. `"content"`
//! of `gui_type`) from arbitrary UTF-8 chunks of a JSON object as tokens arrive,
//! without waiting for the closing `}` or relying on fragile substring heuristics.
//!
//! Strictly fail-closed: any malformed JSON syntax, unescaped control byte,
//! illegal escape sequence, lone UTF-16 surrogate, or NUL (`\u0000`) aborts
//! streaming immediately so final `serde_json` parsing handles validation.

const MAX_SKIP_DEPTH: usize = 64;
const MAX_KEY_BYTES: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escape {
    None,
    Backslash,
    Unicode { digits: [u8; 4], len: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    BeforeRoot,
    ExpectKeyOrEnd,
    InKey,
    ExpectColon,
    ExpectValue {
        is_target: bool,
    },
    InTargetString,
    SkipValue {
        depth: usize,
        in_string: bool,
        escaped: bool,
    },
    AfterValue,
    Done,
    Aborted,
}

/// Incremental decoder for a single top-level string field inside a JSON object.
pub struct JsonStringFieldExtractor {
    field: &'static str,
    state: State,
    escape: Escape,
    high_surrogate: Option<u16>,
    key_buf: String,
    key_overflow: bool,
    skip_stack: [u8; MAX_SKIP_DEPTH],
}

impl JsonStringFieldExtractor {
    pub fn new(field: &'static str) -> Self {
        Self {
            field,
            state: State::BeforeRoot,
            escape: Escape::None,
            high_surrogate: None,
            key_buf: String::with_capacity(16),
            key_overflow: false,
            skip_stack: [0; MAX_SKIP_DEPTH],
        }
    }

    pub fn is_aborted(&self) -> bool {
        self.state == State::Aborted
    }

    /// Feeds the next raw JSON argument chunk and returns any newly decoded
    /// UTF-8 text belonging to the target top-level string field.
    pub fn feed(&mut self, chunk: &str) -> String {
        if matches!(self.state, State::Done | State::Aborted) || chunk.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for ch in chunk.chars() {
            if matches!(self.state, State::Done | State::Aborted) {
                break;
            }
            self.step(ch, &mut out);
        }
        out
    }

    fn abort(&mut self) {
        self.state = State::Aborted;
        self.escape = Escape::None;
        self.high_surrogate = None;
    }

    fn step(&mut self, ch: char, out: &mut String) {
        match self.state {
            State::BeforeRoot => {
                if ch.is_ascii_whitespace() {
                    return;
                }
                if ch == '{' {
                    self.state = State::ExpectKeyOrEnd;
                } else {
                    self.abort();
                }
            }
            State::ExpectKeyOrEnd => {
                if ch.is_ascii_whitespace() {
                    return;
                }
                match ch {
                    '"' => {
                        self.key_buf.clear();
                        self.key_overflow = false;
                        self.escape = Escape::None;
                        self.high_surrogate = None;
                        self.state = State::InKey;
                    }
                    '}' => self.state = State::Done,
                    _ => self.abort(),
                }
            }
            State::InKey => match self.decode_string_char(ch, false) {
                StringStep::Continue => {}
                StringStep::Char(c) => {
                    if self.key_buf.len() + c.len_utf8() <= MAX_KEY_BYTES {
                        self.key_buf.push(c);
                    } else {
                        self.key_overflow = true;
                    }
                }
                StringStep::End => self.state = State::ExpectColon,
                StringStep::Invalid => self.abort(),
            },
            State::ExpectColon => {
                if ch.is_ascii_whitespace() {
                    return;
                }
                if ch == ':' {
                    let is_target = !self.key_overflow && self.key_buf == self.field;
                    self.state = State::ExpectValue { is_target };
                } else {
                    self.abort();
                }
            }
            State::ExpectValue { is_target } => {
                if ch.is_ascii_whitespace() {
                    return;
                }
                if is_target {
                    if ch == '"' {
                        self.escape = Escape::None;
                        self.high_surrogate = None;
                        self.state = State::InTargetString;
                    } else {
                        self.abort();
                    }
                } else {
                    match ch {
                        '"' => {
                            self.state = State::SkipValue {
                                depth: 0,
                                in_string: true,
                                escaped: false,
                            };
                        }
                        '{' | '[' => {
                            self.skip_stack[0] = ch as u8;
                            self.state = State::SkipValue {
                                depth: 1,
                                in_string: false,
                                escaped: false,
                            };
                        }
                        '}' | ']' | ',' | ':' => self.abort(),
                        _ => {
                            self.state = State::SkipValue {
                                depth: 0,
                                in_string: false,
                                escaped: false,
                            };
                        }
                    }
                }
            }
            State::InTargetString => match self.decode_string_char(ch, true) {
                StringStep::Continue => {}
                StringStep::Char(c) => out.push(c),
                StringStep::End => self.state = State::Done,
                StringStep::Invalid => self.abort(),
            },
            State::SkipValue {
                mut depth,
                mut in_string,
                mut escaped,
            } => {
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if (ch as u32) < 0x20 {
                        self.abort();
                        return;
                    } else if ch == '"' {
                        in_string = false;
                        if depth == 0 {
                            self.state = State::AfterValue;
                            return;
                        }
                    }
                    self.state = State::SkipValue {
                        depth,
                        in_string,
                        escaped,
                    };
                    return;
                }
                match ch {
                    '"' => {
                        self.state = State::SkipValue {
                            depth,
                            in_string: true,
                            escaped: false,
                        };
                    }
                    '{' | '[' => {
                        if depth >= MAX_SKIP_DEPTH {
                            self.abort();
                            return;
                        }
                        self.skip_stack[depth] = ch as u8;
                        depth += 1;
                        self.state = State::SkipValue {
                            depth,
                            in_string: false,
                            escaped: false,
                        };
                    }
                    '}' | ']' => {
                        if depth == 0 {
                            if ch == '}' {
                                self.state = State::Done;
                            } else {
                                self.abort();
                            }
                            return;
                        }
                        let expected = if self.skip_stack[depth - 1] == b'{' {
                            '}'
                        } else {
                            ']'
                        };
                        if ch != expected {
                            self.abort();
                            return;
                        }
                        depth -= 1;
                        if depth == 0 {
                            self.state = State::AfterValue;
                        } else {
                            self.state = State::SkipValue {
                                depth,
                                in_string: false,
                                escaped: false,
                            };
                        }
                    }
                    ',' if depth == 0 => self.state = State::ExpectKeyOrEnd,
                    c if depth == 0 && c.is_ascii_whitespace() => self.state = State::AfterValue,
                    _ => {}
                }
            }
            State::AfterValue => {
                if ch.is_ascii_whitespace() {
                    return;
                }
                match ch {
                    ',' => self.state = State::ExpectKeyOrEnd,
                    '}' => self.state = State::Done,
                    _ => self.abort(),
                }
            }
            State::Done | State::Aborted => {}
        }
    }

    fn decode_string_char(&mut self, ch: char, reject_nul: bool) -> StringStep {
        // When a high surrogate was decoded, the very next sequence MUST be `\uXXXX`
        // carrying its matching low surrogate (`0xDC00..=0xDFFF`).
        if let Some(hi) = self.high_surrogate {
            return match self.escape {
                Escape::None => {
                    if ch == '\\' {
                        self.escape = Escape::Backslash;
                        StringStep::Continue
                    } else {
                        StringStep::Invalid
                    }
                }
                Escape::Backslash => {
                    if ch == 'u' {
                        self.escape = Escape::Unicode {
                            digits: [0; 4],
                            len: 0,
                        };
                        StringStep::Continue
                    } else {
                        StringStep::Invalid
                    }
                }
                Escape::Unicode {
                    mut digits,
                    mut len,
                } => {
                    let Some(byte) = hex_byte(ch) else {
                        return StringStep::Invalid;
                    };
                    digits[len] = byte;
                    len += 1;
                    if len < 4 {
                        self.escape = Escape::Unicode { digits, len };
                        return StringStep::Continue;
                    }
                    self.escape = Escape::None;
                    self.high_surrogate = None;
                    let lo = decode_hex4(digits);
                    if !(0xDC00..=0xDFFF).contains(&lo) {
                        return StringStep::Invalid;
                    }
                    let cp = 0x10000 + ((u32::from(hi - 0xD800)) << 10) + u32::from(lo - 0xDC00);
                    match char::from_u32(cp) {
                        Some(c) => StringStep::Char(c),
                        None => StringStep::Invalid,
                    }
                }
            };
        }

        match self.escape {
            Escape::None => match ch {
                '"' => StringStep::End,
                '\\' => {
                    self.escape = Escape::Backslash;
                    StringStep::Continue
                }
                c if (c as u32) < 0x20 => StringStep::Invalid,
                c => StringStep::Char(c),
            },
            Escape::Backslash => {
                self.escape = Escape::None;
                match ch {
                    '"' => StringStep::Char('"'),
                    '\\' => StringStep::Char('\\'),
                    '/' => StringStep::Char('/'),
                    'b' => StringStep::Char('\u{0008}'),
                    'f' => StringStep::Char('\u{000C}'),
                    'n' => StringStep::Char('\n'),
                    'r' => StringStep::Char('\r'),
                    't' => StringStep::Char('\t'),
                    'u' => {
                        self.escape = Escape::Unicode {
                            digits: [0; 4],
                            len: 0,
                        };
                        StringStep::Continue
                    }
                    _ => StringStep::Invalid,
                }
            }
            Escape::Unicode {
                mut digits,
                mut len,
            } => {
                let Some(byte) = hex_byte(ch) else {
                    return StringStep::Invalid;
                };
                digits[len] = byte;
                len += 1;
                if len < 4 {
                    self.escape = Escape::Unicode { digits, len };
                    return StringStep::Continue;
                }
                self.escape = Escape::None;
                let code = decode_hex4(digits);
                if reject_nul && code == 0 {
                    return StringStep::Invalid;
                }
                if (0xD800..=0xDBFF).contains(&code) {
                    self.high_surrogate = Some(code);
                    return StringStep::Continue;
                }
                if (0xDC00..=0xDFFF).contains(&code) {
                    return StringStep::Invalid;
                }
                match char::from_u32(u32::from(code)) {
                    Some(c) => StringStep::Char(c),
                    None => StringStep::Invalid,
                }
            }
        }
    }
}

enum StringStep {
    Continue,
    Char(char),
    End,
    Invalid,
}

fn hex_byte(ch: char) -> Option<u8> {
    if ch.is_ascii_hexdigit() {
        Some(ch as u8)
    } else {
        None
    }
}

fn decode_hex4(digits: [u8; 4]) -> u16 {
    let mut val = 0u16;
    for b in digits {
        let nibble = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        };
        val = (val << 4) | u16::from(nibble);
    }
    val
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_char_by_char(json: &str) -> (String, bool) {
        let mut ext = JsonStringFieldExtractor::new("content");
        let mut out = String::new();
        for ch in json.chars() {
            let mut buf = [0u8; 4];
            out.push_str(&ext.feed(ch.encode_utf8(&mut buf)));
        }
        (out, ext.is_aborted())
    }

    #[test]
    fn extracts_content_regardless_of_key_order_and_nested_decoys() {
        let cases = [
            (r#"{"content":"Hello, 世界!"}"#, "Hello, 世界!"),
            (
                r#"{"submit":true,"content":"第二行\n完成"}"#,
                "第二行\n完成",
            ),
            (
                r#"{"submit" : false , "meta" : {"content":"TRAP","arr":[1,"content",{"k":"v"}]} , "content" : "REAL \"quoted\" \\ ok"}"#,
                "REAL \"quoted\" \\ ok",
            ),
            (
                r#"{"other":"escaped \"content\" string","content":"tab\there\r\nline2"}"#,
                "tab\there\r\nline2",
            ),
        ];
        for (raw, expected) in cases {
            let (out, aborted) = extract_char_by_char(raw);
            assert!(!aborted, "unexpected abort on {raw}");
            assert_eq!(out, expected, "mismatch on {raw}");
            let mut whole = JsonStringFieldExtractor::new("content");
            assert_eq!(whole.feed(raw), expected);
            assert!(!whole.is_aborted());
        }
    }

    #[test]
    fn decodes_unicode_escapes_and_utf16_surrogate_pairs_across_single_char_chunks() {
        let raw = r#"{"content":"中文\u4e2d\u6587 emoji:\uD83D\uDE00\uD83C\uDF31 end"}"#;
        let (out, aborted) = extract_char_by_char(raw);
        assert!(!aborted);
        assert_eq!(out, "中文中文 emoji:😀🌱 end");
    }

    #[test]
    fn streams_incrementally_before_closing_quote_or_brace() {
        let mut ext = JsonStringFieldExtractor::new("content");
        assert_eq!(ext.feed(r#"{"con"#), "");
        assert_eq!(ext.feed(r#"tent":"Hel"#), "Hel");
        assert_eq!(ext.feed(r#"lo\nWor"#), "lo\nWor");
        assert_eq!(ext.feed(r#"ld\uD83D"#), "ld");
        assert_eq!(ext.feed(r#"\uDE00!","sub"#), "😀!");
        assert_eq!(ext.feed(r#"mit":true}"#), "");
        assert!(!ext.is_aborted());
    }

    #[test]
    fn aborts_on_nul_lone_surrogate_non_string_or_illegal_escape() {
        for bad in [
            r#"{"content":"abc\u0000def"}"#,
            r#"{"content":"\uD83Dplain"}"#,
            r#"{"content":"\uDE00"}"#,
            r#"{"content":"\x41"}"#,
            r#"{"content":123}"#,
            "{\"content\":\"raw\nnewline\"}",
            r#"["not","an","object"]"#,
        ] {
            let (_, aborted) = extract_char_by_char(bad);
            assert!(aborted, "expected abort on {bad:?}");
        }
    }

    #[test]
    fn handles_escaped_key_name_for_content() {
        let raw = r#"{"\u0063ontent":"decoded-via-escaped-key"}"#;
        let (out, aborted) = extract_char_by_char(raw);
        assert!(!aborted);
        assert_eq!(out, "decoded-via-escaped-key");
    }

    #[test]
    fn aborts_on_mismatched_brackets_or_raw_control_char_in_skipped_value() {
        for bad in [
            r#"{"meta":{],"content":"should-not-stream"}"#,
            r#"{"meta":[},"content":"should-not-stream"}"#,
            r#"{"meta":{"a":[1,2}},"content":"should-not-stream"}"#,
            "{\"meta\":\"raw\ncontrol\",\"content\":\"should-not-stream\"}",
        ] {
            let (out, aborted) = extract_char_by_char(bad);
            assert!(aborted, "expected abort on {bad:?}");
            assert!(
                out.is_empty(),
                "must not emit content on {bad:?}, got {out:?}"
            );
        }
    }
}
