# [M] Standalone snek setup and pure-Rattle safety core

## Goal

Set up standalone `snek` in `kixel-ai/klaw` and ship a pure-Rattle `klaw` safety core in `rattle/klaw/` (`Machine`, `Step`, exact BFS `checker`, `walk`, `cover*`, `find*`, `canonical`/`quotient`, and `max_states`/`max_depth`) that proves under `snek prove` on `x86_64-linux`, matches Rust `klaw` 1:1 on `src/oracle.rs`'s exhaustive small-graph/coverage suite and `tests/walk.rs`'s walk suite, keeps the published Rust `klaw` crate `hashbrown`-only, and leaves the ARM64 merge queue (`queue-build.yml`) and macOS `just ci` unaffected.

Non-goals: `Fair` / Tarjan-SCC liveness (handled in [/quest/m2/native-rattle-liveness-core.md](/quest/m2/native-rattle-liveness-core.md)), `parallel`, `catch_unwind`, `fingerprint` / `unsafe` AES hashing, `audit()` / `audit_merges()`, `History`, `Tasks`/`Future`, `klaw-trace`, `klaw::follow`, `mir2rs` Rust codegen (`[rs]`), or putting `snek prove` in `quest.toml`'s `gate` tier.

## Plan

### Context & settled architecture

Decided 2026-12-26 (maintainer, `kixel-ai/rattle2` `27b78dd` and `kixel-ai/klaw#156` triage):
- Keep `kixel-ai/klaw` standalone and consume its pure-Rattle core from `kixel-ai/rattle2` via `[external.klaw]` (`path = "rattle/klaw"`), rather than moving `klaw` into a `rattle2` monorepo or maintaining a shadow port.
- Split `#156` into two staged quests in `quest/m2/`: this `[M]` safety core + standalone `snek` setup first, followed by `[L]` `Fair` Tarjan-SCC liveness ([/quest/m2/native-rattle-liveness-core.md](/quest/m2/native-rattle-liveness-core.md)).
- Preserve Rust `klaw` as a `hashbrown`-only crate (`AGENTS.md`); `Cargo.toml`'s explicit `include = [...]` whitelist already excludes `snek.toml` and `rattle/` from crates.io packages.
- Scope `snek` proving to `x86_64-linux` (`nightly` tier + `platforms = ["linux/x86_64"]`) because `queue-build.yml` runs on `[self-hosted, public-linux-arm64]` while `rattle2`'s proving toolchain currently supports only `x86_64-linux`.

### Concrete design

