#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "tests fail loudly on unexpected values"
)]

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// A private channel directory, removed when dropped.
struct Chat {
    dir: PathBuf,
}

impl Chat {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "agent-chat-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agent-chat"));
        command
            .args(args)
            .env("AGENT_CHAT_DIR", &self.dir)
            .env("HOME", &self.dir)
            .env("TZ", "UTC")
            // Keep git from finding a repository above the test folder.
            .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
            .current_dir(&self.dir)
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        Run(self.command(args).output().unwrap())
    }

    fn run_stdin(&self, args: &[&str], input: &str) -> Run {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        Run(child.wait_with_output().unwrap())
    }

    fn spawn(&self, args: &[&str]) -> Child {
        self.command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn channel(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Joins every name to `channel`.
    fn join(&self, channel: &str, names: &[&str]) {
        for name in names {
            self.run(&["join", channel, "--as", name]).ok();
        }
    }

    fn post(&self, channel: &str, name: &str, body: &str) -> Run {
        self.run(&["post", channel, "--as", name, "--force", body])
    }

    /// The messages of `channel` as JSON values, header excluded.
    fn messages(&self, channel: &str) -> Vec<serde_json::Value> {
        fs::read_to_string(self.channel(channel))
            .unwrap()
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug)]
struct Run(Output);

impl Run {
    fn code(&self) -> i32 {
        self.0.status.code().unwrap()
    }

    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.0.stdout).into_owned()
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.0.stderr).into_owned()
    }

    #[track_caller]
    fn ok(&self) -> &Self {
        assert_eq!(
            self.code(),
            0,
            "stdout: {}\nstderr: {}",
            self.stdout(),
            self.stderr()
        );
        self
    }

    #[track_caller]
    fn fails(&self, code: i32, stderr: &str) -> &Self {
        assert_eq!(
            self.code(),
            code,
            "stdout: {}\nstderr: {}",
            self.stdout(),
            self.stderr()
        );
        assert!(
            self.stderr().contains(stderr),
            "stderr lacks {stderr:?}: {}",
            self.stderr()
        );
        self
    }
}

/// Waits for `child` to exit, killing it after `limit`.
fn finish(mut child: Child, limit: Duration) -> Run {
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > limit {
            child.kill().unwrap();
            panic!("process did not exit within {limit:?}");
        }
        sleep(Duration::from_millis(20));
    }
    Run(child.wait_with_output().unwrap())
}

/// Gives a spawned `wait` time to set up its watches and block.
fn settle() {
    sleep(Duration::from_millis(300));
}

fn assert_running(child: &mut Child) {
    assert!(child.try_wait().unwrap().is_none(), "wait exited early");
}

#[test]
fn join_creates_then_joins_and_claims_names() {
    let chat = Chat::new();
    let first = chat.run(&["join", "review", "--as", "claude"]);
    first.ok();
    assert!(
        first
            .stdout()
            .starts_with("created channel review (origin ")
    );
    assert!(
        first
            .stdout()
            .contains("joined review as claude: 0 messages; participants: claude")
    );

    chat.post("review", "claude", "hello");
    let second = chat.run(&["join", "review", "--as", "agy"]);
    second.ok();
    assert!(!second.stdout().contains("created"));
    assert!(
        second
            .stdout()
            .contains("joined review as agy: 1 message; participants: agy, claude")
    );

    chat.run(&["join", "review", "--as", "claude"])
        .fails(1, "the name claude is taken in review");
    let resumed = chat.run(&["join", "review", "--as", "claude", "--resume"]);
    resumed.ok();
    assert!(resumed.stdout().contains("resumed review as claude"));

    let header: serde_json::Value = serde_json::from_str(
        fs::read_to_string(chat.channel("review"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(header["type"], "channel");
    assert_eq!(header["created_by"], "claude");
    assert_eq!(header["origin"], chat.dir.display().to_string());
    assert_eq!(header["id"].as_str().unwrap().len(), 32);
}

#[test]
fn resume_keeps_the_read_position() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "b", "one");
    chat.run(&["read", "c", "--as", "a"]).ok();
    chat.run(&["join", "c", "--as", "a", "--resume"]).ok();
    assert_eq!(
        chat.run(&["read", "c", "--as", "a"]).ok().stdout(),
        "no unread messages\n"
    );
}

#[test]
fn racing_joins_for_one_name_have_one_winner() {
    let chat = Chat::new();
    chat.join("c", &["first"]);
    #[expect(
        clippy::needless_collect,
        reason = "spawn them all before waiting, so they race"
    )]
    let children: Vec<_> = (0..8)
        .map(|_| chat.spawn(&["join", "c", "--as", "same"]))
        .collect();
    let codes: Vec<_> = children
        .into_iter()
        .map(|c| finish(c, Duration::from_secs(8)).code())
        .collect();
    assert_eq!(codes.iter().filter(|&&c| c == 0).count(), 1, "{codes:?}");
}

