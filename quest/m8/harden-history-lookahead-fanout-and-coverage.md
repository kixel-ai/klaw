# [S] Harden History lookahead fan-out, goal-panic tagging, sanitizer coverage, and docs

## Hosts

- linux - `just tsan` requires Linux
- x86_64 - `just tsan` requires Linux x86-64

## Goal

Prevent serial `History` lookahead from starving wide parallel levels or serializing levels on stale goal panics, close the Miri/TSan and large-event memory-budget gaps for lookahead and `history::threads::test`, and document serial lookahead callback/panic semantics on `Histories::check` and `find*`.

## Plan

- Decided 2027-01-01 (orchestrator, `/quest-plan`): ✅ **Land all five #270 follow-ups together as one `[S]` quest** — they touch the same five files (`src/history.rs`, `src/history/threads.rs`, `src/history/test.rs`, `tests/memory_budget.rs`, `justfile`) and share Miri/TSan/CI verification cost (rejected: splitting into two PRs; dropping `Tag::GoalPanic`, which is ~10 lines, 0 extra bytes in `Tag`, and cleanly testable once `extend()`'s guard is kept; disabling lookahead globally in `.threads(n)`, which loses parallel worker `peek` savings on deep levels).
- **1. Measure then gate serial `peek` on wide parallel levels (`src/history.rs`):**
  - Measure wide, shallow threaded searches (e.g. `up_to(2).threads(8)`, 200 root offers, 1 offer/child, plus multi-offer and narrow-deep controls) with serial `peek` enabled vs gated.
  - Pass internal `Parallel` (`threads`, `spread`) into `search()` (`src/history.rs:1684-1690`, no public API change) and skip the search thread's serial `peek` (`src/history.rs:2054-2060`) when `threads > 1` and the next level's worker count will exceed the replay cost (e.g. `next_workers > length + 1`, verified by measurement and keeping `tests/memory_budget.rs:293-301` `parallel history` within its existing 216 B/state cap), while keeping workers' parallel `peek` (`src/history/threads.rs:306-308`) intact.
  - Add a concurrency barrier test proving workers share root children's first offers on a wide shallow level, and preserve exact parity on `threads_lookahead_matches_leaving_offers_to_their_turn` (`src/history/test.rs:2036-2148`) and `tests/integration/history.rs:315-353` (serial replay oracle).
- **2. Split `Tag::GoalPanic` safely (`src/history.rs`, `src/history/threads.rs`) — critical soundness requirement:**
  - Add `Tag::GoalPanic` (still 1 byte: 8 variants) for `Peeked::GoalPanic(_)` (`src/history.rs:641-686`), update both `peeked_values` match arms (`src/history.rs:1814, 2090`) to include `Tag::GoalPanic`, and return `false` from `Tag::ends` (`src/history.rs:683-685`) for `Tag::GoalPanic` so `spread` (`src/history/threads.rs:236-243`) does not set `stop = true`.
  - **MUST include `Tag::GoalPanic` in `extend()`'s early-return guard** (`src/history/threads.rs:277`: `matches!(tag, Tag::Passed | Tag::Settled | Tag::GoalPanic)`): without this guard, `extend()` falls through with `accepted = false` (`src/history/threads.rs:281`) and runs `.skip(usize::from(tag != Tag::Unknown))` (`src/history/threads.rs:290`), silently skipping the first offer — which falsely settles a 1-offer parent or misaligns `children.next()` on a multi-offer parent.
  - Add a two-thread barrier test verifying a stale early goal panic at `[0, 0]` (witnessed at `[1]`) does not serialize level 2 (beside `threads_lookahead_drops_a_stale_goal_panic` and `threads_share_a_level_whose_first_offers_reach_goals`, `src/history/test.rs:2297-2367`).
- **3. Close Miri & TSan gaps systematically (`justfile`):**
  - Replace brittle per-name `history::test::*` entries in `justfile`'s `tsan` recipe (`justfile:168-188`) with `history::` so the four missed lookahead tests (`lookahead_asks_only_what_the_bound_allows`, `a_shorter_failure_hides_one_found_ahead`, `a_broken_rule_hides_a_later_panic_found_ahead`, `lookahead_stops_at_a_find_witness`, `src/history/test.rs:2194-2332`) and all three tests in `src/history/threads/test.rs:21-137` run under TSan automatically.
  - Add `history::test::threads_lookahead_matches_leaving_offers_to_their_turn::` (already sized for `cfg!(miri)` at `src/history/test.rs:2038, 2127`) and `history::threads::test::` to `justfile`'s `miri` recipe (`justfile:95-128`), verifying acceptable Miri wall time.
- **4. Pin large-event memory budget (`tests/memory_budget.rs`):**
  - Add a large-event (e.g. `[u8; 64]` or `[u64; 8]`) branching `History` case to `tests/memory_budget.rs` (beside `Binary` and `DeadEnds` at `tests/memory_budget.rs:109-146, 220-226`) pinning allocations and bytes/state; existing `Binary` uses 1-byte `bool` and `DeadEnds` uses 2-byte `u16` with depth ≤ 1, so neither exposes `current_peeked_offers`/`next_peeked_offers` scaling (`src/history.rs:1763-1765`).
- **5. Update rustdoc (`src/history.rs`, `src/history/threads.rs`):**
  - Document lookahead callback execution, discarded caught-panic printing, and `State` consumption on serial `Histories::check`, `Histories::find`, and `Histories::find_quiet` (`src/history.rs:121-127, 926-982`).
  - Fix the stale phrasing in `src/history/threads.rs:117-118` (*"a history one thread would not evaluate"* — one thread now also discards lookahead panics).
- **6. Verification:**
  - Run `just fix`, `nix develop --command quest gate just ci`, and `just verify` (running `just miri` and `just tsan` with the expanded filters).

## Closes

- [#270](https://github.com/kixel-ai/klaw/issues/270)
