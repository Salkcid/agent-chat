//! The on-disk layout: channel logs and per-participant read cursors.
//!
//! ```text
//! <root>/<channel>                            JSONL: a header line, then messages
//! <root>/.cursors/<channel>/<participant>       read cursor; its existence is membership
//! <root>/.cursors/<channel>/<participant>.lock  held by that participant's `wait`
//! ```

use crate::{Error, Result};
use rustix::fs::{FlockOperation, flock};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The largest message body, in bytes.
pub(crate) const MAX_BODY: usize = 64 * 1024;

/// Reserved participant names that cannot be claimed.
const RESERVED_NAMES: &[&str] = &["human", "user", "system", "everyone"];

/// Channel slugs and participant names: 1 to 40 characters of a-z, 0-9 and -.
pub(crate) fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Validates a participant name, rejecting invalid syntax and reserved names.
pub(crate) fn validate_participant(name: &str) -> std::result::Result<(), &'static str> {
    if !valid_name(name) {
        return Err("must be 1-40 characters of a-z, 0-9 and -");
    }
    if RESERVED_NAMES.contains(&name) {
        return Err("reserved name (human, user, system and everyone cannot be used)");
    }
    Ok(())
}

/// The first line of a channel log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Header {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    /// Random; cursors are bound to it so a recreated channel starts fresh.
    pub(crate) id: String,
    /// The folder the channel was created from. A label only.
    pub(crate) origin: String,
    pub(crate) created_by: String,
    pub(crate) ts: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Message {
    pub(crate) seq: u64,
    pub(crate) from: String,
    /// Recipients; empty means everyone.
    #[serde(default)]
    pub(crate) to: Vec<String>,
    pub(crate) ts: String,
    pub(crate) body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) event: Option<String>,
}

impl Message {
    /// Whether the message is addressed to `name`, directly or as everyone.
    pub(crate) fn is_for(&self, name: &str) -> bool {
        self.to.is_empty() || self.to.iter().any(|to| to == name)
    }
}

/// A parsed channel log.
#[derive(Debug)]
pub(crate) struct Log {
    pub(crate) header: Header,
    pub(crate) messages: Vec<Message>,
    /// The complete lines the log was parsed from.
    pub(crate) raw: String,
}

impl Log {
    /// Parses complete lines only: a trailing line without a newline is still
    /// being written, or was torn by a crash, and is ignored. `None` if the
    /// log has no complete header line yet. The cut happens on bytes, before
    /// decoding, since a torn line may end inside a UTF-8 sequence; a newline
    /// byte never occurs inside one.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Option<Self>> {
        let complete = std::str::from_utf8(complete_lines(bytes))
            .map_err(|e| Error::io("channel is not valid UTF-8", e))?;
        let mut lines = complete.lines();
        let Some(first) = lines.next() else {
            return Ok(None);
        };
        let header: Header = serde_json::from_str(first)
            .map_err(|e| Error::io("corrupt channel header on line 1", e))?;
        let messages = lines
            .enumerate()
            .filter(|(_, line)| !line.is_empty())
            .map(|(index, line)| {
                serde_json::from_str(line)
                    .map_err(|e| Error::io(format!("corrupt message on line {}", index + 2), e))
            })
            .collect::<Result<_>>()?;
        Ok(Some(Self {
            header,
            messages,
            raw: complete.to_owned(),
        }))
    }

    pub(crate) fn last_seq(&self) -> u64 {
        self.messages.last().map_or(0, |m| m.seq)
    }

    /// Messages after `cursor` that `name` did not post: its own are never unread.
    pub(crate) fn unread<'a>(&'a self, cursor: u64, name: &'a str) -> Vec<&'a Message> {
        self.messages
            .iter()
            .filter(|m| m.seq > cursor && m.from != name)
            .collect()
    }
}

/// A participant's read position, bound to one incarnation of a channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Cursor {
    pub(crate) channel_id: String,
    pub(crate) seq: u64,
}

/// The bytes up to and including the last newline.
fn complete_lines(bytes: &[u8]) -> &[u8] {
    let end = bytes
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |end| end + 1);
    bytes.get(..end).unwrap_or_default()
}

/// A channel log held under its exclusive lock until dropped. Every write to
/// the channel and to its cursors happens under this lock.
#[derive(Debug)]
pub(crate) struct Locked {
    file: File,
    bytes: Vec<u8>,
}

impl Locked {
    pub(crate) fn log(&self) -> Result<Option<Log>> {
        Log::parse(&self.bytes)
    }

    /// Appends one JSON line and syncs it to disk.
    pub(crate) fn append(&mut self, record: &impl Serialize) -> Result<()> {
        let mut line =
            serde_json::to_string(record).map_err(|e| Error::io("cannot encode message", e))?;
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .and_then(|()| self.file.sync_data())
            .map_err(|e| Error::io("cannot write to channel", e))?;
        self.bytes.extend_from_slice(line.as_bytes());
        Ok(())
    }

