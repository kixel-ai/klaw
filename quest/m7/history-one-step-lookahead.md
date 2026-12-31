# [M] History: one-step live-state lookahead

## Hosts

- linux - paired `async-sem` timing and `VmHWM` less `RssFile` comparison (and `just tsan` on parallel `History` tests)

## Goal

Eliminate `1 / (b + 1)` of `History` prefix rebuilds on fanout-`b` levels whose first grandchildren keep branching — across non-audited, non-progress, unwinding, unkeyed, unbounded-history searches — by speculatively evaluating each accepted live child's first offer and buffering its flat-stored result for its exact BFS turn, without changing any observable verdict (for unwind-safe models), panic order, bound, goal witness, public API, or memory budget.

## Plan

- Settled design decisions:
  - ✅ **Ship one-step lookahead in `m7` as an automatic, zero-API-change internal optimization** — in #246's paired throwaway x86-64 `async-sem` run (`main` 1,442k histories/s, `v0.9.0` 2,136k/s, #239 live dead-end settling 2,059k/s = 0.96× `v0.9.0`), adding one-step lookahead reached 2,949k/s (+43% over #239, 1.38× `v0.9.0`) with ≤ 1 live state per thread (`bench/compare/results.csv:242-246` records 1.93M/s at `0496f94` on the benchmark host); wide levels where histories offer ≥ 1 event still rebuild every parent prefix for every child after #239 (`0496f94`) and #241 (`1572174`) (rejected: closing #246 at #239; adding a fixed-cap LRU/slab live-state cache across a BFS level, already rejected in #239 for < 0.1% gain and unbounded per-state memory; adding an opt-in builder method or Cargo feature flag, which violates `m7`'s no-API-change freeze and `.github/scripts/manifests.py`'s no-feature-flag gate).
  - ✅ **Disable lookahead when `self.key.is_some()`** (matching `eager_quiet` at `src/history.rs:900, 932` and `src/history/threads.rs:127, 165`) — `Evaluator::evaluate_once` projects keys into `TypedStore::candidates` (`src/history/key.rs`, `src/history.rs:1251`) before `search` admits them in BFS order; keeping keyed searches off lookahead guarantees neither serial nor parallel workers speculate into merged/pruned subtrees or leak `TypedStore::candidates` tokens, and keeps serial and parallel execution identical.
- **Offer-end compaction (`Vec<usize>` → `Vec<u32>`) and allocation budget offset:**
  - Change `current_ends`, `next_ends`, `Level::ends`, and `offered` (`src/history.rs:1420`, `1469`, `1581`, `1586`) — plus the lookahead grandchild offer-end tables — from `Vec<usize>` / `&[usize]` to `Vec<u32>` / `&[u32]`, checking lengths with `u32::try_from` and a dedicated panic message (e.g., `"more than 2^32 offers in one level"`), and update `Histories::check`'s `# Panics` section (`src/history.rs:884`) to document that per-level offer limit alongside `2^32 histories kept to extend`.
  - Widen `u32` offer-end indices to `usize` in `src/history/threads.rs` (`spread`, lines 195–204).
  - Eliminate the 4,095 per-parent `Vec<&E>` heap allocations from `distinct(parent_events)` (`src/history.rs:1405, 1677`, `src/history/threads.rs:277`) by reusing a single `Vec<usize>` scratch index buffer across parents in `search` (and on `Scratch` in `threads.rs::extend`). Together with `Vec<u32>` offer ends (~12–16 KB reclaimed on `Binary`), this offsets both peak bytes and the ~30–50 level-growth allocations of the flat lookahead buffers so `tests/memory_budget.rs:224-229` (`history`: 8,191 states, ≤ 4,152 allocs, ≤ 9 B/state; `history dead ends`: 4,097 states, ≤ 48 allocs, ≤ 31 B/state) passes with wide headroom and no cap increase.
- **Strict soundness gating:**
  - Add a `lookahead: bool` field to `Evaluator` (`src/history.rs` and `src/history/threads.rs`), enabled for `check`, `find`, and `find_quiet` iff:
    `cfg!(panic = "unwind") && self.audit == HistoryAudit::Off && !self.progress.is_set() && self.histories.is_none() && self.key.is_none()`.
  - `cfg!(panic = "unwind")` is mandatory (same rationale as `eager_quiet` at `src/history.rs:1310-1311`): under `-Cpanic=abort` or `wasm32-unknown-unknown`, `catch_unwind` cannot intercept a speculative grandchild panic, which would abort the process before an earlier depth-`d` violation or panic is reported.
  - Also skip lookahead on a child when `visit != Visit::Extend`, when `offered.is_empty()` (handled by `eager_quiet`), or when the child already satisfies a `Find` goal (`evaluator.found().is_some() && !holding.is_empty()`).
