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

# Run the state-matching benchmark harness; see bench/state-matching/README.md.
bench *args:
    python3 bench/state-matching/run.py {{ args }}

# Compare klaw's verdicts against TLC's on small random graphs, with `TLC_JAR` or `tlc` if installed, else from nixpkgs.
tlc-oracle:
    #!/usr/bin/env bash
    set -euo pipefail
    oracle=(cargo test --locked --test tlc_oracle -- --ignored --nocapture)
    if [[ -z "${TLC_JAR:-}" ]] && ! command -v tlc >/dev/null; then
        oracle=(nix shell --inputs-from . nixpkgs#tlaplus -c "${oracle[@]}")
    fi
    "${oracle[@]}"

# Prove the standalone pure-Rattle checker and compare it with Rust on the same graphs.
rattle-parity:
    #!/usr/bin/env bash
    set -euo pipefail
    if command -v snek >/dev/null; then
        snek_bin=(snek)
    else
        snek_bin=(nix shell github:kixel-ai/rattle2/1709c117fae31a8f712789c4afc199338a66ea87#snek -c snek)
    fi
    "${snek_bin[@]}" toolchain
    "${snek_bin[@]}" prove klaw
    "${snek_bin[@]}" prove --tests klaw
    "${snek_bin[@]}" prove --executable klaw_parity
    cargo test --locked --test rattle_parity -- --ignored --nocapture
    bash rattle/test_external.sh "${snek_bin[@]}"

# Check the cold-start agent eval's reference solutions against this checkout; see eval/cold-start/README.md.
eval-check:
    python3 eval/cold-start/run.py --verify-reference

# Assemble klaw.kixel.me and isolate the vector mascot from the shared logo.
site:
    python3 site/build.py

# Publish the static site to its Cloudflare custom domain.
deploy-site: site
    nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy

# Redirect the old domain only after the new site is live.
deploy-redirect:
    nix shell --inputs-from . nixpkgs#wrangler -c wrangler deploy --config wrangler-redirect.jsonc

# Apply formatters without changing program behavior.
fix:
    quest fmt
    cargo shear --fix
    cargo sort --workspace --no-format