    /// Reads the log and truncates a torn trailing line left by a crashed
    /// writer, so the next append starts on a line of its own.
    fn repair(&mut self) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.read_to_end(&mut self.bytes)?;
        let keep = complete_lines(&self.bytes).len();
        if keep < self.bytes.len() {
            self.file.set_len(keep as u64)?;
            self.bytes.truncate(keep);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct Store {
    root: PathBuf,
}

impl Store {
    pub(crate) fn new(dir: Option<PathBuf>) -> Result<Self> {
        let root = match dir {
            Some(dir) => dir,
            None => std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".agents/chat"))
                .ok_or_else(|| Error::new("HOME is not set; pass --dir"))?,
        };
        tighten_root(&root);
        Ok(Self { root })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn channel_path(&self, channel: &str) -> PathBuf {
        self.root.join(channel)
    }

    pub(crate) fn cursor_dir(&self, channel: &str) -> PathBuf {
        self.root.join(".cursors").join(channel)
    }

    /// The file a participant's `wait` holds locked. Its folder exists
    /// while the participant's cursor does, which the channel lock keeps.
    pub(crate) fn wait_lock_path(&self, _held: &Locked, channel: &str, name: &str) -> PathBuf {
        self.cursor_dir(channel).join(format!("{name}.lock"))
    }

    /// The channel's log, or `None` if it does not exist.
    pub(crate) fn load(&self, channel: &str) -> Result<Option<Log>> {
        match fs::read(self.channel_path(channel)) {
            Ok(bytes) => Log::parse(&bytes),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(format!("cannot read channel {channel}"), e)),
        }
    }

    pub(crate) fn load_existing(&self, channel: &str) -> Result<Log> {
        self.load(channel)?.ok_or_else(|| no_channel(channel))
    }

    /// Opens the channel under its exclusive lock, creating the file if
    /// `create` is set. `None` if it does not exist and `create` is not set.
    pub(crate) fn lock(&self, channel: &str, create: bool) -> Result<Option<Locked>> {
        let path = self.channel_path(channel);
        let fail = |e| Error::io(format!("cannot open channel {channel}"), e);
        if create {
            create_dir_700(&self.root)?;
        }
        // A retry needs a delete racing every attempt; give up rather than spin.
        for _ in 0..100 {
            let file = match OpenOptions::new()
                .read(true)
                .append(true)
                .create(create)
                .mode(0o600)
                .open(&path)
            {
                Ok(file) => file,
                Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(fail(e)),
            };
            flock(&file, FlockOperation::LockExclusive).map_err(|e| fail(e.into()))?;
            // `delete` may have unlinked the path between the open and the
            // lock; writing to the orphaned file would lose the message.
            if !same_file(&file, &path) {
                continue;
            }
            let mut locked = Locked {
                file,
                bytes: Vec::new(),
            };
            locked.repair().map_err(fail)?;
            return Ok(Some(locked));
        }
        Err(Error::new(format!(
            "channel {channel} keeps being replaced; try again"
        )))
    }