- **Preserve single-parent chain fast path (`carried`):**
  - Do not run lookahead on the root (`length == 0`) or when `let chain = level.len() == 1 && events.len() == 1` (`src/history.rs:1678`): keep returning the live `H::State` via `carried` so single-parent chains keep 0% rebuilds (and root/chain-to-branch transitions still reuse their carried live state on the final offer) instead of regressing to 50%.
- **Flat-buffer grandchild storage (zero per-child heap allocations, strictly one-step):**
  - Mirror `QuietTag` + `BufferedQuiet` + `next_offers` (`src/history.rs:626-641`, `1835-1848`):
    - Store a compact 1-byte `Copy + Sync` `LookaheadTag` per kept parent (lazily resized like `next_quiet_tags` at `src/history.rs:1836` so dead-end-only or lookahead-disabled levels allocate zero bytes), distinguishing `None`, `Disabled`, `Accepted` (passed rules, empty goals), `Goals` (`Accepted` with non-empty goals), and `Stop` (`Verdict::Broken`, `GoalPanic`, or `Panic`), with `Goals` and `Stop` backed by a sparse side `Vec<BufferedLookahead<H::Event, D::Hit>>`.
    - Store grandchild offers in flat `current_lookahead_offers` / `next_lookahead_offers: Vec<H::Event>` and `current_lookahead_ends` / `next_lookahead_ends: Vec<u32>`, populated only when `next_visit == Visit::Extend` (`length + 1 < last`) and reused across levels via `.clear()` + `std::mem::swap`.
    - Evaluate `offered[0]` (always the first element of `distinct(&offered)`) using the child's live `H::State`, pushing `offered[0].clone()` onto the caller's `&mut Vec<H::Event>` path before `catch_unwind` and popping it unconditionally right after so lookahead adds zero per-child `Vec` allocations and remains unwind-safe.
    - **Strictly one-step:** never chain `eager_quiet` or recursive lookahead onto a lookahead grandchild — chaining `eager_quiet` would speculate two steps ahead (running depth-`(d + 1)` `quiet` and quiet goals while extending depth `d`, adding nested quiet buffers inside the lookahead buffer and two-level-deep speculative panics). A lookahead grandchild with 0 offers settles normally at its BFS turn (paying 1 rebuild for `quiet` when `settles` is true).
- **Exact BFS-order consumption, boundary `Visit` modes, and parallel `threads.rs` integration:**
  - Compute the grandchild's `next_visit` from `(length + 1 > depth, length + 1 < last)`:
    - `Limit::MaxDepth(depth)` at `length == depth`: `next_visit = Visit::Probe` (must only run `step` and map step-rule violations to `Accepted`, never calling `invariant`, `events`, or goals).
    - `Limit::UpTo(depth)` at `length == depth - 1`: `next_visit = Visit::Check` (must not call `events` or record grandchild offers).
    - `length + 1 < last`: `next_visit = Visit::Extend`.
  - Consume each parent's buffered grandchild in lockstep at its exact `(parent, first_offer)` BFS visit (the first offer yielded by `distinct(parent_events)`).
  - Handle dynamic probing mid-level (`pending.is_some()`, where `probe && !past`): if the buffered grandchild is `Panic` or `GoalPanic`, discard it and re-evaluate with `Visit::Probe` so a `step` panic still fires while `invariant`/`events`/goal panics do not (matching `src/history.rs:1713-1723`).
  - Handle `GoalPanic` invalidation: if a buffered grandchild recorded `GoalPanic((goal, payload))` and an earlier history at depth `d` or `d + 1` subsequently witnessed `hits[goal]`, discard the stale `GoalPanic` and re-evaluate that grandchild cleanly with the current `visit` and `&hits`.
  - Integrate with `src/history/threads.rs`:
    - Expose `lookahead_tags: &'a [LookaheadTag]` in `Level` (never sharing `!Sync` panic payloads across threads).
    - In `extend`, skip evaluating offer 0 when `lookahead_tags[slot]` is:
      - `Accepted`, or `Goals` in `Check` mode (`evaluator.mode.found().is_none()`): set `enabled = true`, return early if `level.past`, otherwise evaluate offers `1..` in parallel while `search` still consumes the buffered offer-0 outcome (and records any `Goals` witness) in exact BFS order.
      - `Disabled`: keep `enabled = false`, evaluate offers `1..`, and run `settle` if offers `1..` are empty or all refused.
      - `Stop`, or `Goals` in `Find` mode (`evaluator.mode.found().is_some()`): leave the slot to `search` and signal `stop = true` in `spread` so workers do not waste work past a terminating slot.
    - Run one-step lookahead on worker-evaluated accepted children inside `extend` and carry `Option<BufferedLookahead<H::Event, D::Hit>>` in `Extended::children` alongside `Option<BufferedQuiet<H>>`.
  - Accepted speculative-panic trade-offs (matching `threads()` and `eager_quiet`): a discarded caught speculative panic still invokes the global panic hook before being dropped, and a double panic raised by `State::drop` while unwinding a speculative grandchild aborts the process before `catch_unwind` can intercept it.
