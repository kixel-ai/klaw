# [M] Explain why liveness counterexample lassos are fair and mark cycle boundaries

## Goal

Make liveness counterexample lassos self-explanatory when debugging protocols under `Fair`:
- Mark the cycle boundary visibly in `Violation<Trace<M>>`'s formatted step list (and ensure long-lasso elision never hides where the cycle starts).
- Compute and attach a structured fairness breakdown (`LassoFairness`) on liveness lasso violations explaining why the cycle satisfies every fairness promise (classes taken inside the cycle, weakly fair classes disabled at least once with an example step, strongly fair classes never enabled, or no fair class enabled on a 0-step stutter), exposed programmatically and shown in `Violation<Trace<M>>`'s `Display`.

Non-goals: changing fairness semantics or adding overhead to passing checks, safety checks, BFS, or Tarjan SCC splitting.

## Plan

### Problem observed during cold-start modeling

When a `Fair` protocol (such as a distributed lease, two-phase commit, or retry link) fails `Checker::live` with a lasso, the user's immediate question is *"why didn't my `WF`/`SF` assumptions rule out this cycle?"* Today:
- `src/liveness/lasso.rs:360-385` computes `taken[c]` and `enabled[c]` to construct a fair cycle, then discards all of it before returning `Violation`.
- `Violation<Trace<M>>::fmt` (`src/error.rs:124-143`) and `write_steps` (`src/trace.rs:120-139`) print the stem and cycle as one flat numbered list with no visual separator at step `stem`, and long-lasso elision (`HEAD = 16`, `TAIL = 48`) can elide across the stem/cycle boundary.
- On a 0-step stutter cycle (`"that then stutters forever"`), nothing tells the user that no fair class was enabled in that state (the classic symptom of a missing `Fairness::Weak(Class::Next)`).

### Concrete design

1. **Compute `LassoFairness` before freeing `StateGraph` (`src/liveness.rs:1148-1170`)**
   - Only when `path.cycle.is_some()` (zero cost on passing checks and non-lasso violations), inspect the cycle states (`entry` plus `graph.to(e)` for each edge in `path.cycle` except the closing hop) and cycle edges against `graph.strong`, `graph.enables(s, c)`, `graph.classes(e)`, and `classes` (in deterministic class order `0..graph.strong.len()` so 1-thread and parallel `live()` produce identical output):
     - **`taken`**: classes taken by at least one cycle edge (`class: String` via `Debug`, `strong: bool`, first cycle step index `stem + offset + 1`).
     - **`disabled_weak`**: weakly fair classes enabled at some state in the cycle but never taken, recording the first cycle step index `stem + offset` where the class is disabled (highlighting the classic weak-vs-strong fairness trap).
     - **`never_enabled`**: classes (weak or strong) that are enabled at no state in the cycle (for a 0-step stutter cycle, every registered class is here, or empty when the machine never promised any class).
   - Keep `Violation<P>` compact (stored as `Option<Box<LassoFairness>>` inside `Violation`, which is already boxed inside `Error::Violation`, preserving `tests/trace.rs::errors_stay_small`).
   - Add `Violation::lasso_fairness(&self) -> Option<&LassoFairness>` (or name picked under `## Waiting`) with `#[non_exhaustive]` `LassoFairness` and entry structs.

2. **Cycle boundary marker & elision safety (`src/error.rs:124-143`, `src/trace.rs:120-139`)**
   - Pass `cycle_entry: Option<(usize, usize)>` (stem length, cycle length) into `write_steps` (keeping `Trace::fmt` calling it with `None`).
   - Print a clear separator immediately after step `stem` (e.g., `--- cycle repeats from step {} to {} forever ---` or `--- stutters forever ---`), and keep step `stem` and the first cycle step visible when eliding long lassos so the boundary is never swallowed inside `... N steps elided ...`.
   - Print a concise fairness summary footer after the steps in `Violation<Trace<M>>::fmt` (e.g., `cycle fairness: taken Weak(Next); disabled Weak(Deliver) at step 0; never enabled: Strong(Ack)` or `cycle fairness: no fair class is enabled at step 0`), keeping the existing header prefix `"{rule} broken by a lasso of {stem} steps that then ..."` intact (`src/tests.rs:601`).

### Verification

- Add unit/integration tests in `tests/liveness.rs` and `tests/quotient.rs` covering:
  - Weak-vs-strong fairness lasso (like `examples/liveness_fairness.rs`'s `Link::WeakDeliver`): verify `taken` contains `Weak(Next)`, `disabled_weak` names `Deliver` at the exact cycle step where it is disabled, and `Display` prints both the cycle separator and fairness explanation.
  - Strongly fair class never enabled in the cycle: verify `never_enabled` reports it.
  - 0-step stutter lasso (`Link::NoNext`): verify `Display` explains no fair class is enabled at step `stem`.
  - Quotient lasso and parallel `live()` (`threads(2)`): assert `lasso_fairness()` and `Display` match single-threaded exact/quotient runs byte-for-byte.
  - Differential test on random fair graphs verifying every reported `taken` class actually appears on its cited cycle edge, every `disabled_weak` class is disabled at its cited cycle state and enabled somewhere in the cycle, and every `never_enabled` class is disabled at every cycle state.
  - Verify `tests/trace.rs::errors_stay_small` and long-lasso elision keep the cycle boundary visible.

## Waiting

- Maintainer: How should `Violation<Trace<M>>`'s `Display` and public API expose the lasso fairness explanation?
  - Store `Option<Box<LassoFairness>>` on `Violation`, expose `Violation::lasso_fairness(&self) -> Option<&LassoFairness>`, and print both the cycle separator and concise fairness footer in `Violation<Trace<M>>::fmt` (Recommended) - works automatically on `.unwrap()` and `?` without requiring callers to know a second method, while preserving the header prefix checked by existing tests.
  - Keep `Violation<Trace<M>>::fmt` unchanged (only adding the cycle separator) and expose an opt-in `Violation::explain_fairness(&self) -> Option<LassoFairness<M::Class>> where M: Fair` method that replays the cycle on demand - avoids adding any field to `Violation` or changing `Display` output, at the cost of leaving `.unwrap()` / `cargo test` output silent about why a lasso was fair.

- Maintainer: Should `klaw.trace.v1` also export the lasso fairness breakdown in a follow-up (or alongside this quest)?
  - Keep this quest scoped to core `klaw` and defer any `klaw.trace.v1` schema addition until the core `LassoFairness` shape settles (Recommended) - avoids changing the strict `klaw.trace.v1` validator in the same PR.
  - Add an optional `fairness` member to `klaw.trace.v1` and render it in `klaw-trace` (`format_diff`, `Summary`, `viewer.js`) in the same milestone - surfaces fairness diagnostics in CLI and HTML traces immediately, at the cost of a schema update to `klaw.trace.v1`.
