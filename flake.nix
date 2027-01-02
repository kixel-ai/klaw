{
  description = "klaw: exhaustive, breadth-first model checker for pure Rust state machines";

  # Kixel Quest's binary cache, which quest.toml opts this repository into.
  nixConfig = {
    extra-substituters = [ "https://nix.kixel.quest" ];
    extra-trusted-public-keys = [ "nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY=" ];
  };

  inputs = {
    # quest's nixpkgs, so every repository's dev shell gets the same C compiler and mbx
    # shares build scripts, proc-macros, and the crates built on them across repositories.
    nixpkgs.follows = "quest/nixpkgs";
    # The quest CLI and `lib.mkFlake`, which builds the dev shell and serves the quest guide and
    # skills the stubs in .claude/skills call. `nix flake update quest` upgrades them.
    quest.url = "github:kixel-ai/quest";
    # Includes LLVM for hosted tests on ARM64 and the Rattle pins for both provers.
    snek = {
      url = "github:kixel-ai/snek/157cfe5a1630f6bee08a5e1969dc14da9aa0bf0e";
      inputs.quest.follows = "quest";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      quest,
      snek,
    }:
    quest.lib.mkFlake {
      inherit self nixpkgs;
      # Only rust-toolchain.toml's components, which CI and release builds also install.
      rust.extensions = [ ];
      perSystem =
        {
          pkgs,
          system,
          mkShell,
          rustToolchain,
          ...
        }:
        {
          shell.packages =
            with pkgs;
            [
              # bench/compare/run.py and site/verify_browser.py are Python.
              (python3.withPackages (pythonPackages: [ pythonPackages.playwright ]))
              ruff
              yq-go # Read the Nightly matrix in release gate fixtures, as on GitHub's Ubuntu runner.
              # `wasm-opt`, for site/build.py.
              binaryen
            ]
            ++ lib.optionals stdenv.hostPlatform.isLinux [
              # Headless Chromium for `just site-browser-check` on Linux CI and hosts.
              chromium
            ];
          # Keep Snek and its LLVM out of unrelated Rust builds and hosted jobs.
          devShells.rattle = mkShell {
            packages = [
              rustToolchain
              pkgs.gitMinimal
              snek.packages.${system}.snek
            ];
          };
          # Miri and ThreadSanitizer ship only with nightly. Keep the pinned nightly and its
          # extra components out of the default shell's stable toolchain.
          devShells.miri = pkgs.mkShell {
            packages = [
              pkgs.flock
              pkgs.just
              pkgs.cargo-nextest
              pkgs.clang
              pkgs.llvmPackages.llvm
              (
                (quest.inputs.rust-overlay.lib.mkRustBin { } pkgs.buildPackages)
                .nightly."2026-12-01".minimal.override
                  {
                    extensions = [
                      "miri"
                      "rust-src"
                    ];
                  }
              )
            ];
          };
        };
    };
}