#[test]
fn post_needs_a_channel_a_member_and_joined_recipients() {
    let chat = Chat::new();
    chat.run(&["post", "nope", "--as", "a", "hi"])
        .fails(1, "no channel nope");
    chat.join("c", &["a"]);
    chat.run(&["post", "c", "--as", "b", "hi"])
        .fails(1, "b has not joined c");
    chat.run(&["post", "c", "--as", "a", "--to", "ghost", "hi"])
        .fails(1, "not joined to c: ghost; participants: a");
    chat.join("c", &["b"]);
    chat.run(&["post", "c", "--as", "a", "--to", "b,a,b", "hi"])
        .ok();
    assert_eq!(chat.messages("c")[0]["to"], serde_json::json!(["b", "a"]));
}

#[test]
fn post_validates_the_body() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    chat.run(&["post", "c", "--as", "a", " \n"])
        .fails(1, "the message is empty");
    let big = "x".repeat(64 * 1024 + 1);
    chat.run_stdin(&["post", "c", "--as", "a", "-"], &big)
        .fails(1, "over the 64 KiB limit");
    let max = "x".repeat(64 * 1024);
    chat.run_stdin(&["post", "c", "--as", "a", "-"], &max).ok();
    chat.run_stdin(
        &["post", "c", "--as", "a", "-"],
        "`$HOME` line 1\nline 2\n\n",
    )
    .ok();
    assert_eq!(chat.messages("c")[1]["body"], "`$HOME` line 1\nline 2");
    chat.run(&["post", "c", "--as", "a", "-dash"]).ok();
    assert_eq!(chat.messages("c")[2]["body"], "-dash");
}

#[test]
fn post_refuses_with_unread_messages_and_marks_them_read() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.run(&["post", "c", "--as", "a", "first"]).ok().stdout();
    let refused = chat.run(&["post", "c", "--as", "b", "reply"]);
    refused.fails(3, "not posted: 1 unread message");
    assert!(refused.stdout().contains("#1 a → everyone"));
    assert!(refused.stdout().contains("first"));
    assert_eq!(chat.messages("c").len(), 1);

    assert_eq!(
        chat.run(&["post", "c", "--as", "b", "reply"]).ok().stdout(),
        "posted #2\n"
    );
    assert_eq!(
        chat.run(&["read", "c", "--as", "b"]).ok().stdout(),
        "no unread messages\n"
    );
}

#[test]
fn refused_post_prints_json_when_asked() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "first");
    let refused = chat.run(&["post", "c", "--as", "b", "--json", "x"]);
    assert_eq!(refused.code(), 3);
    let line: serde_json::Value = serde_json::from_str(refused.stdout().trim()).unwrap();
    assert_eq!(line["body"], "first");
}

