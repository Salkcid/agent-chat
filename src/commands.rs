//! Every command except `wait`.

use crate::render::{self, escape_line, home_short};
use crate::store::{Cursor, Header, MAX_BODY, Message, Store, no_channel, random_hex};
use crate::{Error, Result, UNREAD};
use std::fmt::Write as _;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::Command;

pub(crate) fn join(
    store: &Store,
    channel: &str,
    name: &str,
    resume: bool,
    no_create: bool,
) -> Result<u8> {
    let missing_err = || {
        if no_create {
            Error::new(format!(
                "no channel {channel}; check the name, or join without --no-create to create it"
            ))
        } else {
            no_channel(channel)
        }
    };
    // Held throughout, so the creator of a channel cannot lose its name to
    // another joiner, and two joiners never both take one name.
    let mut locked = store.lock(channel, !no_create)?.ok_or_else(missing_err)?;
    let (header, count, created) = if let Some(log) = locked.log()? {
        (log.header, log.messages.len(), false)
    } else if no_create {
        return Err(missing_err());
    } else {
        let header = Header {
            kind: "channel".to_owned(),
            id: random_hex(16)?,
            origin: origin(),
            created_by: name.to_owned(),
            ts: render::now(),
        };
        locked.append(&header)?;
        (header, 0, true)
    };

    let resumed = match store.cursor(channel, name, &header)? {
        Some(_) if resume => true,
        Some(_) => {
            return Err(Error::new(format!(
                "the name {name} is taken in {channel}; pick another, \
                 or add --resume if you are that participant coming back"
            )));
        }
        // No cursor, or one left from a deleted incarnation of the channel.
        None => {
            let fresh = Cursor {
                channel_id: header.id.clone(),
                seq: 0,
            };
            store.write_cursor(&locked, channel, name, &fresh)?;
            false
        }
    };
    let participants = store.participants(channel, &header)?.join(", ");
    drop(locked);

    let mut out = String::new();
    if created {
        let _ = writeln!(
            out,
            "created channel {channel} (origin {})",
            escape_line(&home_short(&header.origin))
        );
    }
    let verb = if resumed { "resumed" } else { "joined" };
    let _ = writeln!(
        out,
        "{verb} {channel} as {name}: {count} message{}; participants: {}",
        if count == 1 { "" } else { "s" },
        escape_line(&participants)
    );
    print!("{out}");
    Ok(0)
}

#[derive(Debug)]
pub(crate) struct Post<'a> {
    pub(crate) channel: &'a str,
    pub(crate) name: &'a str,
    pub(crate) to: Vec<String>,
    pub(crate) force: bool,
    pub(crate) json: bool,
    pub(crate) body: &'a str,
}

pub(crate) fn post(store: &Store, request: &Post<'_>) -> Result<u8> {
    let Post {
        channel,
        name,
        force,
        json,
        ..
    } = *request;
    let body = message_body(request.body)?;
    let mut to: Vec<String> = Vec::new();
    for recipient in &request.to {
        if !to.contains(recipient) {
            to.push(recipient.clone());
        }
    }

    let mut locked = store
        .lock(channel, false)?
        .ok_or_else(|| no_channel(channel))?;
    let log = locked.log()?.ok_or_else(|| no_channel(channel))?;
    let cursor = store.joined(channel, name, &log.header)?;
    let participants = store.participants(channel, &log.header)?;
    let unknown: Vec<_> = to
        .iter()
        .filter(|r| !participants.contains(r))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        return Err(Error::new(format!(
            "not joined to {channel}: {}; participants: {}",
            unknown.join(", "),
            participants.join(", ")
        )));
    }

    let unread = log.unread(cursor.seq, name);
    let has_relevant = unread.iter().any(|m| m.is_for(name));
    if has_relevant && !force {
        store.mark_read(&locked, channel, name, &log.header, log.last_seq())?;
        drop(locked);
        print!("{}", render::messages(&unread, json));
        eprintln!(
            "agent-chat: not posted: {} unread message{} (printed above, now marked read); \
             take them into account and post again, or add --force",
            unread.len(),
            if unread.len() == 1 { "" } else { "s" }
        );
        return Ok(UNREAD);
    }

    let message = Message {
        seq: log.last_seq() + 1,
        from: name.to_owned(),
        to,
        ts: render::now(),
        body,
        event: None,
    };
    locked.append(&message)?;
    drop(locked);
    let left = if unread.is_empty() {
        String::new()
    } else {
        format!(
            "{} unread message{} from {}{} left unread",
            unread.len(),
            if unread.len() == 1 { "" } else { "s" },
            senders(&unread),
            if has_relevant { "" } else { " (to others)" }
        )
    };
    if json {
        print!("{}", render::messages(&[&message], true));
        if !left.is_empty() {
            eprintln!("agent-chat: {left}");
        }
    } else if left.is_empty() {
        println!("posted #{}", message.seq);
    } else {
        println!("posted #{}; {left}", message.seq);
    }
    Ok(0)
}

