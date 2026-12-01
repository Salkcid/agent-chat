//! `wait`: block until a message for the participant arrives.

use crate::store::{Store, no_channel};
use crate::{BUSY, DELETED, Error, Result, TIMED_OUT, render};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FlockOperation, flock, inotify};
use rustix::io::Errno;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

pub(crate) fn wait(
    store: &Store,
    channel: &str,
    name: &str,
    timeout: Option<u64>,
    json: bool,
) -> Result<u8> {
    let deadline = timeout.map(|secs| Instant::now() + Duration::from_secs(secs));
    let watch_error = |e: Errno| Error::io("cannot watch the channel", e);
    let events = inotify::init(inotify::CreateFlags::CLOEXEC.union(inotify::CreateFlags::NONBLOCK))
        .map_err(watch_error)?;

    // Set up under the channel lock, so a concurrent `delete` cannot remove
    // the cursors folder halfway, nor have it recreated afterwards.
    let locked = store
        .lock(channel, false)?
        .ok_or_else(|| no_channel(channel))?;
    let header = locked.log()?.ok_or_else(|| no_channel(channel))?.header;
    store.joined(channel, name, &header)?;

    // One wait per participant. The kernel drops the lock when the holder
    // dies, so a crashed wait never blocks the next one, across PID
    // namespaces too. The attempt never blocks, so taking it under the
    // channel lock cannot deadlock.
    let lock_path = store.wait_lock_path(&locked, channel, name);
    let _lock = acquire_wait_lock(&lock_path, channel, name)?;

    // Watch before checking, so a message posted in between still wakes us.
    // Only the channels folder is watched: it reports appends to any channel
    // in it, and the channel's name being deleted, renamed away or replaced
    // by a rename, even while another process holds the old file open. The
    // folder's own deletion or move ends the wait too.
    let flags = inotify::WatchFlags::MODIFY
        .union(inotify::WatchFlags::DELETE)
        .union(inotify::WatchFlags::MOVED_FROM)
        .union(inotify::WatchFlags::MOVED_TO)
        .union(inotify::WatchFlags::DELETE_SELF)
        .union(inotify::WatchFlags::MOVE_SELF);
    match inotify::add_watch(&events, store.root(), flags) {
        Ok(_) => {}
        Err(Errno::NOENT) => return Ok(deleted(channel)),
        Err(e) => return Err(watch_error(e)),
    }
    let cursor_flags = inotify::WatchFlags::DELETE.union(inotify::WatchFlags::MOVED_FROM);
    match inotify::add_watch(&events, store.cursor_dir(channel), cursor_flags) {
        Ok(_) | Err(Errno::NOENT) => {}
        Err(e) => return Err(watch_error(e)),
    }
    drop(locked);

    loop {
        // Checked under the channel lock, so marking read cannot race a
        // concurrent `read`, `post` or `delete`.
        let locked = store.lock(channel, false)?;
        let log = match &locked {
            Some(locked) => locked.log()?,
            None => None,
        };
        let (Some(locked), Some(log)) = (locked, log.filter(|log| log.header.id == header.id))
        else {
            return Ok(deleted(channel));
        };
        let Some(cursor) = store.cursor(channel, name, &header)? else {
            return Err(Error::new(format!(
                "{name} is no longer joined to {channel}"
            )));
        };
        let unread = log.unread(cursor.seq, name);
        if unread.iter().any(|m| m.is_for(name)) {
            store.mark_read(&locked, channel, name, &header, log.last_seq())?;
            drop(locked);
            print!("{}", render::messages(&unread, json));
            return Ok(0);
        }
        drop(locked);

        let remaining = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    eprintln!(
                        "agent-chat: no unread messages for {name} in {channel} within {}s",
                        timeout.unwrap_or_default()
                    );
                    return Ok(TIMED_OUT);
                }
                Some(left)
            }
            None => None,
        };
        let timespec = remaining.map(|left| Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(left.subsec_nanos()),
        });
        match poll(
            &mut [PollFd::new(&events, PollFlags::IN)],
            timespec.as_ref(),
        ) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(e) => return Err(Error::io("cannot wait for the channel", e)),
        }
        drain(&events)?;
    }
}

fn acquire_wait_lock(
    lock_path: &std::path::Path,
    channel: &str,
    name: &str,
) -> Result<std::fs::File> {
    let mut lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(lock_path)
        .map_err(|e| Error::io(lock_path.display(), e))?;
    // `list` probes this lock with a brief shared flock; retry briefly on
    // WOULDBLOCK so a racing `list` does not cause a spurious BUSY.
    let mut attempts = 0;
    loop {
        match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(Errno::WOULDBLOCK) if attempts < 10 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(Errno::WOULDBLOCK) => {
                return Err(Error {
                    code: BUSY,
                    message: format!("another wait for {name} in {channel} is already running"),
                });
            }
            Err(e) => return Err(Error::io(lock_path.display(), e)),
        }
    }
    // Touch after acquiring so mtime records when this wait started.
    lock.set_len(0)
        .and_then(|()| lock.write_all(b"\n"))
        .map_err(|e| Error::io(lock_path.display(), e))?;
    Ok(lock)
}

fn deleted(channel: &str) -> u8 {
    eprintln!("agent-chat: channel {channel} was deleted");
    DELETED
}

/// Discards queued events; the loop rereads the channel whatever they were.
fn drain(events: &impl rustix::fd::AsFd) -> Result<()> {
    let mut buf = [0u8; 4096];
    loop {
        match rustix::io::read(events, &mut buf) {
            Ok(0) | Err(Errno::AGAIN) => return Ok(()),
            Ok(_) | Err(Errno::INTR) => {}
            Err(e) => return Err(Error::io("cannot read channel events", e)),
        }
    }
}
