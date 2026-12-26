# [M] Add reduced-graph merge auditing for replay-backed and infinite-concrete quotients

## Goal

Give `.quotient(key)` and `.canonical(key)` models a sound, terminating audit mode (`Checker::audit_merges`) that audits every merge edge 1 step from an expanded representative across the entire reduced graph without expanding the unbounded concrete state space.

Non-goals: replacing full concrete `Checker::audit()` on bounded exact models, or claiming that checking 1-step merges from expanded representatives catches multi-step divergences reachable only by continuing to expand a merged state.

## Plan

### Friction observed in real downstream models

A recurring pattern in production `klaw` models is a replay-backed or monotonic-clock `Machine` whose concrete state carries an unbounded field (`history: Vec<Event>`, `events: Vec<Op>`, `now: Instant`, monotonic epoch/sequence counters, or task handles) while `.quotient(key)` collapses equivalent states to a small finite quotient:
- `kixel-ai/rattle2` `generated/qmux/tests/endpoints.rs:60-72, 690-715` (already on `klaw 0.7`) explicitly notes *"Klaw's own audit would try every history there is, which are too many"*, overrides `PartialEq` to return `true` on its replay trace field, and hand-writes a custom BFS merge-edge bisimulation check (`states_that_are_the_same_go_on_alike`) to verify that merged states behave identically.
- `moq-dev/moq` `rs/moq-net/src/model/resume/test/stale_model.rs:195-210, 849-880` and `reader_model.rs:245-252, 956-965` store `events: Vec<Op>` in concrete state and collapse via key projection.
- `moq-dev/moq` `rs/moq-net/src/model/listing/lifecycle_model.rs:45-61` stores `history: Vec<Event>` and hand-writes `Eq`/`Hash` ignoring `history`.
- `moq-dev/moq` `rs/moq-hls/src/export/segments/model.rs:285-372` and downstream production lease/metrics models project away unbounded epoch counters, monotonic clocks, or task lists via `.quotient(key)`.

Why existing `Checker::audit()` and `Checker::audit_limit(n)` do not solve this (`src/audit.rs:442-753`):
- `audit()` expands every *concrete* state without collapsing by key, so any model with an unbounded history/clock/counter field diverges forever.
- `audit_limit(n)` still expands concrete states breadth-first without collapsing, burning its entire budget `n` on redundant orderings at depths 0..4 and never reaching deeper quotient states or checking merge edges at depth 5+.

### Concrete design

1. **Reduced-graph merge exploration (`src/audit.rs`, `src/search.rs`)**
   - Add an `Audit::Merges` mode (`src/search.rs:25`), exposed via `Checker::audit_merges(self)` restricted to reduced checkers (`Symmetry` and `Quotient`), alongside `Audit::Full` and `Audit::Limit(usize)`.
   - Explore the state graph in `Checker::validate` (`src/audit.rs:442-753`) using the checker's reduced matcher (`C: Canonical<M>`), storing at most **one canonical representative concrete state** per distinct key `id` (respecting `max_states` and `max_depth`).
   - Tag BFS `queue` entries with `expand: bool`:
     - **`expand: true`** (at most 1 representative `rep` per distinct reduced key `id`): runs the existing state and step audit logic (`src/audit.rs:64-127, 675-753`), checks determinism of `key`, `invariant`, `quiet`, `goals`, `marks`, `events`, `step`, `transition`, `fairness`, `holds` plus `Eq`/`Hash` and fingerprint collision checks, and records `rep`'s `Behavior` in `representatives[id]`. When an enabled step reaches a newly admitted key `next_id` (within `max_states`/`max_depth` and `kept`), enqueue `(next, ..., next_id, depth + 1, expand: true)`. When an enabled step reaches an already-admitted key `next_id` with an unseen concrete state `next` (`known.is_none()` and `kept`), enqueue `(next, ..., next_id, depth + 1, expand: false)` — auditing merge targets one step past `max_depth` on purpose, matching how `src/search.rs:736-756` merges into visited keys at `max_depth`.
     - **`expand: false`** (a 1-step merge target from an expanded representative): runs the exact same state and step audit to build `next`'s `Behavior` — NEVER comparing event names or refused-event identities, which sound symmetries (`Pool([u8; 3])`) and clock-quotiented models legitimately rename (`invariant`, `quiet`, `goals`, `marks`; `refused` count under `Symmetry` and `0` under `Quotient`; `successors` keyed by `(reduced_target_key_id, verdict, answers, observed)` with multiplicity under `Symmetry`, set membership `1` under `Quotient`, and idle in-key stutters ignored under `Quotient`) — compares against `representatives[&id]` via `Names::explain` (`src/audit.rs:143-233`), and enqueues **no** children. Because `id`'s `expand: true` entry enters the FIFO queue before any `expand: false` merge target for `id` (including self-loops onto `id`), `representatives[&id]` is always populated before `next` is popped, and the walk visits at most `|Q|` expanded representatives and `O(|E_Q|)` merge edges.