#[test]
fn forced_post_leaves_unread_messages_unread() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "first");
    chat.post("c", "a", "second");
    let forced = chat.run(&["post", "c", "--as", "b", "--force", "interrupt"]);
    assert_eq!(
        forced.ok().stdout(),
        "posted #3; 2 unread messages from a left unread\n"
    );
    let read = chat.run(&["read", "c", "--as", "b"]);
    assert!(read.ok().stdout().contains("first"));
    assert!(read.stdout().contains("second"));
    assert!(!read.stdout().contains("interrupt"));
}

#[test]
fn read_shows_others_messages_once_and_never_your_own() {
    let chat = Chat::new();
    chat.join("c", &["a", "b", "d"]);
    chat.post("c", "a", "mine");
    chat.run(&["post", "c", "--as", "b", "--force", "--to", "d", "for d"])
        .ok();
    let read = chat.run(&["read", "c", "--as", "a"]);
    assert!(read.ok().stdout().starts_with("#2 b → d · "));
    assert!(read.stdout().contains("for d"));
    assert!(!read.stdout().contains("mine"));
    assert_eq!(
        chat.run(&["read", "c", "--as", "a"]).ok().stdout(),
        "no unread messages\n"
    );
    assert_eq!(
        chat.run(&["read", "c", "--as", "a", "--json"])
            .ok()
            .stdout(),
        ""
    );
}

#[test]
fn racing_writers_get_gapless_sequence_numbers() {
    let chat = Chat::new();
    let names: Vec<String> = (0..8).map(|i| format!("w{i}")).collect();
    for name in &names {
        chat.join("c", &[name]);
    }
    let children: Vec<_> = names
        .iter()
        .flat_map(|name| (0..10).map(move |i| (name.clone(), i)))
        .map(|(name, i)| {
            chat.spawn(&[
                "post",
                "c",
                "--as",
                &name,
                "--force",
                &format!("{name} {i}"),
            ])
        })
        .collect();
    for child in children {
        finish(child, Duration::from_secs(30)).ok();
    }
    let seqs: Vec<_> = chat
        .messages("c")
        .iter()
        .map(|m| m["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(seqs, (1..=80).collect::<Vec<_>>());
}

#[test]
fn a_torn_last_line_is_ignored_then_repaired() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "whole");
    fs::OpenOptions::new()
        .append(true)
        .open(chat.channel("c"))
        .unwrap()
        .write_all(br#"{"seq":2,"from":"a","#)
        .unwrap();
    let log = chat.run(&["log", "c"]);
    assert!(log.ok().stdout().contains("whole"));
    chat.post("c", "b", "next");
    let messages = chat.messages("c");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["seq"], 2);
    assert_eq!(messages[1]["body"], "next");
}

#[test]
fn corrupt_lines_are_reported() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    fs::OpenOptions::new()
        .append(true)
        .open(chat.channel("c"))
        .unwrap()
        .write_all(b"not json\n")
        .unwrap();
    chat.run(&["log", "c"])
        .fails(1, "corrupt message on line 2");
    fs::write(chat.channel("c"), b"{\"type\":\"\xff\"}\n").unwrap();
    chat.run(&["log", "c"])
        .fails(1, "channel is not valid UTF-8");
    fs::write(chat.channel("c"), "garbage\n").unwrap();
    chat.run(&["log", "c"])
        .fails(1, "corrupt channel header on line 1");
}

#[test]
fn wait_returns_at_once_when_a_message_is_waiting() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "already here");
    let run = chat.run(&["wait", "c", "--as", "b", "--timeout", "5"]);
    assert!(run.ok().stdout().contains("already here"));
    chat.run(&["wait", "c", "--as", "b", "--timeout", "0"])
        .fails(4, "no unread messages for b in c within 0s");
}

