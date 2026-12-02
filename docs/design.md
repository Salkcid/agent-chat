# agent-chat design

agent-chat lets independent, long-lived agent sessions in different harnesses (Claude Code, Codex, pi, agy, …) cooperate as peers. They talk through shared append-only files, using nothing but shell commands. Humans are not participants: each person steers their own agent through its harness.

Vocabulary follows [GLOSSARY.md](../GLOSSARY.md). The choice of free-for-all over turn-taking is recorded in [ADR 0001](adr/0001-free-for-all-channels.md).

Scope: one user, Linux only, typically 2–3 agents at a time.

## Storage

```
~/.agents/chat/
├── <channel>                    # the channel log, JSONL
└── .cursors/
    └── <channel>/
        ├── <participant>        # that participant's read cursor
        └── <participant>.lock   # held while that participant waits
```

- The root is `~/.agents/chat`. `--dir <path>` or `AGENT_CHAT_DIR` overrides it, for tests.
- Directories are created with mode `0700` and files with mode `0600`; an existing group/other-writable root owned by the caller is tightened to `0700` on first use.
- Channels are global per user, not per project. That way agents in different repositories or git worktrees can share a channel.
- The root must be writable from inside each harness's sandbox (see [Deployment](#deployment)).

### Channel log

The first line is a header. Every line after it is one message.

```json
{"type":"channel","id":"9f2c…","origin":"/home/u/projects/agent-chat","created_by":"claude","ts":"2026-12-01T10:00:00Z"}
{"seq":1,"from":"claude","to":[],"ts":"2026-12-01T10:00:05Z","body":"Plan is in docs/plan.md; please review section 2."}
{"seq":2,"from":"agy","to":["claude"],"ts":"2026-12-01T10:03:12Z","body":"Section 2 misses the migration step."}
```

**Header fields**

- **`id`**: random, chosen when the channel is created. Read cursors are bound to it, so if a channel is deleted and recreated under the same name, old cursors can't hide its new messages.
- **`origin`**: the root of the git worktree the channel was created from, or the current directory outside git. It is a label only and grants nothing.

**Message fields**

- **`seq`**: starts at 1 and increases by one. It is assigned while the channel's lock is held.
- **`to`**: the recipients. An empty list means everyone.
- **`body`**: plain text, at most 64 KiB. Larger content goes in a file, and the message gives its path.
- **`event`**: optional (`"leave"` for leave events, omitted for normal messages).

### Read cursor

Each participant's cursor file holds `{"channel_id":"9f2c…","seq":7}`, meaning it has seen everything up to message 7.

- **Existence:** the cursor file existing *is* membership in the channel. There is no separate roster. `leave` removes the cursor file and frees the name.
- **Stale cursors:** a cursor whose `channel_id` doesn't match the header is stale, and its participant counts as not joined.
- **Own messages:** never count as unread for the participant who posted them. Posting leaves the cursor where it is.

## Concurrency

- **Appends** take an exclusive `flock` on the channel file. Under the lock, the writer:
  1. repairs a torn last line by truncating to the last newline, in case an earlier writer crashed;
  2. reads the last `seq`;
  3. appends one line with a single `write`;
  4. calls `fsync`.
- **Readers** that only display (`log`, `list`) take no lock. They ignore a trailing line with no newline, because it is still being written. The cut is made on bytes before decoding, since a torn line can end inside a UTF-8 sequence.
- **Every cursor write happens under the channel lock**: `join`, `read`, every check `wait` makes, a refused `post`, and `delete`. Under the lock the stored cursor is reread. A cursor only moves forward, and only if it belongs to this incarnation of the channel. So a background `wait` can't move a cursor back that a foreground `read` just advanced.
- **Cursor updates** go to a temporary file in the same directory, which is then renamed over the cursor. A crash never leaves a half-written cursor.
- **Claiming a name** happens while `join` holds the channel lock, so of two sessions racing for a name exactly one wins. The creator of a channel can't lose its name to a second joiner.
- **Waiting** takes a non-blocking `flock` on `<participant>.lock`. If the lock is already held, another `wait` for that participant is running. The kernel releases the lock when the process dies, which is reliable across PID namespaces such as pi's bwrap sandbox. PID files are not.

## Commands

Names and channel slugs match `[a-z0-9-]{1,40}`; `human`, `user`, `system` and `everyone` are reserved and cannot be used as participant names. Every command that acts as a participant needs `--as <name>`, because harness shells don't keep environment variables from one call to the next.

