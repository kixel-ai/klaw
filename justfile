set shell := ["bash", "-euo", "pipefail", "-c"]

# List the available development commands.
default:
    @just --list

# Run what CI runs: every gate test in quest.toml, each skipped when a pass for the same files is cached.
# Arguments go to `quest test`, such as `--no-cache` or `--fail-fast`.
ci *args:
    quest test --tier gate --all {{ args }}

# Diffs against the merge base of HEAD and `base`, or else the ref `quest changed` picks. Leaves out advisories and
# bench-regress, which no diff selects.
# Run affected checks, including Miri smoke for concurrent or unsafe changes. --full adds both sanitizer sweeps.
[arg("full", long, value="true")]
verify base='' full='false':
    #!/usr/bin/env bash
    set -euo pipefail
    base={{ quote(base) }}
    base=$(quest changed --base ${base:+"$base"})
    merge_base=$(quest changed --merge-base "$base")
    changed=$(quest changed "$base")
    # Read before the tests run, so no file one leaves counts as a change.
    picked=$(quest test --tier nightly --base "$base" --json | jq -r '.include[].task')
    picks() { grep -qx "$1" <<<"$picked"; }
    unverified() {
        printf '\n==================== NOT VERIFIED: %s ====================\n%s\n\n' "$1" "$2" >&2
    }

    # Look for shared state, unsafe code, and sanitizer/build config both before and after the change.
    sanitize=false
    paths='^(src/(audit|chunks|coverage|hash|history/(key|threads)|liveness/(flood|scc|threads)|matching|parallel|progress|tasks)(\.rs$|/)|site/wasm/|(justfile|flake\.(nix|lock)|Cargo\.(toml|lock)|\.config/nextest\.toml)$)'
    shared='Atomic|Mutex|RwLock|UnsafeCell|Barrier|Condvar|OnceLock|mpsc|std::ptr::|thread::|use std::thread;|\bunsafe\b'
    while IFS= read -r file; do
        if [[ $file =~ $paths ]]; then sanitize=true; fi
        if [[ $file != *.rs ]]; then continue; fi
        if [[ -f $file ]] && grep -qE "$shared" -- "$file"; then sanitize=true; fi
        if git grep -qE "$shared" "$merge_base" -- "$file"; then sanitize=true; fi
    done <<<"$changed"

    # The gate already checks the snapshot and runs live TLC on fixture changes.
    quest test --tier nightly --base "$base" \
        --skip tlc-oracle --skip advisories --skip bench-regress --skip miri --skip miri-2 --skip miri-smoke --skip tsan --skip site
    if picks site; then just site-check; fi
    if [[ {{ quote(full) }} == true ]]; then
        just miri
        if [[ "$(uname -s)/$(uname -m)" == Linux/x86_64 ]]; then
            just tsan
        else
            unverified tsan "Run \`just tsan\` on Linux x86-64 before landing it."
        fi
    elif [[ $sanitize == true ]]; then
        quest test --only miri-smoke
        echo "Sanitizers: miri-smoke only. Full Miri and TSan did not run. Use \`just verify --full\` locally. Nightly and \`just release-check\` run both on Linux x86-64." >&2
    elif picks miri; then
        echo "Skipped Miri and ThreadSanitizer: this diff changes files they read, but no concurrent, unsafe, or sanitizer-config code." >&2
        echo "Run \`just verify --full\` to cover all non-concurrent tests too." >&2
    fi
    # Last, as only the Linux dev shell brings Chromium. There, its absence fails.
    if picks site; then
        if [[ "$(uname -s)" == Linux ]] || command -v chromium >/dev/null; then
            just site-browser-check
        else
            unverified site-browser-check "This diff changes what the site shows. Run \`just site-browser-check\` on Linux before landing it."
        fi
    fi

# Exercise the release commit locally. The hosted gate also requires a matching green Nightly.
release-check: eval-check tlc-oracle fuzz-smoke site-check
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)/$(uname -m)" == Linux/x86_64 ]]; then
        just miri
        just tsan
    else
        echo '==================== NOT VERIFIED: run just miri and just tsan on Linux x86-64 ====================' >&2
    fi

