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
  };

  outputs =
    {
      self,
      nixpkgs,
      quest,
    }:
    quest.lib.mkFlake {
      inherit self nixpkgs;
      # Only rust-toolchain.toml's components, which CI and release builds also install.
      rust.extensions = [ ];
      perSystem =
        { pkgs, ... }:
        {
          shell.packages =
            with pkgs;
            [
              # bench/compare/run.py and site/verify_browser.py are Python.
              (python3.withPackages (pythonPackages: [ pythonPackages.playwright ]))
              ruff
              # `wasm-opt`, for site/build.py.
              binaryen
            ]
            ++ lib.optionals stdenv.hostPlatform.isLinux [
              # Headless Chromium for `just site-browser-check` on Linux CI and hosts.
              chromium
            ];
          # Miri and ThreadSanitizer ship only with nightly. Keep the pinned nightly and its
          # extra components out of the default shell's stable toolchain.
          devShells.miri = pkgs.mkShell {
            packages = [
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