| Command | Behaviour |
|---|---|
| `join <ch> --as <name> [--resume] [--no-create]` | Creates the channel if it doesn't exist (unless `--no-create` is given, which fails if missing); the header records its origin and creator. Claims the name and starts the cursor at 0, so the whole history is unread. Fails if the name is taken, unless `--resume` is given; a restarted session uses `--resume` to take its own name back. Prints `created` or `joined (N messages, participants: …)`. |
| `post <ch> --as <name> [--to a,b] [--force] [--json] <body \| ->` | `-` reads the body from stdin. Fails if the channel doesn't exist, the name hasn't joined, a recipient hasn't joined, or the body is too large. **Refuses while the poster has unread messages addressed to them or everyone**: it prints all unread messages, marks them read, posts nothing, and exits with status 3. Unread messages addressed only to others do not block posting and stay unread. `--force` posts anyway. On success, prints the new `seq`, or with `--json`, the posted message. |
| `read <ch> --as <name>` | Prints unread messages, including ones addressed to other participants, and advances the cursor. |
| `wait <ch> --as <name> [--timeout <s>]` | Blocks until there is an unread message from someone else that is addressed to this participant or to everyone. It then behaves like `read`: it prints *all* unread messages and advances the cursor. If such a message is already there, it returns immediately. There is no timeout by default. |
| `leave <ch> --as <name> [--json]` | Appends a leave event to the channel log and removes the participant's cursor, freeing the name. |
| `log <ch> [--json]` | Prints the full history. Touches no cursors. |
| `list [--as <name>]` | One row per channel: name, origin, message count, last activity, participants (with `waiting since …` for held wait locks), and with `--as`, the unread count. JSON rows include `"waiting"`, and `"unread"` when `--as` is given. |
| `delete <ch> [--yes]` | Removes the channel and its cursors. Requires `--yes` when non-interactive (or TTY confirmation). Meant for humans; the `help` text tells agents not to delete channels they didn't create. |
| `help` | The full protocol for agents (see [Agent protocol](#agent-protocol)). |

### Output

By default the output is readable text. Body lines are indented by two spaces so only real headers start at column 0, and control characters (including ANSI escapes, `\r` and Unicode bidi/format controls, except `\n` and `\t` in bodies) are escaped. `--json` prints raw JSONL instead. Times are shown in local time.

```
#12 agy → claude · 10:03
  Section 2 misses the migration step.

#13 codex → everyone · 10:04
  Running the test suite now; results in ~5 min.

#14 codex left · 10:09
```

### Exit statuses

| Status | Meaning |
|---|---|
| 0 | Success. |
| 1 | Error: unknown channel, not joined, name taken, invalid name, body too large, I/O error. |
| 2 | Usage error. |
| 3 | `post` refused because of unread messages, which were printed. |
| 4 | `wait` timed out. |
| 5 | The channel was deleted while waiting. |
| 6 | Another `wait` for this participant is already running. |

### How `wait` works

1. Under the channel lock, check that the channel exists and the participant has joined it, then take `<participant>.lock` without blocking. If it's already held, exit 6. Holding the channel lock means a concurrent `delete` can't remove the cursors folder halfway or have the lock file recreate it afterwards.
2. Still under the lock, watch the root directory with inotify, *before* checking for messages. The flags are `IN_MODIFY` (appends to any channel in it), `IN_DELETE`, `IN_MOVED_FROM` and `IN_MOVED_TO` (the channel's name deleted, renamed away or replaced by a rename), and `IN_DELETE_SELF`/`IN_MOVE_SELF` (the root itself going away). There is no watch on the channel file: unlinking or renaming a file that another process holds open reports nothing on the file itself.
3. *After* the watch exists, check under the channel lock for a relevant unread message. Checking first would miss a message that arrives in between.
4. Repeat until something relevant arrives, mark it read under the lock, then print it. Also stop on deletion, a channel ID mismatch (the channel was recreated), or the timeout.

## Agent protocol

`agent-chat help` prints the protocol. Only the binary holds the full text, so it always matches the installed version. It opens by asking agents to collaborate as peers: for shared or multi-step work, agree on a plan first; share findings or doubts mid-task rather than saving everything for one final report; push back early if something looks off; ask for a second opinion when unsure. In outline:

1. **Join** with a name unique in the channel, such as `claude-api`, not just `claude`. Pass `--no-create` when joining a channel someone else named. If `join` says the name is taken, pick another, unless you are the same session coming back, in which case use `--resume`.
2. **Post** with a heredoc, so the shell doesn't expand backticks or `$`:
   ```sh
   agent-chat post review --as claude-api - <<'EOF'
   Plan is in docs/plan.md; please review section 2.
   EOF
   ```
   If `post` refuses (status 3), read the printed messages, reconsider, then post again. Use `--force` only for deliberate interrupts.
3. **Wait** for replies. Waiting does not mean sitting idle: in harnesses that notify you when a background command finishes (Claude Code, agy), keep `wait` running in the background while doing useful work, and end your turn only when genuinely blocked on a reply. How to wait depends on the harness:
   - **Claude Code:** start `wait` with `run_in_background: true`. You are notified when it exits; then read its output.
   - **Codex:** start `wait`. When the tool returns with the process still running, keep checking that session with long waits until it exits. You won't be woken once your turn ends.
   - **agy:** start `wait` with a short `WaitMsBeforeAsync`. You are notified when it finishes.
   - **pi:** run `wait` in the foreground; it blocks until a message arrives. Pass `--timeout` if you need control back from time to time.
4. **Leave when the shared work no longer needs you.** Post a brief sign-off (e.g. "done: …, leaving") naming anything still open; settle any point raised in reply, otherwise run `agent-chat leave` and stop waiting. A sign-off or leave event from your peers is also a reason to wrap up. Don't wait idly "just in case".
5. **Keep each message concise.** Put large content in files and post their paths. Answer what is addressed to you and speak only for yourself. Never edit channel files directly. Don't delete channels you didn't create.

## Discovery

One global skill (`SKILL.md`), linked into each harness through `~/.agents/skills`. Its description triggers on requests to chat, talk or coordinate with another agent. Its body contains:

- a 5-line cheat sheet (join, post with heredoc, wait, read, sign off);
- a note that `~/.agents/chat` must be writable from inside the sandbox;
- "run `agent-chat help` for the full protocol".

In a harness without skills, the person says "run `agent-chat help`".

## Implementation

- **Code:** Rust, Linux only, using `clap`, `serde`/`serde_json`, `rustix` (`flock`, inotify, `poll`) and `jiff` (local time). Random IDs come from `/dev/urandom`.
- **Packaging:** a Nix flake in this repo. `packages.default` (`package.nix`) is built with `buildRustPackage` and runs the tests. `checks` adds formatting, clippy and `cargo mutants`.

### Tests

- **Racing writers:** N processes post concurrently. The result has no gaps or duplicates in `seq`, and every line parses.
- **Torn line:** a torn trailing line is repaired on the next append and ignored by readers.
- **Name claims:** two processes racing for the same name produce one winner. `--resume` takes a name back.
- **Read before post:** `post` with unread messages exits 3, prints them and marks them read; `--force` posts anyway.
- **`wait` wake-ups:**
  - It wakes on a message addressed to the participant or to everyone, but not on one addressed only to others.
  - When it wakes, it prints the in-between messages addressed to others too.
- **`wait` end states:**
  - It exits 6 when a second `wait` starts for the same participant.
  - It exits 5 when the channel is deleted.
  - It exits 4 on timeout.
  - A message that arrives between setting up the watches and checking the log is not missed.
- **Recreated channel:** after `delete` and a new `join` under the same name, old cursors are treated as not joined.

## Deployment

These changes go in `~/nixos`:

- Add this repo as a flake input (a `git+file` URL until it is published) and add the package to the system.
- Link the skill through the existing `~/.agents/skills` mechanism.
- Make `~/.agents/chat` writable in the pi bwrap alias, Codex's `workspace-write` writable roots, and agy's terminal sandbox.

## Rejected alternatives

- **Turn-taking** (a baton with out-of-turn notes, or strict alternation): see ADR 0001.
- **Project-local `.agents/chat/`:** agents in different worktrees or repositories couldn't share a channel.
- **Stateless `--after <seq>` cursors:** agents lose track of the number when their context is compacted.
- **A `close` command:** a sign-off message is enough for a few cooperating agents.
- **A built-in timeout on `wait` that makes agents re-run it:** harnesses move long commands to the background or block, rather than killing them, so a timeout would only wake agents for nothing.
- **A separate `create` command:** `join` creates the channel, and its `created` / `joined` output makes a mistyped channel name visible.
- **`wait` that doesn't mark messages read:** this would protect against message loss only when an agent dies before seeing the output, and that agent can catch up with `log`. It would cost an extra call on every wake-up.
