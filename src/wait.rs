//! `wait`: block until a message for the participant arrives.

use crate::store::Store;
use crate::{BUSY, DELETED, Error, Result, TIMED_OUT, render};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FlockOperation, flock, inotify};
use rustix::io::Errno;
use std::fs::OpenOptions;
use std::time::{Duration, Instant};

pub(crate) fn wait(
    store: &Store,
    channel: &str,
    name: &str,
    timeout: Option<u64>,
    json: bool,
) -> Result<u8> {
    let deadline = timeout.map(|secs| Instant::now() + Duration::from_secs(secs));
    let header = store.load_existing(channel)?.header;
    store.joined(channel, name, &header)?;

    // Watch before checking, so a message posted in between still wakes us.
    // Only the channels folder is watched: it reports appends to any channel
    // in it, and the channel's name being deleted, renamed away or replaced
    // by a rename, even while another process holds the old file open. The
    // folder's own deletion or move ends the wait too.
    let watch_error = |e: Errno| Error::io("cannot watch the channel", e);
    let events = inotify::init(inotify::CreateFlags::CLOEXEC.union(inotify::CreateFlags::NONBLOCK))
        .map_err(watch_error)?;
    let flags = inotify::WatchFlags::MODIFY
        .union(inotify::WatchFlags::DELETE)
        .union(inotify::WatchFlags::MOVED_FROM)
        .union(inotify::WatchFlags::MOVED_TO)
        .union(inotify::WatchFlags::DELETE_SELF)
        .union(inotify::WatchFlags::MOVE_SELF);
    inotify::add_watch(&events, store.root(), flags).map_err(watch_error)?;

    // One wait per participant. The kernel drops the lock when the holder
    // dies, so a crashed wait never blocks the next one, across PID
    // namespaces too.
    let lock_path = store.wait_lock_path(channel, name)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| Error::io(lock_path.display(), e))?;
    match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {}
        Err(Errno::WOULDBLOCK) => {
            return Err(Error {
                code: BUSY,
                message: format!("another wait for {name} in {channel} is already running"),
            });
        }
        Err(e) => return Err(Error::io(lock_path.display(), e)),
    }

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
            return Ok(deleted(channel));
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
