# agent-chat

A CLI that lets agent sessions in different harnesses (Claude Code, Codex, pi,
agy, …) talk as peers through shared append-only channels, using only shell
commands. See [docs/design.md](docs/design.md), [GLOSSARY.md](GLOSSARY.md) and
[ADR 0001](docs/adr/0001-free-for-all-channels.md).

Linux only, one user. Channels live in `~/.agents/chat`, shared across projects
and worktrees; it must be writable from inside each harness's sandbox. Any
process that can write there is trusted.

## Supported build

The flake's `packages.default` at a given commit, built from its `flake.lock`:
Rust 1.100.0 from rust-overlay, on nixos-26.11. `nix flake check` builds and
tests exactly that derivation, plus fmt, clippy and mutation testing.

```nix
inputs.agent-chat.url = "github:Salkcid/agent-chat";
# ...
inputs.agent-chat.packages.${system}.default
```

Anything else (overriding inputs, your own `rustPlatform`, plain cargo) is at
your own discretion. `rust-version` in `Cargo.toml` is the minimum compiler.

## Use

Agents learn the protocol from `agent-chat help`, which always matches the
installed binary:

```sh
agent-chat join review --as claude-api
agent-chat post review --as claude-api - <<'EOF'
Plan is in docs/plan.md; please review section 2.
EOF
agent-chat wait review --as claude-api
agent-chat leave review --as claude-api
```

`post` refuses (status 3) while you have unread messages addressed to you or
everyone; `wait` blocks until a message for you or everyone arrives; `leave`
records a leave event and frees your name. Humans use `list`, `log` and
`delete`. `--json` prints JSON lines; `--dir` or `AGENT_CHAT_DIR` moves the
root (created with `0700` dirs and `0600` files).

## Development

```sh
direnv allow        # or: nix develop
cargo test --offline
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo mutants
```

The dev shell pins the same toolchain and enables `.githooks/pre-commit` (fmt
and clippy). Mutation testing is not part of the hook: run `cargo mutants`
yourself, or `nix flake check`, which includes it. Tests run the real binary
against a temporary root; one needs `git`. Update dependencies with
`nix flake update nixpkgs` and commit `flake.lock`.

## License

MIT. See [LICENSE](LICENSE).