/// The body from the argument, or from stdin for `-`, without trailing newlines.
fn message_body(arg: &str) -> Result<String> {
    let mut body = if arg == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| Error::io("cannot read the message from stdin", e))?;
        text
    } else {
        arg.to_owned()
    };
    body.truncate(body.trim_end_matches(['\n', '\r']).len());
    if body.trim().is_empty() {
        return Err(Error::new("the message is empty"));
    }
    if body.len() > MAX_BODY {
        return Err(Error::new(format!(
            "the message is {} bytes, over the 64 KiB limit; \
             write it to a file and post the file's path",
            body.len()
        )));
    }
    Ok(body)
}

fn senders(messages: &[&Message]) -> String {
    let mut names: Vec<_> = messages.iter().map(|m| escape_line(&m.from)).collect();
    names.sort_unstable();
    names.dedup();
    names.join(", ")
}

pub(crate) fn read(store: &Store, channel: &str, name: &str, json: bool) -> Result<u8> {
    let locked = store
        .lock(channel, false)?
        .ok_or_else(|| no_channel(channel))?;
    let log = locked.log()?.ok_or_else(|| no_channel(channel))?;
    let cursor = store.joined(channel, name, &log.header)?;
    let unread = log.unread(cursor.seq, name);
    store.mark_read(&locked, channel, name, &log.header, log.last_seq())?;
    drop(locked);
    if unread.is_empty() {
        if !json {
            println!("no unread messages");
        }
    } else {
        print!("{}", render::messages(&unread, json));
    }
    Ok(0)
}

pub(crate) fn log(store: &Store, channel: &str, json: bool) -> Result<u8> {
    let log = store.load_existing(channel)?;
    if json {
        print!("{}", log.raw);
        return Ok(0);
    }
    let header = &log.header;
    let mut out = format!(
        "channel {channel} · origin {} · created by {} · {}\n",
        escape_line(&home_short(&header.origin)),
        escape_line(&header.created_by),
        escape_line(&render::local_time(&header.ts))
    );
    if !log.messages.is_empty() {
        out.push('\n');
        out.push_str(&render::messages(
            &log.messages.iter().collect::<Vec<_>>(),
            false,
        ));
    }
    print!("{out}");
    Ok(0)
}

pub(crate) fn leave(store: &Store, channel: &str, name: &str, json: bool) -> Result<u8> {
    let mut locked = store
        .lock(channel, false)?
        .ok_or_else(|| no_channel(channel))?;
    let log = locked.log()?.ok_or_else(|| no_channel(channel))?;
    store.joined(channel, name, &log.header)?;

    let message = Message {
        seq: log.last_seq() + 1,
        from: name.to_owned(),
        to: Vec::new(),
        ts: render::now(),
        body: String::new(),
        event: Some("leave".to_owned()),
    };
    locked.append(&message)?;
    store.remove_cursor(&locked, channel, name)?;
    drop(locked);

    if json {
        print!("{}", render::messages(&[&message], true));
    } else {
        println!("left {channel} as {name} (#{})", message.seq);
    }
    Ok(0)
}

