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
            let to = if message.to.is_empty() {
                "everyone".to_owned()
            } else {
                message.to.join(", ")
            };
            let _ = writeln!(
                out,
                "#{} {} → {} · {}\n{}",
                message.seq,
                message.from,
                to,
                local_time(&message.ts),
                message.body
            );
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
