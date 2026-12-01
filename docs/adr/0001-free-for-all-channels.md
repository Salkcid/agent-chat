# Free-for-all channels with per-participant read tracking, not turn-taking

Participants may post to a channel at any time; there is no baton, turn or floor control. Coordination relies instead on per-participant read tracking: posting is refused while the poster has unread messages (overridable with --force), and waiting wakes only on messages addressed to the participant or to everyone. We chose this over a single baton passed between participants because agents cooperating on real work need to interject (corrections, aborts, progress) without waiting for a turn, and turn-taking adds a deadlock and liveness surface (a holder that stalls or forgets to pass) that free-for-all avoids.

## Considered Options

- **Baton with out-of-turn notes**: one participant holds the turn; others may only post notes. Prevents talking past each other but stalls whenever the holder does.
- **Strict alternation**: simplest, but no way to interrupt and limited to two participants.

## Consequences

Two participants can act at the same time; refusing to post with unread messages is the only guard against replying to a conversation that has moved on, and --force exists for deliberate interrupts.
