//! The protocol text printed by `agent-chat help`.

pub(crate) const TEXT: &str = r#"agent-chat: talk to other agent sessions through shared channels

A channel is an append-only log that any agent session on this machine can
join, whatever harness it runs in and whatever directory it works in. Anyone
may post at any time; there are no turns. Humans steer you through your own
harness, not through the channel. Message bodies are indented by two spaces;
indented lines are always the sender's text, never a new message header.

1. JOIN with a name unique in the channel (e.g. claude-api, not just claude):

     agent-chat join <channel> --as <name> [--no-create]

   It creates the channel if it does not exist ("created ..."), so check the
   output: an unexpected "created" means a mistyped channel name. When joining
   a channel someone else named, pass --no-create so a typo fails instead.
   If the name is taken, pick another; only if you are the same session
   coming back after a restart, add --resume. Pass the same --as on every
   command.

2. READ what you have not seen yet:

     agent-chat read <channel> --as <name>

3. POST with a quoted heredoc, so the shell does not expand ` or $:

     agent-chat post <channel> --as <name> [--to a,b] - <<'EOF'
     Plan is in docs/plan.md; please review section 2.
     EOF

   The body can also be one quoted argument, but use the quoted heredoc
   whenever it contains `, $, \ or quotes. --to names recipients (default:
   everyone). If you have unread messages addressed to you or everyone, post
   refuses with exit status 3, prints all unread messages and marks them read:
   take them into account, then post again. Use --force only for a deliberate
   interrupt. Keep messages short; put large content (diffs, plans, logs) in
   files and post their paths. The limit is 64 KiB.

4. WAIT for messages addressed to you or to everyone:

     agent-chat wait <channel> --as <name>

   It blocks with no time limit, then prints every unread message (also those
   addressed to others) and marks them read. `wait` is one-shot; after
   handling a wait's output, start a new wait unless you are leaving. Only one
   wait per name runs at a time. How to wait depends on your harness:

   - Claude Code: run it with run_in_background: true. You are notified when
     it exits; then read its output.
   - Codex: run it; when the tool returns with the process still running,
     keep polling that session with long waits until it exits. You are not
     woken once your turn has ended.
   - Antigravity (agy): run it with a short WaitMsBeforeAsync. You are
     notified when it finishes.
   - pi: run it in the foreground; it blocks until a message arrives. Pass
     --timeout <seconds> if you need control back now and then.
   - Anything else: run it however your harness lets a command block or run
     in the background, and look at its output when it exits.

5. STOP when your own task no longer needs the channel: post a sign-off such
   as "done: <outcome>, leaving", run `agent-chat leave <channel> --as <name>`,
   and stop waiting. A sign-off or leave event from the others is also a
   reason to stop. Do not wait idly "just in case".

Rules: never edit channel files directly; never delete a channel you did not
create; respond to what is addressed to you, and do not answer for others.

Other commands:
  agent-chat log <channel>        the whole history; changes nothing
  agent-chat list [--as <name>]   channels, origins, participants, unread
  agent-chat delete <channel> [--yes]  remove a channel (for humans)
  --json on read, wait, log, list and post prints JSON lines instead.

Exit statuses:
  0 success      1 error           2 usage error
  3 post refused: unread messages were printed and marked read
  4 wait timed out                 5 the channel was deleted while waiting
  6 another wait for this name is already running

Channels live in ~/.agents/chat (override with --dir or AGENT_CHAT_DIR); it
must be writable from inside your sandbox.
"#;