    /// The participant's stored cursor, whatever incarnation of the channel
    /// it belongs to; `None` if there is none.
    pub(crate) fn stored_cursor(&self, channel: &str, name: &str) -> Result<Option<Cursor>> {
        let path = self.cursor_dir(channel).join(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io(path.display(), e)),
        };
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| Error::io(path.display(), e))
    }

    /// The participant's cursor, or `None` if they have not joined this
    /// incarnation of the channel.
    pub(crate) fn cursor(
        &self,
        channel: &str,
        name: &str,
        header: &Header,
    ) -> Result<Option<Cursor>> {
        Ok(self
            .stored_cursor(channel, name)?
            .filter(|cursor| cursor.channel_id == header.id))
    }

    pub(crate) fn joined(&self, channel: &str, name: &str, header: &Header) -> Result<Cursor> {
        self.cursor(channel, name, header)?.ok_or_else(|| {
            Error::new(format!(
                "{name} has not joined {channel}; run `agent-chat join {channel} --as {name}`"
            ))
        })
    }

    /// Replaces the cursor atomically, under the channel lock.
    pub(crate) fn write_cursor(
        &self,
        _held: &Locked,
        channel: &str,
        name: &str,
        cursor: &Cursor,
    ) -> Result<()> {
        let target = self.cursor_dir(channel).join(name);
        let temp = self.temp_cursor(channel, name, cursor)?;
        fs::rename(&temp, &target).map_err(|e| Error::io(target.display(), e))
    }

    /// Removes `name`'s cursor file, freeing the name.
    pub(crate) fn remove_cursor(&self, _held: &Locked, channel: &str, name: &str) -> Result<()> {
        let path = self.cursor_dir(channel).join(name);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::io(path.display(), e)),
        }
    }

    /// If `name`'s wait lock is currently held, returns its mtime as RFC 3339 UTC.
    pub(crate) fn waiting(&self, channel: &str, name: &str) -> Result<Option<String>> {
        let lock_path = self.cursor_dir(channel).join(format!("{name}.lock"));
        let file = match OpenOptions::new().read(true).open(&lock_path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io(lock_path.display(), e)),
        };
        match flock(&file, FlockOperation::NonBlockingLockShared) {
            Ok(()) => Ok(None),
            Err(rustix::io::Errno::WOULDBLOCK) => {
                let modified = file
                    .metadata()
                    .and_then(|m| m.modified())
                    .map_err(|e| Error::io(lock_path.display(), e))?;
                let ts = jiff::Timestamp::try_from(modified)
                    .map_err(|e| Error::io(lock_path.display(), e))?;
                Ok(Some(ts.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()))
            }
            Err(e) => Err(Error::io(lock_path.display(), e)),
        }
    }

    /// Marks messages up to `seq` read for `name`. The stored cursor is
    /// reread under the lock, so a concurrent `read` or `wait` cannot be
    /// moved backwards, and a cursor of another incarnation of the channel
    /// is left alone.
    pub(crate) fn mark_read(
        &self,
        held: &Locked,
        channel: &str,
        name: &str,
        header: &Header,
        seq: u64,
    ) -> Result<()> {
        if let Some(cursor) = self.cursor(channel, name, header)?
            && seq > cursor.seq
        {
            let cursor = Cursor {
                channel_id: cursor.channel_id,
                seq,
            };
            self.write_cursor(held, channel, name, &cursor)?;
        }
        Ok(())
    }

    fn temp_cursor(&self, channel: &str, name: &str, cursor: &Cursor) -> Result<PathBuf> {
        let dir = self.cursor_dir(channel);
        create_dir_700(&dir)?;
        // Dot-prefixed, so never mistaken for a participant. Random, since
        // process IDs repeat across sandboxes' PID namespaces.
        let temp = dir.join(format!(".{name}.{}.tmp", random_hex(8)?));
        let json =
            serde_json::to_string(cursor).map_err(|e| Error::io("cannot encode cursor", e))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|e| Error::io(temp.display(), e))?;
        file.write_all(json.as_bytes())
            .map_err(|e| Error::io(temp.display(), e))?;
        Ok(temp)
    }

    /// Names that have joined this incarnation of the channel, sorted.
    pub(crate) fn participants(&self, channel: &str, header: &Header) -> Result<Vec<String>> {
        let dir = self.cursor_dir(channel);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::io(dir.display(), e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(dir.display(), e))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if valid_name(&name) && self.cursor(channel, &name, header)?.is_some() {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    /// Channel names, sorted.
    pub(crate) fn channels(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::io(self.root.display(), e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(self.root.display(), e))?;
            let is_file = entry.file_type().is_ok_and(|t| t.is_file());
            if let Some(name) = entry.file_name().to_str()
                && is_file
                && valid_name(name)
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Removes the channel and its cursors; `false` if there was nothing to
    /// remove. Holds the channel lock, so no join, post or read is halfway.
    pub(crate) fn delete(&self, channel: &str) -> Result<bool> {
        let _held = self.lock(channel, false)?;
        let removed_log = remove(fs::remove_file(self.channel_path(channel)), channel)?;
        let removed_cursors = remove(fs::remove_dir_all(self.cursor_dir(channel)), channel)?;
        Ok(removed_log || removed_cursors)
    }
}

fn remove(result: io::Result<()>, channel: &str) -> Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::io(format!("cannot delete {channel}"), e)),
    }
}

fn create_dir_700(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|e| Error::io(path.display(), e))
}

/// Tightens an existing root directory to `0o700` if it is group/other-writable.
/// `set_permissions` only succeeds when the caller owns the directory (or is root);
/// permission errors on unowned directories are ignored.
fn tighten_root(root: &Path) {
    if let Ok(meta) = fs::metadata(root)
        && meta.is_dir()
        && meta.mode() & 0o022 != 0
    {
        let _ = fs::set_permissions(root, Permissions::from_mode(0o700));
    }
}

pub(crate) fn no_channel(channel: &str) -> Error {
    Error::new(format!(
        "no channel {channel}; `agent-chat join {channel} --as <name>` creates it"
    ))
}

fn same_file(file: &File, path: &Path) -> bool {
    match (file.metadata(), fs::metadata(path)) {
        (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
        _ => false,
    }
}

/// `bytes` random bytes from the kernel, hex-encoded.
pub(crate) fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0; bytes];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .map_err(|e| Error::io("/dev/urandom", e))?;
    Ok(buf.iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    }))
}