1. **Standalone `snek` repository layout**
   - Add root `snek.toml` matching `rattle2`'s standalone layout (`snek/src/external.rs`, `snek/tests/standalone.sh`):
     ```toml
     repository = "kixel-ai/klaw"
     mir_url = "https://mir.moq.dev"
     ```
     (`crates_dir` defaults to `"rattle"`; `mir_url` lets `snek toolchain` fetch the pinned stdlib bundle over public HTTPS without GitHub auth; `[rattle]` defaults to `snek`'s bundled pin.)
   - Leave `.gitattributes` as-is: line 1 already sets `* text=auto eol=lf`, so Git checks out LF on Windows and normalizes CRLF on commit without needing a `rattle/** -text` override.
   - Create library crate `rattle/klaw/snek.toml` (empty/minimal library manifest, no `[rs]`/`[c]`/`[js]`/`[foreign]`, no external deps) with `rattle/klaw/src/lib.rt` and `rattle/klaw/proofs/Lib.antt`. Keep the differential test driver in a separate crate `rattle/klaw_parity/` (`deps = ["klaw"]`) so downstream `[external.klaw]` (`path = "rattle/klaw"`) pulls only the pure library.
   - Ensure all new `.toml` files pass `taplo format --check` (`quest.toml`'s `[tests.lint]`).

2. **Pure-Rattle safety core (`rattle/klaw/src/`)**
   - Implement the exact single-threaded safety API and semantics of Rust `klaw` (`src/lib.rs`, `src/step.rs`, `src/search.rs`, `src/coverage.rs`, `src/error.rs`, `src/trace.rs`, `src/walk.rs`):
     - `Machine` trait (`Event`, `events(&self, out: &mut Vec<Self::Event>)`, `step(&self, event: Self::Event, cx: &mut Step<Self>) -> Result<(), Disabled>`, default `invariant() -> Result<(), &'static str>`, default `transition(&self, event: &Self::Event, next: &Self) -> Result<(), &'static str>`, default `quiet() -> Result<(), &'static str>` returning `Err("Deadlock")`).
     - `Step<'a, M>` (`mutate`, `replace`, `rule`, `require`, `emit` or debug-output recording) enforcing refuse-before-acting: returning `Err(Disabled)` after mutating, replacing, breaking a rule, or emitting must never silently accept the step.
     - `Disabled`, `Stats` (`distinct`, `generated`, `depth`, `queue`, `refused`, `quiet`), `Bound` (`States(usize)`, `Depth(usize)`), `ViolationKind` (`Invariant`, `StepRule`, `Transition`, `Quiet`), `Counterexample::Trace(Trace<M>)`, `Violation`, `Exceeded` (`bound`, `stats`, `levels`, `trace`), `Uncovered` (`stats`, `missing`, `reached`), `Reached`, `Witness`, `ContractError` (covering refuse-after-acting and duplicate goal names, plus conflicting class strengths in Quest 2), `Error` (`Violation`, `Exceeded`, `Uncovered`, `Contract`), `Report` (`stats`, `witness`, `witnesses`), `Trace` (`init`, `events`, `replay`), and `Replay`.
     - Model contract bugs (refuse-after-acting in `Step`, duplicate `cover*` goal names) return `Error::Contract(ContractError)` / `WalkError::Contract(ContractError)` instead of panicking, so `rattle/klaw` stays `#![never_panics]` with zero axioms AND the stdin/stdout parity driver can observe and compare contract failures against Rust `klaw`'s panics without aborting mid-stream.
     - `checker(init)` builder supporting `max_states`, `max_depth`, `canonical` (`Symmetry`), `quotient` (`Quotient`), `cover`, `cover_quiet`, `cover_step`, `check`, `find`, `find_quiet`, `find_step`.
     - Exact BFS state matching (by `Eq` on full state or key, using Rattle's native `HashMap` / `HashKey` or `OrdKey` — no lossy fingerprinting) preserving exact breadth-first visit and tie-breaking order:
       - `max_states(0)` admits nothing and returns `Exceeded { bound: Bound::States(0), stats: all zeros, levels: [0], trace: [] }`.
       - Rule precedence at equal depth matches `src/oracle.rs:expect_check`: `Step::rule`/`require` before `transition`, step rules before the admitted state's `invariant`, and `quiet` checked only when no event is enabled (including steps that accept without mutating state, which are non-quiet).
       - Bound semantics match `src/oracle.rs`: steps out of the level that crosses a bound are still checked for step/transition rules (and `find_step`), while steps out of deeper admitted levels are not; simultaneous state+depth overflow reports `Bound::States(n)`.
       - `cover*` goals are checked only on states keeping the invariant; broken rule or exceeded bound takes precedence over `Error::Uncovered`; duplicate goal names return `Error::Contract`; witnesses return the first shortest trace in offer order.
     - `walk(init)` cursor (`step`, `run`, `check_quiet`, `state`, `into_state`, `outputs`, `taken`, `trace`, `as_trace`, `into_trace`, `Clone`) and `WalkError` (`Disabled(Refusal)`, `Violation`, `NotQuiet`, `Contract(ContractError)`) with rollback-on-failure semantics matching `src/walk.rs`.
   - Rattle implementation guidance (verified against `rattle2/rattle/GUIDE.md` and `rattle2/AGENTS.md`):
     - Values are linear by default: derive `Drop` (`#[derive(Drop)]` / `#[derive_where(Drop)]`) on public data types and bound `Machine` / `Event` / key types with `Drop` as needed.
     - Prototype and test behavioral parity quickly with `snek prove --unproved`, then prove `rattle/klaw` cleanly with `snek prove klaw` and zero axioms (proving memory/bounds/overflow safety and structural invariants such as parent-index bounds `< visited.len()`; avoid `Box<dyn Fn>` pitfalls under `#![never_panics]` by checking Rattle's closure/trait-object rules early—use `impl Fn` / trait-based wrappers or explicit predicate tables where cleaner).
     - Document the trust boundary in `rattle/klaw/src/lib.rt` (what Rattle proves on 64-bit MIR vs. what differential tests against Rust `klaw` check).

3. **x86-64 Linux tooling, CI scoping, and differential parity (`src/oracle.rs` & `tests/walk.rs`)**
   - Add a test-only Rattle binary crate `rattle/klaw_parity/` (`deps = ["klaw"]`, `src/main.rt`) implementing both the `Graph` + `Walk` model from `src/oracle.rs` (`Plain`, `Mirrored`/`canonical`, `Idling`/`quotient`, self-loop/mutate/replace/emit/require/transition/quiet/goals/bounds) and the `Graph` + schedule model from `tests/walk.rs` (2,000 random graphs plus rollback, refuse-after-acting, and `check_quiet` cases), driven by a line-oriented stdin/stdout protocol (reporting `CONTRACT <kind>` for `ContractError` cases so the driver never aborts).
   - Share the Rust graph generators without duplicating code: extract the shared safety/walk graph specs and generators into `tests/common/` (included via `#[path]` as `tests/common/liveness/` already is) so `src/oracle.rs`, `tests/walk.rs`, and the new `#[ignore]` integration test `tests/rattle_parity.rs` (mirroring `tests/tlc_oracle.rs`) all drive the exact same graph instances. `tests/rattle_parity.rs` spawns `.tmp/proofs/klaw_parity` built by `snek prove --executable klaw_parity` and asserts 1:1 equality of verdict, `Stats`, `ViolationKind`, broken rule name, `Exceeded` bound/levels, `Uncovered` missing/reached, `ContractError` vs Rust panic on contract violations, shortest trace events, and replay outputs.
   - Add a `just rattle-parity` recipe in `justfile` (using `snek` if on `PATH`, else `nix shell github:kixel-ai/rattle2/1709c117fae31a8f712789c4afc199338a66ea87#snek -c ...`, matching public `snek-v0.1.0` — `kixel-ai/rattle2` is public so unauthenticated `ubuntu-latest` runners fetch it without credentials, and `flake.nix`/`flake.lock` stay lean for ARM64/macOS): runs `snek toolchain`, `snek prove klaw`, `snek prove --tests klaw`, `snek prove --executable klaw_parity`, and `cargo test --locked --test rattle_parity -- --ignored --nocapture`.
   - Add `[tests.rattle]` to `quest.toml` with `tier = "nightly"` and `platforms = ["linux/x86_64"]` (scoped `paths = ["rattle/", "snek.toml", "tests/", "src/", "justfile", "Cargo.toml", "Cargo.lock", ".cargo/"]` so edits to shared oracle files under `tests/` invalidate cached passes, `caches = ["mbx"]`, `run = "just rattle-parity"`). Verify it runs under `.github/workflows/nightly.yml` (`ubuntu-latest`, `x86_64-linux`) within the 20-minute step timeout and NEVER enters `tier = "gate"`.
   - Update `CONTRIBUTING.md`'s `Landing` section beside `just tlc-oracle` to document `just rattle-parity` (and note that changes to search, rule, bound, or property semantics in `src/` must also be mirrored in `rattle/klaw/` and checked with `just rattle-parity` on `x86_64-linux`).

### Verification

- On `x86_64-linux`:
  - `snek prove klaw` passes with status `proven` and zero axioms.
  - `snek prove --tests klaw` passes unit tests covering `Step` refuse-after-acting (`ContractError`), `walk` rollback/quiet checks, `max_states(0)`, and witness replay.
  - `just rattle-parity` (`quest test --only rattle`) passes 1:1 differential parity against Rust `klaw` across `src/oracle.rs`'s full small-graph safety, `canonical`, `quotient`, `find*`, and `cover*` suites plus `tests/walk.rs`'s 2,000-graph `walk` suite; verify a planted bug in `rattle/klaw` (e.g., wrong tie-breaker or dropped step rule) is caught by `tests/rattle_parity.rs`.
- Cross-platform / gate hygiene:
  - `just ci` passes without requiring `snek` or running `[tests.rattle]`.
  - `cargo package --list` confirms neither `snek.toml` nor `rattle/` is included in the crates.io package, and `Cargo.toml` dependencies remain `hashbrown`-only.

## Hosts

- linux - standalone `snek` proving and native Rattle executables run only on x86-64 Linux
- x86_64

## Related

- https://github.com/kixel-ai/klaw/issues/156 - parent tracking issue closed by the liveness quest
- [/quest/m2/native-rattle-liveness-core.md](/quest/m2/native-rattle-liveness-core.md) - follow-up quest adding `Fair`, Tarjan-SCC pruning, and `live()`