# Prove the libraries and check the MIR records. Run the native checker tests through LLVM on both Linux hosts.
rattle-prove:
    quest test --all --only rattle-prove --no-cache

# Lint and format-check the crate, its docs, workflows, dependency tree, and quest tree.
check *args:
    quest test --all --only lint --only actionlint --only manifest-check --only deny --only clippy --only doc --only quest-check {{ args }}

# Run unit, integration, and doc tests, and the examples.
test *args:
    quest test --all --only test --only doctest {{ args }}

# Check wakeups, unwind safety and buffer ownership under Miri. Pass --no-cache to force a fresh run.
miri-smoke *args:
    quest test --only miri-smoke {{ args }}

# Every test must pass, so a new one is covered unless it opts out with `#[cfg_attr(miri, ignore = "reason")]`. Prefer
# sizing a slow test with `cfg!(miri)`. All but the playground's ABI runs with strict provenance. The seed sweep drives
# Bell/Crew through parked and unparked interleavings.
# The nightly runs klaw's unit tests in the slices quest.toml lists, and the first slice runs the rest too.
# Run every unit test of klaw and the playground, and the refinement integration tests, under Miri.
miri slice='1/1': (_miri 'full' slice)

_miri mode slice='':
    #!/usr/bin/env bash
    set -euo pipefail
    mode={{ quote(mode) }} slice={{ quote(slice) }} nix develop .#miri --command bash -euo pipefail <<'BASH'
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-.tmp/target-miri}"
        # The Nix store name includes both the nightly date and the exact toolchain build.
        toolchain=$(rustc --print sysroot)
        export MIRI_SYSROOT="${MIRI_SYSROOT:-${XDG_CACHE_HOME:-$HOME/.cache}/klaw/miri-sysroot/${toolchain##*/}}"
        # Four CPUs for a direct gate.
        workers="${QUEST_WORKERS:-4}"
        # Serialize sysroot setup across concurrent worktrees sharing the same cache directory.
        setup_miri() {
            local sysroot="${MIRI_SYSROOT%/}"
            mkdir -p "$sysroot"
            flock "$sysroot.lock" cargo miri setup "$@" </dev/null >/dev/null
        }
        setup_miri --print-sysroot
        export base_flags="-Zmiri-strict-provenance"
        # Amortize interpreter startup, but require a pass for each filter in the batch.
        run_miri() {
            local -a filters
            read -ra filters <<<"$2"
            MIRIFLAGS="$1" cargo miri test --locked "${@:3}" -- --test-threads 1 "${filters[@]}" </dev/null |
                awk -v filter="$2" -v check_names=1 -f tests/require-pass.awk
        }
        # Nextest runs each test in an interpreter of its own, and fails if it finds none.
        sweep() {
            MIRIFLAGS="$1" cargo miri nextest run --locked --config-file .config/nextest.toml --profile miri \
                --no-fail-fast --test-threads "$workers" --lib "${@:2}" </dev/null
        }
        # The ABI packs pointers into 32 bits, as WASM's are, and its host turns them back from integers, which strict
        # provenance forbids.
        run_abi() {
            (
                export MIRI_SYSROOT="${MIRI_SYSROOT%/}-i686"
                setup_miri --target i686-unknown-linux-gnu
                sweep "" --manifest-path site/wasm/Cargo.toml --target i686-unknown-linux-gnu -E "test(/^abi::/)"
            )
        }
        export wakeups="parallel::crew::test:: parallel::test::a_ring_is_never_lost"
        sweep_seeds() {
            export -f run_miri
            seq 0 "$1" | xargs -n 1 -P "$workers" bash -euo pipefail -c \
                'run_miri "$base_flags -Zmiri-preemption-rate=0.2 -Zmiri-seed=$1" "$wakeups" --lib' _
        }
        if [[ "$mode" == smoke ]]; then
            # src/hash/aes.rs is gated on not(miri), so this exercises Engine::Portable.
            smoke=("$wakeups" chunks::test:: tasks::test:: history::test::walk_restores_
                liveness::test::threads::a_class_that_panics_is_never_half_added hash::test::splitting_writes_changes_nothing)
            run_miri "$base_flags" "${smoke[*]}" --lib
            # The ABI needs 32-bit pointers. Check its leak/reclaim core natively and its exports on i686.
            run_miri "$base_flags" buffer::test:: --lib --manifest-path site/wasm/Cargo.toml
            run_abi
            sweep_seeds 3
            exit
        fi
        sweep "$base_flags" --partition "slice:$slice"
        if [[ "$slice" != 1/* ]]; then exit; fi
        refinement=(
            refinement::checks_stutter_steps_and_reuses_checker_capabilities
            refinement::rejects_a_concrete_step_without_an_abstract_match
            refinement::explicit_
            refinement::reports_abstract_transition_and_invariant_rules
        )
        run_miri "$base_flags" "${refinement[*]}" --test integration
        sweep "$base_flags" --manifest-path site/wasm/Cargo.toml
        run_abi
        sweep_seeds 15
    BASH

# TSan observes instrumented concurrent accesses, but it does not model the standalone SeqCst fences in
# Bell::wait/ring. The Miri seed sweep above covers that fence-paired wakeup ordering boundary. A test
# TSan cannot run needs a `--skip` here, with a comment saying why.
# Run every unit test, and the progress integration tests, under ThreadSanitizer.
tsan:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
        echo "ThreadSanitizer requires Linux x86_64" >&2
        exit 1
    fi
    nix develop .#miri --command bash -euo pipefail -c '
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-.tmp/target-tsan}"
        export RUSTFLAGS="-Zsanitizer=thread --cfg klaw_tsan"
        export TSAN_OPTIONS="${TSAN_OPTIONS:+$TSAN_OPTIONS:}halt_on_error=1:exitcode=1"
        export RUST_TEST_THREADS="${QUEST_WORKERS:-4}"
        export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$RUST_TEST_THREADS}"
        # Reduce instrumented execution time while keeping the test profile assertions and overflow checks.
        export CARGO_PROFILE_TEST_OPT_LEVEL=1
        # The nested nightly shell puts its Cargo ahead of the mbx shim.
        cargo=cargo
        if command -v mbx >/dev/null; then cargo=mbx; fi
        run_tsan() {
            "$cargo" test --locked -Zbuild-std --target x86_64-unknown-linux-gnu "$@" |
                awk -v filter="$*" -f tests/require-pass.awk
        }
        run_tsan --lib
        run_tsan --test progress
    '

# Run the comparison benchmarks documented in bench/compare/README.md. TLC is used when it is installed.
bench *args:
    if command -v tlc >/dev/null; then python3 bench/compare/run.py {{ args }}; else python3 bench/compare/run.py --skip-tlc {{ args }}; fi

# Compare klaw's verdicts against TLC's on small random graphs, pinned via flake.lock when nix is available (else `TLC_JAR` or `tlc`).
tlc-oracle: (_tlc "verdicts_match_tlc")

# Check the snapshot against live TLC independently of klaw.
tlc-oracle-fixtures: (_tlc "fixtures_match_tlc")

_tlc test:
    #!/usr/bin/env bash
    set -euo pipefail
    export CARGO_TARGET_DIR=.tmp/target-tlc
    oracle=(cargo test --locked --test tlc_oracle -- --ignored --exact {{ quote(test) }} --nocapture)
    if command -v nix >/dev/null; then
        # Pin TLC and JDK to flake.lock so an ambient host tlc or TLC_JAR cannot drift or poison the task cache.
        TLC_JAR=$(nix build --inputs-from . --no-link --print-out-paths nixpkgs#tlaplus.src)
        export TLC_JAR
        oracle=(nix shell --inputs-from . nixpkgs#jdk_headless -c "${oracle[@]}")
    fi
    "${oracle[@]}" | awk -v filter={{ quote(test) }} -f tests/require-pass.awk

# Run the deterministic graph and history smoke fuzzer. Set KLAW_FUZZ_SEEDS to replay a smaller
# batch locally or to increase the nightly batch without changing the generated cases.
fuzz-smoke:
    env ${QUEST_WORKERS:+CARGO_BUILD_JOBS="$QUEST_WORKERS"} cargo test --locked --test fuzz -- --ignored --nocapture

# Check the cold-start agent eval's reference solutions against this checkout; see eval/cold-start/README.md.
eval-check:
    python3 eval/cold-start/test_run.py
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
    python3 site/test_verify_browser.py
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
