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
# Run what this branch's diff calls for: affected gate tests, fuzz smoke, the site, Miri, and ThreadSanitizer.
verify base='':
    #!/usr/bin/env bash
    set -euo pipefail
    base={{ quote(base) }}
    base=$(quest changed --base ${base:+"$base"})
    merge_base=$(quest changed --merge-base "$base")
    changed=$(quest changed "$base")
    # Read before the tests run, so no file one leaves counts as a change.
    picked=$(quest test --tier nightly --base "$base" --json | jq -r '.include[].task')
    picks() { grep -qx "$1" <<<"$picked"; }

    # Full Miri and TSan sweeps are slow, so only these paths and files that share state between threads or hold
    # `unsafe`, before or after the change, call for them.
    sanitize=false
    paths='^(src/(parallel|history/threads|liveness/(threads|flood)|history/key|coverage|chunks|tasks|hash/aes)(\.rs$|/)|site/wasm/src/)'
    shared='Atomic|Mutex|RwLock|UnsafeCell|thread::|\bunsafe\b'
    while IFS= read -r file; do
        if [[ $file =~ $paths ]]; then sanitize=true; fi
        if [[ $file != *.rs ]]; then continue; fi
        if [[ -f $file ]] && grep -qE "$shared" -- "$file"; then sanitize=true; fi
        if git grep -qE "$shared" "$merge_base" -- "$file"; then sanitize=true; fi
    done <<<"$changed"

    quest test --tier nightly --base "$base" \
        --skip advisories --skip bench-regress --skip miri --skip tsan --skip site
    if picks site; then just site-check; fi
    if [[ $sanitize == true ]]; then
        just miri
        if [[ "$(uname -s)/$(uname -m)" == Linux/x86_64 ]]; then
            just tsan
        else
            echo >&2
            echo "==================== NOT VERIFIED: ThreadSanitizer ====================" >&2
            echo "This diff changes concurrent or unsafe code, and \`just tsan\` requires" >&2
            echo "linux/x86_64. Run \`just tsan\` on such a host before landing it." >&2
            echo "=======================================================================" >&2
        fi
    elif picks miri; then
        echo "Skipped Miri and ThreadSanitizer: this diff changes files they read, but no concurrent or unsafe code." >&2
        echo "Run \`just miri\` and \`just tsan\` if it changes their recipes, toolchain, or dependencies." >&2
    fi
    # Last, as Chromium is in only the Linux dev shell.
    if grep -q '^site/' <<<"$changed"; then just site-browser-check; fi

# Lint and format-check the crate, its docs, workflows, dependency tree, and quest tree.
check *args:
    quest test --all --only lint --only actionlint --only manifest-check --only deny --only clippy --only doc --only quest-check {{ args }}

# Run unit, integration, and doc tests, and the examples.
test *args:
    quest test --all --only test --only doctest {{ args }}

