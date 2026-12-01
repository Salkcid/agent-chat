//! Readable and JSON output.

use crate::store::Message;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use std::fmt::Write;

/// The current time as RFC 3339 UTC with whole seconds.
pub(crate) fn now() -> String {
    Timestamp::now().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// A stored timestamp in local time, or as stored if it does not parse.
pub(crate) fn local_time(ts: &str) -> String {
    ts.parse::<Timestamp>().map_or_else(
        |_| ts.to_owned(),
        |t| {
            t.to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

/// Whether `ch` is a control character or Unicode bidi/line-separator format control.
const fn is_unsafe_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Escapes all unsafe control characters in a single-line field.
pub(crate) fn escape_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped_header(&mut out, text);
    out
}

/// Appends `text` with all control characters escaped (for single-line header fields).
fn push_escaped_header(out: &mut String, text: &str) {
    for ch in text.chars() {
        if is_unsafe_control(ch) {
            let _ = write!(out, "{}", ch.escape_default());
        } else {
            out.push(ch);
        }
    }
}

/// Appends `body` with every line indented by two spaces and all control
/// characters except `\n` and `\t` escaped.
fn push_escaped_body(out: &mut String, body: &str) {
    out.push_str("  ");
    for ch in body.chars() {
        if ch == '\n' {
            out.push('\n');
            out.push_str("  ");
        } else if ch == '\t' || !is_unsafe_control(ch) {
            out.push(ch);
        } else {
            let _ = write!(out, "{}", ch.escape_default());
        }
    }
}

/// Messages as readable blocks, or one JSON object per line.
pub(crate) fn messages(messages: &[&Message], json: bool) -> String {
    let mut out = String::new();
    for message in messages {
        if json {
            if let Ok(line) = serde_json::to_string(message) {
                let _ = writeln!(out, "{line}");
            }
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            let _ = write!(out, "#{} ", message.seq);
            push_escaped_header(&mut out, &message.from);
            if message.event.as_deref() == Some("leave") {
                out.push_str(" left · ");
                push_escaped_header(&mut out, &local_time(&message.ts));
                out.push('\n');
                continue;
            }
            out.push_str(" → ");
            if message.to.is_empty() {
                out.push_str("everyone");
            } else {
                for (i, recipient) in message.to.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    push_escaped_header(&mut out, recipient);
                }
            }
            out.push_str(" · ");
            push_escaped_header(&mut out, &local_time(&message.ts));
            out.push('\n');
            push_escaped_body(&mut out, &message.body);
            out.push('\n');
        }
    }
    out
}

/// `path` with the home directory shortened to `~`.
pub(crate) fn home_short(path: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_owned(),
    }
}