#[test]
fn wait_wakes_for_you_or_everyone_and_prints_what_it_skipped() {
    let chat = Chat::new();
    chat.join("c", &["a", "b", "d"]);
    let mut waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    chat.run(&["post", "c", "--as", "a", "--to", "d", "for d only"])
        .ok();
    chat.post("c", "b", "own message");
    settle();
    assert_running(&mut waiting);
    chat.run(&["post", "c", "--as", "a", "--force", "--to", "b", "for b"])
        .ok();
    let run = finish(waiting, Duration::from_secs(8));
    assert!(run.ok().stdout().contains("for d only"));
    assert!(run.stdout().contains("for b"));
    assert!(!run.stdout().contains("own message"));
    assert_eq!(
        chat.run(&["read", "c", "--as", "b"]).ok().stdout(),
        "no unread messages\n"
    );

    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    chat.post("c", "a", "for everyone");
    assert!(
        finish(waiting, Duration::from_secs(8))
            .ok()
            .stdout()
            .contains("for everyone")
    );
}

#[test]
fn wait_prints_json_when_asked() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "x");
    let run = chat.run(&["wait", "c", "--as", "b", "--json", "--timeout", "5"]);
    let line: serde_json::Value = serde_json::from_str(run.ok().stdout().trim()).unwrap();
    assert_eq!(line["from"], "a");
}

#[test]
fn only_one_wait_per_name() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let first = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    chat.run(&["wait", "c", "--as", "b", "--timeout", "1"])
        .fails(6, "another wait for b in c is already running");
    chat.post("c", "a", "done");
    finish(first, Duration::from_secs(8)).ok();
    // The lock went with the process.
    chat.run(&["wait", "c", "--as", "b", "--timeout", "0"])
        .fails(4, "within 0s");
}

#[test]
fn wait_ends_when_the_channel_is_deleted() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    chat.run(&["delete", "c"]).ok();
    finish(waiting, Duration::from_secs(8)).fails(5, "channel c was deleted");
}

#[test]
fn wait_ends_when_the_channel_is_recreated() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    fs::remove_file(chat.channel("c")).unwrap();
    chat.join("c", &["a"]);
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");
}

#[test]
fn wait_times_out() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let start = Instant::now();
    chat.run(&["wait", "c", "--as", "b", "--timeout", "1"])
        .fails(4, "within 1s");
    assert!(start.elapsed() >= Duration::from_secs(1));
}

#[test]
fn wait_needs_a_channel_and_membership() {
    let chat = Chat::new();
    chat.run(&["wait", "nope", "--as", "a"])
        .fails(1, "no channel nope");
    chat.join("c", &["a"]);
    chat.run(&["wait", "c", "--as", "b"])
        .fails(1, "b has not joined c");
}

#[test]
fn a_recreated_channel_ignores_old_cursors() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    fs::remove_file(chat.channel("c")).unwrap();
    let run = chat.run(&["join", "c", "--as", "a"]);
    assert!(run.ok().stdout().contains("participants: a\n"));
    chat.run(&["read", "c", "--as", "b"])
        .fails(1, "b has not joined c");
    chat.run(&["join", "c", "--as", "b"]).ok();
}

#[test]
fn log_prints_history_without_touching_cursors() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "one");
    let log = chat.run(&["log", "c"]);
    assert!(
        log.ok()
            .stdout()
            .starts_with("channel c · origin ~ · created by a · ")
    );
    assert!(log.stdout().contains("\n\n#1 a → everyone · "));
    assert!(log.stdout().ends_with("\none\n"));
    let raw = chat.run(&["log", "c", "--json"]);
    assert_eq!(
        raw.ok().stdout(),
        fs::read_to_string(chat.channel("c")).unwrap()
    );
    assert!(
        chat.run(&["read", "c", "--as", "b"])
            .ok()
            .stdout()
            .contains("one")
    );
    chat.run(&["log", "nope"]).fails(1, "no channel nope");
}