- **Docs updates:**
  - Update the live-state / replay-behavior descriptions in `src/history.rs:122-125` (`History` trait docs), `src/history.rs:702-704` (`Histories::cover` docs, noting serial lookahead can also replay after invalidating a stale goal panic), `src/history.rs:1510-1513` (`search` doc comment), and `skills/klaw/SKILL.md:162`, and run `just site-check` per `AGENTS.md` when `SKILL.md` changes.
- **Verification, differential oracle, and benchmarks:**
  - Keep the non-lookahead path selectable via an internal `#[cfg(test)]` switch on `Evaluator` as a differential oracle, asserting byte-for-byte agreement on verdicts, traces, diagnostics, `Stats`, goal witnesses, bounds, and panic blame across both serial and parallel runs.
  - Update exact replay-count tests to reflect lookahead while keeping non-lookahead coverage via the oracle and gated modes:
    - `Oracle::expected_replays` (`tests/integration/history.rs:315-343`) accounting for 1 saved rebuild per non-carried kept history with ≥ 1 offer and non-chained `eager_quiet` on lookahead grandchildren.
    - `wide_single_offer_levels_keep_only_working_states` (`src/history/test.rs:180-208`, including duplicate offers `[8, 8]`).
    - `find_stops_at_its_witness` (`tests/integration/history.rs:1690-1727`): update its expected replay counts and doc comment to account for depth-`(d + 1)` first-offer speculation on earlier depth-`d` siblings (e.g., `find` for `[2]` under `up_to(3)` moves from 6 to 8 replays while full-search counts drop), while still proving exact shortest-witness preservation.
  - Extend `history_fuzz_smoke_matches_brute_force_and_parallel` (`tests/fuzz.rs:402`) to run unaudited (lookahead-enabled) checks on 1 and 2 threads beside the existing `.audit()` run against `history_expectation`, so `just fuzz-smoke` directly exercises lookahead across all seeds.
  - Add deterministic tests in `src/history/test.rs` (naming parallel lookahead tests with the `threads_` prefix so `just tsan`'s `history::test::threads` filter in `justfile:94` runs them) and `tests/integration/history.rs` covering: single-parent chains (0 rebuilds), wide single-offer levels (`peak <= threads.max(2)`, `live == 0`), fanout trees, `max_depth` vs `up_to` boundaries (`Probe`/`Check`/`Extend`), shallow depth-`d` failures hiding deeper lookahead violations/panics, panic order and blame, `GoalPanic` invalidation, `find`/`find_quiet` witness stopping without speculating past a hit, parallel `.cover()` goals staying multi-threaded, `on_progress` stops, `max_histories` bounds, keyed deduplication, serial-vs-parallel (`threads(1..=4)`) agreement, and `tests/memory_budget.rs` (zero regression on allocs and bytes/state).
  - Verify `cargo check --target wasm32-unknown-unknown` and a `-Cpanic=abort` build/check confirming lookahead compiles out cleanly without unwinding.
  - Run `nix develop --command quest gate just ci`, `just site-check`, `just fuzz-smoke`, `just tsan` (on Linux x86-64), and a paired 5-run `bench/compare` `async-sem` throughput + `VmHWM` less `RssFile` check (matching `bench/compare/main.rs:172-174` / `bench/compare/run.py --regress`) comparing `main` vs the branch on Linux (leaving any benchmark chart/baseline re-pinning to a separate follow-up if warranted).

## Closes

- [#246](https://github.com/kixel-ai/klaw/issues/246)
