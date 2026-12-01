{
  description = "agent-chat: append-only chat channels between agent sessions";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, rust-overlay, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forSystems = f: nixpkgs.lib.genAttrs systems (system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ rust-overlay.overlays.default ];
          };
        in
        # Keep in step with rust-version in Cargo.toml. To upgrade, bump both
        # (and `nix flake update rust-overlay` if it lacks the new release).
        f pkgs (pkgs.rust-bin.stable."1.100.0".default.override {
          extensions = [ "rust-src" "rust-analyzer" ];
        }));
    in
    {
      # Built with the same toolchain as the dev shell and the checks, so the
      # system gets exactly what was tested. Consumers should not make this
      # input follow their nixpkgs: that swaps in their (possibly older) rustc.
      packages = forSystems (pkgs: rust: {
        default = pkgs.callPackage ./package.nix {
          rustPlatform = pkgs.makeRustPlatform { cargo = rust; rustc = rust; };
        };
      });

      devShells = forSystems (pkgs: rust: {
        default = pkgs.mkShell {
          packages = [ rust pkgs.cargo-mutants ];
          # Use the committed hooks; .githooks/pre-commit runs lint and mutants.
          shellHook = ''
            git config core.hooksPath .githooks
          '';
        };
      });

      # `nix flake check` enforces formatting, the [lints] table in Cargo.toml,
      # and that every viable mutant is caught by the test suite.
      # Dependencies are vendored from Cargo.lock so cargo runs offline.
      checks = forSystems (pkgs: rust:
        let
          # Only what cargo reads, so editing docs reuses the checks' results.
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
              ./tests
              ./.cargo
            ];
          };
          vendor = pkgs.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
          check = name: extraInputs: script: pkgs.runCommand "agent-chat-${name}" {
            nativeBuildInputs = [ rust ] ++ extraInputs;
          } ''
            cp -r ${src} src && chmod -R u+w src && cd src
            export CARGO_HOME=$TMPDIR/cargo
            mkdir -p $CARGO_HOME
            cat > $CARGO_HOME/config.toml <<CONFIG
            [source.crates-io]
            replace-with = "vendored-sources"
            [source.vendored-sources]
            directory = "${vendor}"
            CONFIG
            ${script}
            touch $out
          '';
        in
        {
          # The derivation consumers install, including its test run.
          package = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
          lint = check "lint" [ ] ''
            cargo fmt --check
            cargo clippy --offline --all-targets --all-features -- -D warnings
          '';
          mutants = check "mutants" [ pkgs.cargo-mutants pkgs.git ] ''
            cargo mutants --no-shuffle --jobs 4
          '';
        });
    };
}