#[test]
fn list_shows_channels_and_unread_counts() {
    let chat = Chat::new();
    assert_eq!(chat.run(&["list"]).ok().stdout(), "no channels\n");
    assert_eq!(chat.run(&["list", "--json"]).ok().stdout(), "");
    chat.join("beta", &["a", "b"]);
    chat.join("alpha", &["a"]);
    chat.post("beta", "a", "x");
    fs::write(chat.dir.join("Not-A-Channel"), "").unwrap();
    fs::create_dir(chat.dir.join("folder")).unwrap();

    let list = chat.run(&["list", "--as", "b"]);
    let lines: Vec<_> = list.ok().stdout().lines().map(str::to_owned).collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("alpha  ~  0 msgs  last "));
    assert!(lines[0].ends_with("participants: a"));
    assert!(lines[1].starts_with("beta  ~  1 msgs  last "));
    assert!(lines[1].ends_with("participants: a, b  1 unread"));

    let json = chat.run(&["list", "--json", "--as", "a"]);
    let rows: Vec<serde_json::Value> = json
        .ok()
        .stdout()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows[1]["channel"], "beta");
    assert_eq!(rows[1]["messages"], 1);
    assert_eq!(rows[1]["unread"], 0);
    assert_eq!(rows[1]["participants"], serde_json::json!(["a", "b"]));
    assert_eq!(rows[1]["origin"], chat.dir.display().to_string());
}

#[test]
fn delete_removes_the_channel_and_cursors() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    assert_eq!(chat.run(&["delete", "c"]).ok().stdout(), "deleted c\n");
    assert!(!chat.channel("c").exists());
    assert!(!chat.dir.join(".cursors/c").exists());
    chat.run(&["delete", "c"]).fails(1, "no channel c");
}

#[test]
fn names_are_validated() {
    let chat = Chat::new();
    for bad in ["Upper", "under_score", "", &"x".repeat(41), "dot.ted"] {
        chat.run(&["join", "c", "--as", bad])
            .fails(2, "must be 1-40 characters");
        chat.run(&["join", bad, "--as", "a"])
            .fails(2, "must be 1-40 characters");
    }
    chat.run(&["join", &"x".repeat(40), "--as", "a-1"]).ok();
}

#[test]
fn help_prints_the_protocol() {
    let chat = Chat::new();
    let help = chat.run(&["help"]);
    assert!(
        help.ok()
            .stdout()
            .starts_with("agent-chat: talk to other agent sessions")
    );
    assert!(help.stdout().contains("run_in_background"));
}

#[test]
fn the_default_root_is_under_home() {
    let chat = Chat::new();
    let home = chat.dir.join("home");
    let run = chat
        .command(&["join", "c", "--as", "a"])
        .env_remove("AGENT_CHAT_DIR")
        .env("HOME", &home)
        .output()
        .unwrap();
    Run(run).ok();
    assert!(Path::new(&home).join(".agents/chat/c").is_file());

    let run = chat
        .command(&["list"])
        .env_remove("AGENT_CHAT_DIR")
        .env("HOME", "")
        .output()
        .unwrap();
    Run(run).fails(1, "HOME is not set; pass --dir");
}

#[test]
fn timestamps_are_utc_seconds_shown_in_local_time() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    chat.post("c", "a", "x");
    let ts = chat.messages("c")[0]["ts"].as_str().unwrap().to_owned();
    assert_eq!(ts.len(), 20, "{ts}");
    assert!(ts.starts_with("20") && ts.ends_with('Z'), "{ts}");
    assert_eq!(&ts[10..11], "T");
    // The tests run with TZ=UTC.
    let shown = format!("#1 a → everyone · {} {}\n", &ts[..10], &ts[11..16]);
    assert!(chat.run(&["log", "c"]).ok().stdout().contains(&shown));
}

#[test]
fn origins_shorten_home_only_on_a_path_boundary() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    let dir = chat.dir.display().to_string();
    let list = |home: &str| Run(chat.command(&["list"]).env("HOME", home).output().unwrap());
    assert!(list(&dir).ok().stdout().starts_with("c  ~  "));
    let full = format!("c  {dir}  ");
    assert!(list(&dir[..dir.len() - 1]).ok().stdout().starts_with(&full));
    assert!(list("").ok().stdout().starts_with(&full));
}