pub(crate) fn list(store: &Store, name: Option<&str>, json: bool) -> Result<u8> {
    let mut out = String::new();
    for channel in store.channels()? {
        // A channel deleted or still being created since the listing.
        let Some(log) = store.load(&channel)? else {
            continue;
        };
        let participants = store.participants(&channel, &log.header)?;
        let mut waiting = std::collections::BTreeMap::new();
        for participant in &participants {
            if let Some(since) = store.waiting(&channel, participant)? {
                waiting.insert(participant.clone(), since);
            }
        }
        let last = log.messages.last().map_or(&log.header.ts, |m| &m.ts);
        let unread = match name {
            Some(name) => store
                .cursor(&channel, name, &log.header)?
                .map(|c| log.unread(c.seq, name).len()),
            None => None,
        };
        if json {
            #[derive(serde::Serialize)]
            struct ListRow<'a> {
                channel: &'a str,
                origin: &'a str,
                messages: usize,
                last: &'a str,
                participants: &'a [String],
                waiting: &'a std::collections::BTreeMap<String, String>,
                #[serde(skip_serializing_if = "Option::is_none")]
                unread: Option<usize>,
            }
            let row = ListRow {
                channel: &channel,
                origin: &log.header.origin,
                messages: log.messages.len(),
                last,
                participants: &participants,
                waiting: &waiting,
                unread,
            };
            if let Ok(line) = serde_json::to_string(&row) {
                let _ = writeln!(out, "{line}");
            }
        } else {
            let participant_list = if participants.is_empty() {
                "none".to_owned()
            } else {
                participants
                    .iter()
                    .map(|p| {
                        waiting.get(p).map_or_else(
                            || escape_line(p),
                            |since| {
                                format!(
                                    "{} (waiting since {})",
                                    escape_line(p),
                                    escape_line(&render::local_time(since))
                                )
                            },
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = write!(
                out,
                "{channel}  {}  {} msgs  last {}  participants: {participant_list}",
                escape_line(&home_short(&log.header.origin)),
                log.messages.len(),
                escape_line(&render::local_time(last)),
            );
            if let Some(unread) = unread {
                let _ = write!(out, "  {unread} unread");
            }
            out.push('\n');
        }
    }
    if out.is_empty() && !json {
        out.push_str("no channels\n");
    }
    print!("{out}");
    Ok(0)
}

struct DeleteIo<'a> {
    stdin_tty: bool,
    stderr_tty: bool,
    input: &'a mut dyn BufRead,
    prompt_out: &'a mut dyn Write,
}

pub(crate) fn delete(store: &Store, channel: &str, yes: bool) -> Result<u8> {
    let stdin = std::io::stdin();
    let stderr = std::io::stderr();
    delete_with(
        store,
        channel,
        yes,
        &mut DeleteIo {
            stdin_tty: stdin.is_terminal(),
            stderr_tty: stderr.is_terminal(),
            input: &mut stdin.lock(),
            prompt_out: &mut stderr.lock(),
        },
    )
}

fn delete_with(store: &Store, channel: &str, yes: bool, io: &mut DeleteIo<'_>) -> Result<u8> {
    if !yes {
        if !io.stdin_tty || !io.stderr_tty {
            return Err(Error {
                code: 2,
                message: format!(
                    "refusing to delete {channel} without confirmation; pass --yes to delete \
                     (agents must not delete channels they did not create)"
                ),
            });
        }
        confirm_delete(store, channel, io.input, io.prompt_out)?;
    }
    if !store.delete(channel)? {
        return Err(no_channel(channel));
    }
    println!("deleted {channel}");
    Ok(0)
}

fn confirm_delete(
    store: &Store,
    channel: &str,
    input: &mut dyn BufRead,
    prompt_out: &mut dyn Write,
) -> Result<()> {
    let summary = match store.load(channel)? {
        Some(log) => {
            let participants = store.participants(channel, &log.header)?;
            let mut waiting = Vec::new();
            for p in &participants {
                if store.waiting(channel, p)?.is_some() {
                    waiting.push(escape_line(p));
                }
            }
            let p_list = if participants.is_empty() {
                "none".to_owned()
            } else {
                participants
                    .iter()
                    .map(|p| escape_line(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let w_part = if waiting.is_empty() {
                String::new()
            } else {
                format!(" (waiting: {})", waiting.join(", "))
            };
            format!(
                "{} message{}, participants {p_list}{w_part}",
                log.messages.len(),
                if log.messages.len() == 1 { "" } else { "s" }
            )
        }
        None => "0 messages, participants none".to_owned(),
    };
    let _ = write!(
        prompt_out,
        "delete channel {}: {summary}? [y/N] ",
        escape_line(channel)
    );
    let _ = prompt_out.flush();
    let mut reply = String::new();
    input
        .read_line(&mut reply)
        .map_err(|e| Error::io("cannot read confirmation", e))?;
    let trimmed = reply.trim();
    if !trimmed.eq_ignore_ascii_case("y") && !trimmed.eq_ignore_ascii_case("yes") {
        return Err(Error::new("aborted"));
    }
    Ok(())
}

/// The root of the current git worktree, or the current directory.
fn origin() -> String {
    let toplevel = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim_end().to_owned());
    toplevel.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("?"))
            .display()
            .to_string()
    })
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "unit tests fail loudly on unexpected setup errors"
)]
mod tests {
    use super::*;
    use std::io::Cursor as IoCursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempStore {
        dir: PathBuf,
        store: Store,
    }

