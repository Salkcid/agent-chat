# The agent-chat CLI.
{ lib, rustPlatform, git }:

rustPlatform.buildRustPackage {
  pname = "agent-chat";
  version = (lib.importTOML ./Cargo.toml).package.version;

  # Only the files cargo reads, so editing the flake or docs reuses the build.
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./src ./tests ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  # A test checks that a channel's origin is its git worktree root.
  nativeCheckInputs = [ git ];

  meta = {
    description = "Append-only chat channels between agent sessions in any harness";
    license = lib.licenses.mit;
    mainProgram = "agent-chat";
    platforms = lib.platforms.linux;
  };
}