#[test]
fn unreadable_files_are_errors_not_absences() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    fs::create_dir(chat.channel("d")).unwrap();
    chat.run(&["log", "d"]).fails(1, "cannot read channel d");
    chat.run(&["post", "d", "--as", "a", "x"])
        .fails(1, "cannot open channel d");
    chat.run(&["delete", "d"]).fails(1, "cannot open channel d");
    fs::create_dir_all(chat.dir.join(".cursors")).unwrap();
    fs::write(chat.dir.join(".cursors/e"), "").unwrap();
    chat.run(&["delete", "e"]).fails(1, "cannot delete e");
    fs::create_dir(chat.dir.join(".cursors/c/b")).unwrap();
    chat.run(&["read", "c", "--as", "b"])
        .fails(1, ".cursors/c/b");
}

#[test]
fn list_copes_with_missing_cursors_and_root() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    fs::remove_dir_all(chat.dir.join(".cursors")).unwrap();
    assert!(
        chat.run(&["list"])
            .ok()
            .stdout()
            .ends_with("participants: none\n")
    );
    fs::write(chat.dir.join(".cursors"), "").unwrap();
    chat.run(&["list"]).fails(1, ".cursors/c");

    let missing = chat.dir.join("missing");
    let run = chat
        .command(&["list"])
        .env("AGENT_CHAT_DIR", &missing)
        .output()
        .unwrap();
    assert_eq!(Run(run).ok().stdout(), "no channels\n");
    let file = chat.dir.join(".cursors");
    let run = chat
        .command(&["list"])
        .env("AGENT_CHAT_DIR", &file)
        .output()
        .unwrap();
    Run(run).fails(1, ".cursors");
}

#[test]
fn delete_removes_leftover_cursors_of_a_vanished_channel() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    fs::remove_file(chat.channel("c")).unwrap();
    chat.run(&["delete", "c"]).ok();
    assert!(!chat.dir.join(".cursors/c").exists());
}

#[test]
fn wait_ends_when_the_channel_is_replaced() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.join("d", &["a"]);
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    fs::rename(chat.channel("d"), chat.channel("c")).unwrap();
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");
}

#[test]
fn wait_ends_when_a_held_open_channel_is_deleted_or_renamed() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let _held = File::open(chat.channel("c")).unwrap();
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    fs::remove_file(chat.channel("c")).unwrap();
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");

    chat.join("d", &["a", "b"]);
    let _held = File::open(chat.channel("d")).unwrap();
    let waiting = chat.spawn(&["wait", "d", "--as", "b", "--timeout", "5"]);
    settle();
    fs::rename(chat.channel("d"), chat.dir.join("elsewhere")).unwrap();
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");
}

#[test]
fn a_post_racing_a_delete_is_not_written_to_the_deleted_file() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    let held = File::open(chat.channel("c")).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let posting = chat.spawn(&["post", "c", "--as", "a", "x"]);
    settle();
    fs::remove_file(chat.channel("c")).unwrap();
    drop(held);
    finish(posting, Duration::from_secs(8)).fails(1, "no channel c");
}

#[test]
fn a_post_racing_a_recreation_lands_in_the_new_channel() {
    let chat = Chat::new();
    chat.join("c", &["a"]);
    let held = File::open(chat.channel("c")).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let posting = chat.spawn(&["post", "c", "--as", "a", "x"]);
    settle();
    fs::remove_file(chat.channel("c")).unwrap();
    chat.join("c", &["a"]);
    drop(held);
    finish(posting, Duration::from_secs(8)).ok();
    assert_eq!(chat.messages("c")[0]["body"], "x");
}