# Run selected engine, refinement and WASM buffer tests under strict provenance. The
# selected tests cover each guarded module plus panic/unwind paths, and the fixed seed sweep
# repeatedly drives Bell/Crew through parked/unparked interleavings.
miri:
    #!/usr/bin/env bash
    set -euo pipefail
    nix develop .#miri --command bash -euo pipefail <<'BASH'
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-.tmp/target-miri}"
        export MIRI_SYSROOT="${MIRI_SYSROOT:-$PWD/.tmp/miri-sysroot}"
        mkdir -p "$MIRI_SYSROOT"
        cargo miri setup --print-sysroot </dev/null >/dev/null
        base_flags="-Zmiri-strict-provenance"
        preempt_flags="$base_flags -Zmiri-preemption-rate=0.2"
        tests=(
            parallel::test::differential::wide_levels_keep_shortest_paths::
            parallel::test::differential::wide_levels_keep_the_bounded_prefix::
            audit::test::every_difference_is_explained
            chunks::test::
            tasks::test::
            matching::dense::test::a_panicking_clone_adds_nothing_on_collision
            matching::dense::test::splitting_preserves_colliding_keys_and_their_numbers
            tests::threads_report_a_thread_s_own_panic
            tests::threads_report_a_verdict_one_thread_reaches_before_a_panic
            liveness::test::threads::workers_must_agree_on_the_strength_of_a_class
            liveness::test::threads::a_stutter_check_panic_survives_a_successful_replay
            liveness::test::splits_into_the_fair_components_sample
            history::test::walk_matches_fresh_replay_after_each_attempt
            history::test::walk_restores_the_prefix_after_a_panicking_step_or_invariant
            history::test::walk_restores_the_original_panic_even_if_rebuilding_fails
            history::test::empty_offers_buffer_quiet_faults_in_parent_order
            history::test::keyed_parallel_audit_and_find_keep_the_first_witness
            coverage::test::converging_steps_ask_nothing_of_a_bad_state
            coverage::test::random_step_goals_see_only_admitted_states
            hash::test::splitting_writes_changes_nothing
            hash::test::every_input_bit_flips_every_output_bit_evenly
            hash::test::column_differences_do_not_cancel
            hash::test::small_integers_
            parallel::test::a_ring_is_never_lost
            parallel::test::differential::every_end_is_one_threads::
            parallel::test::cut::
            parallel::test::only_coverage_needs_links_on_a_pass
            parallel::test::threads_stay_for_the_whole_pass
            parallel::crew::test::crew_completes_turns_before_halting
            liveness::test::threads::every_end_is_one_threads::
            liveness::test::threads::every_end_by_a_quotient_key_is_one_threads::
            liveness::test::threads::shortest_counterexamples_match_brute_force
            liveness::test::threads::small_graphs_are_one_threads
            liveness::test::threads::analyzes_as_one_thread_does::
            liveness::test::threads::a_large_graph_is_one_threads
            liveness::test::threads::asks_nothing_of_a_state_left_out
            liveness::test::threads::a_goal_reached_first_hides_its_later_panic
            liveness::test::threads::a_panicking_class_leaves_its_siblings_running
            liveness::test::threads::a_class_that_panics_is_never_half_added
            liveness::test::quotient::threads_end_as_one_does::
            history::test::threads_match_the_serial_search::
            history::test::threads_match_the_serial_search_past_faults::
            history::test::threads_finishing_out_of_order_match_the_serial_search
            history::test::history_key_parallel_workers_match_serial
            history::test::a_failure_seen_once_never_passes
            history::test::max_histories_match_a_listing::
            history::test::a_callback_stops_a_history_search_where_told
        )
        run_miri() {
            MIRIFLAGS="$1" cargo miri test --locked "${@:3}" -- --test-threads 1 "$2" </dev/null |
                awk -v filter="$2" -f tests/require-pass.awk
        }
        # The wide-level filters alone take minutes each. Run independent Miri
        # processes within Quest's worker budget (four CPUs for a direct gate).
        # Each still checks its own libtest result, with pipefail in the child.
        export -f run_miri
        printf '%s\0' "${tests[@]}" | xargs -0 -n 1 -P "${QUEST_WORKERS:-4}" \
            bash -euo pipefail -c 'run_miri "$1" "$2" --lib' _ "$base_flags"
        run_miri "$base_flags" refinement::checks_stutter_steps_and_reuses_checker_capabilities --test integration
        run_miri "$base_flags" refinement::rejects_a_concrete_step_without_an_abstract_match --test integration
        run_miri "$base_flags" refinement::explicit_ --test integration
        run_miri "$base_flags" refinement::reports_abstract_transition_and_invariant_rules --test integration
        run_miri "$base_flags" buffer::test:: --manifest-path site/wasm/Cargo.toml --lib
        for seed in $(seq 0 15); do
            flags="$preempt_flags -Zmiri-seed=$seed"
            run_miri "$flags" parallel::test::a_ring_is_never_lost --lib
            run_miri "$flags" parallel::crew::test:: --lib
        done
    BASH

# Run parallel engines, tasks and progress callbacks under ThreadSanitizer. TSan
# observes instrumented concurrent accesses, but it does not model standalone SeqCst fences in
# Bell::wait/ring. The Miri seed sweep above covers that fence-paired wakeup ordering boundary.
tsan:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
        echo "ThreadSanitizer requires Linux x86_64" >&2
        exit 1
    fi
    nix develop .#miri --command bash -euo pipefail -c '
        export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-.tmp/target-tsan}"
        export RUSTFLAGS="-Zsanitizer=thread"
        export TSAN_OPTIONS="${TSAN_OPTIONS:+$TSAN_OPTIONS:}halt_on_error=1:exitcode=1"
        run_tsan() {
            cargo test --locked -Zbuild-std --target x86_64-unknown-linux-gnu "${@:2}" -- "$1" |
                awk -v filter="$1" -f tests/require-pass.awk
        }
        tests=(
            parallel::test::
            parallel::crew::test::
            chunks::test::
            coverage::test::
            tasks::test::
            tests::threads_report_
            oracle::canonical_properties_replay_shortest_violations
            history::test::a_failure_seen_once_never_passes
            history::test::empty_offers_buffer_quiet_faults_in_parent_order
            history::test::keyed_parallel_audit_and_find_keep_the_first_witness
            liveness::test::
            history::test::threads
            history::test::history_key_parallel_workers_match_serial
        )
        for test in "${tests[@]}"; do
            run_tsan "$test" --lib
        done
        run_tsan progress:: --test integration
    '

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
