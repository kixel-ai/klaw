# [S] Fix flaky bench-regress peak RSS gate and add dev-build throughput gate

## Hosts

- linux - `bench/compare/run.py --regress` Linux `VmHWM - RssFile` measurements require Linux

## Goal

Eliminate the ~4.3% self-vs-self false-positive failure rate on `credit-streams/klaw-check-8` peak RSS in `bench/compare/run.py` without loosening the 1.15 regression limit, and add a dev-build throughput regression check so slowdowns on tight agent `cargo test` loops are caught automatically.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-plan`): ✅ **Fix the `bench-regress` memory measurement model for small multi-thread cases (#281) and add a `--profile dev` throughput regression check in one `[S]` quest** — `credit-streams/klaw-check-8` peaks around ~23 MiB where 8-worker buffer overlap fluctuates 0.69–1.46× across 5 pairs (4.3% false-positive rate comparing the pin to itself), and `VISION.md` commits to keeping dev-build runs fast for tight agent loops despite zero dev-build regression coverage after `#83`/`#127` (rejected: loosening `MAX_RSS` above `1.15`; dropping multi-thread memory gating altogether; leaving dev-build speed unmonitored).
- Coordinate cleanly with PR `#284`'s `fix-bench-regress-and-release-workflows.md` (which drops Stateright from klaw-only regression builds and enables `mbx` caching) — keep this quest scoped to the regression gate's measurement model, dev-build case, and `bench/compare/test_regress.py`.
- **Fix the `credit-streams/klaw-check-8` peak RSS flake (`bench/compare/run.py`, `bench/compare/models/runner.rs`, `bench/compare/test_regress.py`):**
  - Replace the noisy 5-pair OS `VmHWM - RssFile` memory gate on small multi-thread `credit-streams/klaw-check-8` (~23 MiB, where 8-worker buffer overlap fluctuates 0.69–1.46× — note a counting allocator also observes multi-worker buffer overlap, per `tests/memory_budget.rs`) without loosening `MAX_RSS = 1.15` (or `MAX_RSS_CREDIT_FOUR = 1.10`):
    - Move the 8-thread safety peak-RSS gate to `credit-four` (10.97M states, where tables dominate worker buffers and repeat within ~1%), keeping `credit-streams/klaw-check-8` throughput-gated with OS peak RSS reported as a diagnostic.
  - Validate stability empirically on 60 interleaved self-vs-self runs of the gated case: verify the 99th-percentile 5-pair median ratio across 1,000 bootstrap 5-pair draws stays well below `MAX_RSS` (e.g. `< 1.05`, 0 false positives), and verify that a deliberate +20% allocation regression still fails the gate.
  - Add unit tests in `bench/compare/test_regress.py` covering both a self-vs-self baseline-spread fixture (must pass) and a true >15% memory-regression fixture (must fail).
- **Add a dev-build throughput gate (`bench/compare/run.py`, `bench/compare/test_regress.py`, `bench/compare/README.md`):**
  - Build a lightweight dev-profile binary (`--profile dev`, with `CARGO_PROFILE_DEV_DEBUG=0` and `[profile.dev.package.klaw] opt-level = 3` in the generated runner manifest — matching downstream `moq` and the exact configuration where `#83` and `#127` regressed) of the klaw-only benchmark harness in `regress()`, and run one fast representative paired throughput check (e.g. `credit-live` single-threaded safety) against `BASE`, gating throughput with `MIN_RATE = 0.80` (and reporting dev peak RSS as informational).
  - Verify the dev-build gate trips on a deliberate regression that removes `#[inline(never)]` from `wide::note` (`src/matching.rs`) or makes `src/hash.rs` hasher methods generic again, and confirm total `bench-regress` runtime stays well within the nightly budget.
- **Verification:** Run `just fix`, `nix develop --command quest gate just ci` (including `bench-check`), `python3 bench/compare/test_regress.py`, and a local Linux `python3 bench/compare/run.py --regress --skip-tlc` pass (plus a deliberate synthetic slowdown/allocation injection test confirming both gates trip).

## Closes

- [#281](https://github.com/kixel-ai/klaw/issues/281)

## Related

- [fix-bench-regress-and-release-workflows.md](/quest/m8/fix-bench-regress-and-release-workflows.md) - removes Stateright from klaw-only regression builds and enables `mbx` caching
