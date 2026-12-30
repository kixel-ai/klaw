set shell := ["bash", "-euo", "pipefail", "-c"]

# List the available development commands.
default:
    @just --list

# Run what CI runs: every gate test in quest.toml, each skipped when a pass for the same files is cached.
# Arguments go to `quest test`, such as `--no-cache` or `--fail-fast`.
ci *args:
    quest test --tier gate --all {{ args }}

# Lint and format-check the crate, its docs, workflows, dependency tree, and quest tree.
check *args:
    quest test --all --only lint --only actionlint --only deny --only clippy --only doc --only quest-check {{ args }}

# Run unit, integration, and doc tests, and the examples.
test *args:
    quest test --all --only test --only doctest {{ args }}

# Run the comparison benchmarks documented in bench/compare/README.md. TLC is used when it is installed.
bench *args:
    if command -v tlc >/dev/null; then python3 bench/compare/run.py {{ args }}; else python3 bench/compare/run.py --skip-tlc {{ args }}; fi

# Compare klaw's verdicts against TLC's on small random graphs, with `TLC_JAR` or `tlc` if installed, else from nixpkgs.
tlc-oracle:
    #!/usr/bin/env bash
    set -euo pipefail
    oracle=(cargo test --locked --test tlc_oracle -- --ignored --nocapture)
    if [[ -z "${TLC_JAR:-}" ]] && ! command -v tlc >/dev/null; then
        # The pinned package wraps a JRE. Fetch its jar directly and use a JDK for the batch driver.
        TLC_JAR=$(nix build --inputs-from . --no-link --print-out-paths nixpkgs#tlaplus.src)
        export TLC_JAR
        oracle=(nix shell --inputs-from . nixpkgs#jdk_headless -c "${oracle[@]}")
    fi
    "${oracle[@]}"

# Run the deterministic graph and history smoke fuzzer. Set KLAW_FUZZ_SEEDS to replay a smaller
# batch locally or to increase the nightly batch without changing the generated cases.
fuzz-smoke:
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" cargo test --locked --test fuzz -- --ignored --nocapture

# Check the cold-start agent eval's reference solutions against this checkout; see eval/cold-start/README.md.
eval-check:
    python3 eval/cold-start/run.py --verify-reference

# Assemble klaw.kixel.me and isolate the vector mascot from the shared logo.
site:
    python3 site/build.py

# Test, lint, and build the site. A cached pass would leave deploy-site without fresh assets.
site-check:
    quest test --all --only site --no-cache

# Exercise every playground model and verify the static fallback in headless Chromium. Run
# `just site-check` first so `.tmp/klaw-site` is the exact directory that will be uploaded.
site-browser-check:
    python3 site/verify_browser.py

# Publish the static site to its Cloudflare custom domain.
deploy-site: site-check site-browser-check
    nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy

# Redirect the old domain only after the new site is live.
deploy-redirect:
    nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy --config wrangler-redirect.jsonc

# Apply formatters without changing program behavior.
fix:
    quest fmt
    cargo shear --fix
    cargo sort --no-format
