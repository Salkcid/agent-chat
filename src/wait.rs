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

    // One wait per participant. The kernel drops the lock when the holder
    // dies, so a crashed wait never blocks the next one, across PID
    // namespaces too.
    let lock_path = store.lock_path(channel, name);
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

    // Watch before checking, so a message posted in between still wakes us.
    // The root watch catches the channel's name going away: unlinking or
    // renaming a file that another process holds open reports nothing on the
    // file's own watch. A replacement can only appear after that.
    let watch_error = |e: Errno| Error::io("cannot watch the channel", e);
    let events = inotify::init(inotify::CreateFlags::CLOEXEC.union(inotify::CreateFlags::NONBLOCK))
        .map_err(watch_error)?;
    inotify::add_watch(
        &events,
        store.channel_path(channel),
        inotify::WatchFlags::MODIFY,
    )
    .map_err(watch_error)?;
    inotify::add_watch(
        &events,
        store.root(),
        inotify::WatchFlags::DELETE.union(inotify::WatchFlags::MOVED_FROM),
    )
    .map_err(watch_error)?;

    loop {
        let log = match store.load(channel)? {
            Some(log) if log.header.id == header.id => log,
            _ => {
                eprintln!("agent-chat: channel {channel} was deleted");
                return Ok(DELETED);
            }
        };
        let Some(cursor) = store.cursor(channel, name, &header)? else {
            eprintln!("agent-chat: channel {channel} was deleted");
            return Ok(DELETED);
        };
        let unread = log.unread(cursor.seq, name);
        if unread.iter().any(|m| m.is_for(name)) {
            print!("{}", render::messages(&unread, json));
            store.advance(channel, name, &cursor, log.last_seq())?;
            return Ok(0);
        }

        let remaining = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    eprintln!(
                        "agent-chat: no new messages for {name} in {channel} within {}s",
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