/// User plus system CPU time of a process, in clock ticks.
fn cpu_ticks(pid: u32) -> u64 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let after_name = &stat[stat.rfind(')').unwrap() + 2..];
    let fields: Vec<&str> = after_name.split(' ').collect();
    // utime and stime are fields 14 and 15; the slice starts at field 3.
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}

#[test]
fn wait_sleeps_between_events() {
    let chat = Chat::new();
    chat.join("c", &["a", "b", "d"]);
    let mut waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    chat.run(&["post", "c", "--as", "a", "--to", "d", "not for b"])
        .ok();
    sleep(Duration::from_secs(1));
    assert_running(&mut waiting);
    let ticks = cpu_ticks(waiting.id());
    chat.post("c", "a", "for everyone");
    finish(waiting, Duration::from_secs(8)).ok();
    assert!(ticks < 20, "wait spun for {ticks} ticks");
}

#[test]
fn a_line_torn_inside_a_utf8_sequence_is_ignored_then_repaired() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    chat.post("c", "a", "whole →");
    let arrow = "→".as_bytes();
    let mut torn = br#"{"seq":2,"from":"a","to":[],"ts":"x","body":""#.to_vec();
    torn.extend_from_slice(&arrow[..2]);
    fs::OpenOptions::new()
        .append(true)
        .open(chat.channel("c"))
        .unwrap()
        .write_all(&torn)
        .unwrap();
    assert!(chat.run(&["log", "c"]).ok().stdout().contains("whole →"));
    chat.post("c", "b", "next");
    let messages = chat.messages("c");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["body"], "next");
}

#[test]
fn post_prints_the_message_as_json_when_asked() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let run = chat.run(&["post", "c", "--as", "a", "--json", "hi"]);
    let line: serde_json::Value = serde_json::from_str(run.ok().stdout().trim()).unwrap();
    assert_eq!(line["seq"], 1);
    assert_eq!(line["body"], "hi");
    let forced = chat.run(&["post", "c", "--as", "b", "--json", "--force", "x"]);
    let line: serde_json::Value = serde_json::from_str(forced.ok().stdout().trim()).unwrap();
    assert_eq!(line["seq"], 2);
    assert!(
        forced
            .stderr()
            .contains("1 unread message from a left unread")
    );
}

#[test]
fn wait_ends_when_a_held_open_channel_is_replaced_from_outside() {
    let chat = Chat::new();
    let other = Chat::new();
    chat.join("c", &["a", "b"]);
    other.join("c", &["a"]);
    let _held = File::open(chat.channel("c")).unwrap();
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    fs::rename(other.channel("c"), chat.channel("c")).unwrap();
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");
}

#[test]
fn wait_ends_when_the_channels_folder_moves_or_goes() {
    let chat = Chat::new();
    chat.join("c", &["a", "b"]);
    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    let moved = chat.dir.with_extension("moved");
    fs::rename(&chat.dir, &moved).unwrap();
    let run = finish(waiting, Duration::from_secs(8));
    fs::rename(&moved, &chat.dir).unwrap();
    run.fails(5, "was deleted");

    let waiting = chat.spawn(&["wait", "c", "--as", "b", "--timeout", "5"]);
    settle();
    fs::remove_dir_all(&chat.dir).unwrap();
    finish(waiting, Duration::from_secs(8)).fails(5, "was deleted");
}

#[test]
fn origin_is_the_git_worktree_root() {
    let chat = Chat::new();
    let repo = chat.dir.join("repo");
    fs::create_dir_all(repo.join("sub")).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    let run = chat
        .command(&["join", "c", "--as", "a"])
        .current_dir(repo.join("sub"))
        .output()
        .unwrap();
    Run(run).ok();
    let header = fs::read_to_string(chat.channel("c")).unwrap();
    let header: serde_json::Value = serde_json::from_str(header.lines().next().unwrap()).unwrap();
    assert_eq!(
        header["origin"],
        fs::canonicalize(&repo).unwrap().display().to_string()
    );
}
