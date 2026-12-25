# [M] Move public-API test suites to tests/*.rs and split src/lib.rs into internal modules

## Goal

Cut clean `test` compilation wall time by ~3x–4x (from 12.2s local / 24.0s CI down to ~3–4s local / ~6–8s CI), bring targeted local test rebuilds (`cargo nextest run --test <suite>`) down to ~0.5–1.5s, and break up `src/lib.rs` (klaw's #1 conflict magnet, touched in 46% of commits) into cohesive internal modules — with zero public API changes and no `#[doc(hidden)]` test hooks.

Non-goals: changing any public type, trait, method signature, or re-export path; altering test coverage or semantics; or exposing crate-private internals (`spread`, `Run`, `Visited`, `StateGraph`, `fair::split`, `store::*`) just to move white-box tests out of `src/`.

## Plan

Settled design choices:

- **Keep crate privacy strict**: ✅ Move only genuinely public-API test suites into `tests/*.rs` integration binaries, keeping white-box unit tests (`matching/*/test.rs`, `hash/test.rs`, `parallel/test.rs`, `parallel/record/test.rs`, `coverage/test.rs`, `oracle.rs`, the `on()` / `Threaded { spread: 1, .. }` tests in `history/test.rs`, `audits_accept_exactly_the_sound_quotients` using `Property::mark` in `liveness/test/quotient.rs`, plus the `spread`/`Run`/`fair::split`/`store::*`/`Colliding` unit tests in `lib.rs` and `liveness/test.rs`) inside `src/` (rejected: adding `#[doc(hidden)]` test hooks or feature flags to leak internals into the public API, or replacing `spread: 1` with public `.threads(n)` which silently drops small-level multi-threaded coverage).
- **Split `src/lib.rs` cleanly without changing exports**: ✅ Extract private modules `src/error.rs`, `src/trace.rs`, and `src/search.rs` and re-export every public item at crate root (rejected: changing user-facing module paths, which would break downstream imports in `moq-dev/moq`).
- **Scheduled in `m1` outside `quest/m1/v0.7/`**: ✅ Avoids merge-conflict churn against active `m0` and `0.7.0` PRs while staying unblocked and non-gating for `0.7.0`.

### Implementation

1. **Move pure public-API test suites out of `src/` into `tests/*.rs`**:
   - Clean `cargo test --no-run --all-targets --timings` shows `libklaw` compiles in 0.72s and `tests/{trace,panic,audit}.rs` compile in parallel in 0.30–1.83s, while the monolithic `klaw --lib --test` binary takes 11.89s (97.5% of compile time).
   - Move public-API suites into separate integration test binaries (allowing parallel `rustc` codegen/linking across cores and fast targeted reruns), keeping every test that touches `pub(super)`/`pub(crate)` hooks inside `src/`:
     - `src/tasks/test.rs` (no private references) -> `tests/tasks.rs`.
     - `src/step/test.rs` (no private references) -> `tests/step.rs`.
     - `src/history/test.rs`: keep `on()` (which sets `pub(super)` `Threaded::spread = 1` at `src/history/threads.rs:25` so small levels stay multi-threaded), the `play()` helper that calls it (`src/history/test.rs:1187`), and all four tests that depend on `on()`/`play()` (`threads_match_the_serial_search`, `threads_match_the_serial_search_past_faults`, `threads_finishing_out_of_order_match_the_serial_search`, and `a_failure_seen_once_never_passes`) inside `src/history/test.rs`; move the remaining 25 public-API tests into `tests/history.rs`.
     - Public-API liveness and graph-property suites: `Graph`, `Report`, `Quotient`, and `Violation::replay()` are already `pub use`d at crate root, so move `src/liveness/test/{past,deadline,recover}.rs`, the public-API tests from `src/liveness/test/quotient.rs`, and the public-API tests from `src/liveness/test.rs` into `tests/` (e.g., `tests/liveness.rs`, `tests/past.rs`, `tests/deadline.rs`, `tests/recover.rs`, `tests/quotient.rs`, sharing their `Walk`/`Spec`/`oracle`/`validate` helpers via `tests/common/liveness.rs` with `validate` replaying through public `Violation::replay()` instead of private `step::advance`). Keep `audits_accept_exactly_the_sound_quotients` (which calls `pub(crate)` `Property::mark` at `src/liveness.rs:513`) and the other white-box tests (`splits_into_the_fair_components` testing `fair::split`, `offsets_outgrow_four_bytes` and `store::*` unit tests, `Colliding`-based tests, etc.) inside `src/liveness/test.rs`.
     - Public-API safety/canonical/error tests from `src/lib.rs` `mod tests` -> `tests/safety.rs`. Move `#[cfg(test)] mod tests` to `src/tests.rs` so `src/lib.rs` no longer carries unit test bodies, keeping shared `pub(crate)` test helpers (`spread`, `Colliding`, `violation`, imported by `src/oracle.rs`, `src/parallel/record/test.rs`, `src/coverage/test.rs`, and `src/liveness/test.rs`) and genuine white-box unit tests (`Run`, `Visited`, `Wide`, `Exact`) inside `src/tests.rs`.
   - Preserve all test names/filters expected by `.config/nextest.toml` overrides (update filter regexes if any test path prefix changes).
2. **Decompose `src/lib.rs` into focused internal modules**:
   - `src/error.rs`: `Bound`, `Counterexample`, `Violation`, `Error`, `Exceeded`, and their `Display`/`Debug`/`std::error::Error` implementations.
   - `src/trace.rs`: `Trace`, `Replay`, `TraceStep`, `write_steps`, `HEAD`, and `TAIL`.
   - `src/search.rs`: serial search engine and internal config (`SPREAD`, `Audit`, `Bounds`, `ReplayLimit`, `Mode`, `Check`, `Find`, `Run`, `Level`, `Search`, `End`, `Node`, `Tree`, `Record`, `At`, `What`, `trace`, `path`).
   - Keep `src/lib.rs` as crate-level rustdoc, module declarations, `pub use` re-exports of all public items (identical crate root API), `Machine`, `Disabled`, `Stats`, `Checker`, marker types (`Full`, `Identity`, `Symmetry`, `Quotient`, `Parallel`), and builder methods.

### Verification

- Compare `cargo test --locked --no-run --all-targets --timings` (isolated clean `CARGO_TARGET_DIR`, `CARGO_INCREMENTAL=0`) before vs. after and verify total clean compile wall time drops significantly as `klaw --lib --test` shrinks and `tests/*.rs` compile concurrently.
- Measure targeted local inner-loop time (`cargo nextest run --locked --test history` after editing `tests/history.rs` vs. after editing `src/history.rs`) and confirm sub-second to ~1.5s feedback.
- Confirm total `cargo nextest list` test count is identical to before (no test accidentally dropped) and `just ci` passes cleanly (including `cargo test --doc`, clippy, examples, and `just site`).

Public API: none (all public types, traits, functions, and re-exports remain at identical paths). Wire: none.

## Related

- [Shard slow differential tests and bound multi-thread concurrency in nextest](/quest/m0/shard-slow-tests-and-nextest.md) - pairs faster test execution with faster parallel compilation
- [Harden TCB, Eq/Hash & canonical audits, and in-process differential oracles](/quest/m0/tcb-audit-hardening.md) - touches `src/lib.rs` and `src/liveness/test/quotient.rs`
- [Unlock .parallel().live() with parallel deterministic CSR construction](/quest/m1/engine-scaling/parallel-live.md) - touches `src/lib.rs` and `src/liveness/test.rs`