2. **Documented soundness contract & docs (`src/audit.rs`, `llms.txt`, `skills/klaw/SKILL.md`, `README.md`, `CHANGELOG.md`)**
   - State clearly in rustdoc, `llms.txt`, `skills/klaw/SKILL.md` (`:17`, `:134`), `README.md` (`:103`), and `CHANGELOG.md` what `.audit_merges()` proves and does not prove:
     - **Proves**: determinism, `Eq`/`Hash`/key consistency, and 1-step `Behavior` agreement (`Symmetry` or `Quotient` rules) for every concrete state `next` (unequal by `Eq` to previously seen concrete states) reached in 1 step from an expanded representative of the reduced graph whose key merges into an earlier representative `rep`.
     - **Does not prove**: (a) divergences between two concrete states that the model's own `Eq` already treats as equal (`seen` deduplicates by `Eq`, so models overriding `PartialEq` to ignore `history`/`trace` must move that projection out of `Eq` and into `.quotient(key)` for `.audit_merges()` to check their merges), or (b) divergences reachable only by continuing to expand a merged state `next` (for example, when `rep -> r'` and `next -> n'` have identical 1-step `Behavior` while `n'` itself breaks an invariant or disagrees with `r'` at depth +1). Recommend pairing `.audit_merges()` on full models with bounded `.audit()` on small instances where concrete states are finite.
   - Works with `check()`, `live()`, `properties()`, `find*()`, and `threads()`/`.parallel()` (running before search, just like `audit()`).

### Verification

- Add unit and integration tests in `tests/quotient.rs` and `src/tests.rs`:
  - **Infinite concrete state space, sound quotient**: model with unbounded `history: Vec<Event>` or monotonic clock/counter events carrying absolute timestamps projected to a small finite quotient — verify `.audit_merges()` terminates quickly, visits every quotient state and merge edge, and passes even when concrete event payloads differ across merged states.
  - **Sound symmetry with permuted refused events**: `Pool([u8; 3])` keyed by sorted counts (`[2, 0, 0]` refuses event `0`, `[0, 2, 0]` refuses event `1`) — verify `.canonical(sorted).audit_merges()` passes.
  - **Broken quotient caught at deep merge**: model whose quotient key forgets a subtle flag only reachable at depth 8 (where `audit_limit(200)` misses it) — verify `.audit_merges()` panics naming both paths and the exact diverging `Behavior` field (`invariant`, `quiet`, `goals`, `marks`, `refused` count under `Symmetry`, or `successors` key/verdict/fairness/holds).
  - **Determinism and key-contract bugs**: non-deterministic `key`, `Eq`/`Hash` disagreement, or non-deterministic `step` on a merged state are all caught with clear panics.
  - **Differential check on small finite quotients (without `max_depth`)**: on random finite quotients without `max_depth`, verify (a) **soundness** — every `.audit_merges()` failure is also a full `.audit()` failure — and (b) **completeness for 1-step merges** — every failure where a concrete state (`known.is_none()`) 1 step from an expanded representative disagrees in `Behavior` with its key's representative is caught by `.audit_merges()`. Also include a targeted 2-step-only divergence test documenting the exact boundary where full `.audit()` catches what `.audit_merges()` skips.

### Settled decisions

- Decided 2026-12-26 (maintainer, adversarial cleanup): ✅ Name the method `Checker::audit_merges(self)` and restrict it to reduced checkers (`Symmetry` and `Quotient`) — makes the 1-step merge-edge contract unmistakable and prevents callers on an exact `Identity` checker from confusing it with `audit()` (rejected: `Checker::audit_quotient`; exposing `audit_merges` as a redundant alias on `Identity`).