    impl TempStore {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "agent-chat-cmd-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let store = Store::new(Some(dir.clone())).unwrap();
            Self { dir, store }
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn delete_requires_both_stdin_and_stderr_to_be_terminals() {
        let tmp = TempStore::new();
        join(&tmp.store, "c", "a", false, false).unwrap();

        for (stdin_tty, stderr_tty) in [(true, false), (false, true)] {
            let mut input = IoCursor::new(b"y\n");
            let mut prompt = Vec::new();
            let err = delete_with(
                &tmp.store,
                "c",
                false,
                &mut DeleteIo {
                    stdin_tty,
                    stderr_tty,
                    input: &mut input,
                    prompt_out: &mut prompt,
                },
            )
            .unwrap_err();
            assert_eq!(err.code, 2);
            assert!(tmp.store.channel_path("c").exists());
        }
    }

    #[test]
    fn delete_confirmation_accepts_y_and_yes_and_aborts_otherwise() {
        let tmp = TempStore::new();
        join(&tmp.store, "c", "a", false, false).unwrap();
        post(
            &tmp.store,
            &Post {
                channel: "c",
                name: "a",
                to: Vec::new(),
                force: false,
                json: false,
                body: "hi",
            },
        )
        .unwrap();

        let mut prompt = Vec::new();
        let err = delete_with(
            &tmp.store,
            "c",
            false,
            &mut DeleteIo {
                stdin_tty: true,
                stderr_tty: true,
                input: &mut IoCursor::new(b"n\n"),
                prompt_out: &mut prompt,
            },
        )
        .unwrap_err();
        assert!(err.message.contains("aborted"));
        assert_eq!(
            String::from_utf8(prompt).unwrap(),
            "delete channel c: 1 message, participants a? [y/N] "
        );
        assert!(tmp.store.channel_path("c").exists());

        let err = delete_with(
            &tmp.store,
            "c",
            false,
            &mut DeleteIo {
                stdin_tty: true,
                stderr_tty: true,
                input: &mut IoCursor::new(b"\n"),
                prompt_out: &mut Vec::new(),
            },
        )
        .unwrap_err();
        assert!(err.message.contains("aborted"));
        assert!(tmp.store.channel_path("c").exists());

        assert_eq!(
            delete_with(
                &tmp.store,
                "c",
                false,
                &mut DeleteIo {
                    stdin_tty: true,
                    stderr_tty: true,
                    input: &mut IoCursor::new(b"y\n"),
                    prompt_out: &mut Vec::new(),
                },
            )
            .unwrap(),
            0
        );
        assert!(!tmp.store.channel_path("c").exists());

        join(&tmp.store, "d", "a", false, false).unwrap();
        assert_eq!(
            delete_with(
                &tmp.store,
                "d",
                false,
                &mut DeleteIo {
                    stdin_tty: true,
                    stderr_tty: true,
                    input: &mut IoCursor::new(b"YES\n"),
                    prompt_out: &mut Vec::new(),
                },
            )
            .unwrap(),
            0
        );
        assert!(!tmp.store.channel_path("d").exists());
    }
}
