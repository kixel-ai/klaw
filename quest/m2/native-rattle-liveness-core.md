# [L] Pure-Rattle Fair Tarjan-SCC liveness core

## Goal

Extend `rattle/klaw/` with the pure-Rattle `Fair` Tarjan-SCC liveness core (`Fair`, `Fairness`, `Property::{eventually, settles, leads_to, steps_settle}`, CSR `StateGraph`, iterative Tarjan-SCC fair-component pruning, and shortest-stem fair-lasso extraction via `Checker::live`), proven under `snek prove` on `x86_64-linux`, passing 1:1 differential parity against Rust `klaw`'s brute-force liveness oracle (`tests/common/liveness/mod.rs`), quotient-loop suite (`tests/quotient.rs`, `tests/common/liveness/quotient.rs`), and `tests/tlc_oracle.rs` random-graph suite, and verified consumable via `[external.klaw]` in standalone `snek`.

Non-goals: `parallel` liveness (`flood`/`threads`/`gather`), `audit()`/`audit_merges()`, graph-only `Property` extensions (`recoverable`, `eventually_within`, `once`, `historically`, `since`), `klaw-trace` export, or mechanizing a full temporal-logic soundness proof in AnTT beyond Rattle's MIR safety and structural invariants.

## Plan

### Context & settled contract

This quest completes [kixel-ai/klaw#156](https://github.com/kixel-ai/klaw/issues/156) and unblocks `kixel-ai/rattle2`'s `quest/m16/native-klaw-models.md` (`[external.klaw]` pinning and 1:1 `moq_relay` handoff + native-only Rattle model checking).

### Concrete design

1. **Public liveness API (`rattle/klaw/src/`)**
   - `Fair: Machine` trait:
     - `type Class: Clone + Drop + Eq + Hash` (or Rattle's native `HashKey` bound matching Quest 1's map choice).
     - `fn fairness(&self, event: &Self::Event, next: &Self, out: &mut Vec<Fairness<Self::Class>>);`
     - Semantics match `src/liveness.rs:1285` (`Recorder::stutters`): any step into an equal concrete state (`next == state`) is a stutter under BOTH `Identity` and `Quotient` — it is never recorded in `StateGraph` and neither takes nor enables any fairness class. Only a step between *unequal* concrete states (`next != state`) is recorded; under `Quotient`, when those unequal concrete states share a key, it is recorded as a non-stutter self-loop on that key.
     - Overlapping fairness classes on a single step are supported (deduplicated per edge).
     - One class must keep a single strength (`Weak` vs `Strong`) across all steps in a search; conflicting strengths on the same class return `Error::Contract(ContractError::ConflictingFairness)` (keeping `rattle/klaw` `#![never_panics]` and letting the parity driver compare against `tests/liveness.rs::a_class_keeps_one_strength_on_a_step_and_across_them`).
   - `Fairness<C>` enum (`Unfair`, `Weak(C)`, `Strong(C)`).
   - `Property<M>` supporting the four temporal forms required by `live`:
     - `Property::eventually(name, p)` (`<>P`)
     - `Property::settles(name, p)` (`<>[]P`)
     - `Property::leads_to(name, p, q)` (`[](P => <>Q)`)
     - `Property::steps_settle(name, a)` (`<>[][A]_vars`, where stutters (`next == state`) are never passed to `a`, while non-stutter steps including unequal concrete states sharing a quotient key are checked)
   - `Counterexample::Lasso { stem: Trace<M>, cycle: Trace<M> }`, `ViolationKind::Liveness`, and `Violation::cycle()` / `Violation::is_lasso()` / `Violation::replay()` (replaying `stem` then `cycle` once, matching `src/error.rs` and `src/trace.rs`).
   - `Checker::live(&[Property<M>]) -> Result<Report<M>, Error<Trace<M>>>`:
     - Available on `Identity` and `Quotient` checkers, and **not** on `Symmetry` (`canonical`), because symmetry may rename fairness classes (`src/lib.rs:593-637`).
     - Runs safety rules (`invariant`, `Step::rule`/`require`, `transition`, `quiet`), bounds (`max_states`, `max_depth`), and `cover*` goals during the BFS recording pass (`src/liveness.rs:991-1037`): a safety violation or exceeded bound takes precedence over liveness and coverage; the first broken property in slice order takes precedence over `Error::Uncovered`.

2. **State graph, Tarjan-SCC fair-component pruning, and lasso extraction (`rattle/klaw/src/liveness/`)**
   - **`graph.rt`**: Compact CSR `StateGraph` mirroring `src/liveness/graph.rs`:
     - `offsets: Vec<usize>` (`len == states + 1`, monotonically non-decreasing, ending at `to.len()`), `to: Vec<u32>`, edge class-set labels (`Sets` mapping sorted deduplicated class lists to compact label IDs so overlapping classes stay small), `strong: Vec<bool>`, per-property state marks, and per-property edge step-predicate bits.
     - Keep Rattle-provable CSR invariants (`offsets[i] <= offsets[i+1] <= to.len()`, `to[e] < states`, `label` in bounds) cleanly structured so `snek prove` closes indexing goals without bloated proofs.
   - **`fair.rt`**: Single-threaded fair-component splitting mirroring `src/liveness/fair.rs`:
     - Pre-peeling: settle `ends` (states with no outgoing edge in the searched set) and `starts` (topological in-degree peeling of states with no incoming edge in the searched set); a singleton with no self-loop is fair iff it enables no fairness class (`alone`).
     - Iterative Pearce-form Tarjan SCC over remaining searched states using explicit `index`, `stack`, and `calls` vectors (no recursion, bounded memory, provably safe indexing).
     - Per-SCC `Tally` over touched classes:
       - If any weakly fair class is enabled in every state of the SCC and never taken by an internal edge (`Starved::Weak`), drop the whole SCC (no subcycle can satisfy it).
       - If one or more strongly fair classes are enabled in the SCC and never taken internally (`Starved::Strong`), remove every state enabling any starved strong class and push the remaining states back onto the Tarjan worklist to re-split.
       - Otherwise (`Starved::Nothing`), the SCC is a fair component.
   - **`lasso.rt`**: Shortest-stem fair-lasso extraction mirroring `src/liveness/lasso.rs`:
     - `Levels` tracking BFS depths by state index; share whole-graph fair components (`everywhere`) across `Settles` and `StepsSettle`, and use whole-graph fairness to prune unreachable/unfair states before splitting restricted regions for `Eventually` and `LeadsTo`.
     - `Stems::search` BFS from `starts` (depth-ordered seeds: state `0` for `Eventually`/`Settles`/`StepsSettle`; reachable `P && !Q` triggers for `LeadsTo`) staying within the property's allowed region, plus direct-stem handling for `LeadsTo` components that contain a trigger (`Stem::Direct`), picking the minimum-length stem into a breaking fair component.
     - `cycle()` construction inside the chosen fair component: collect obligations in deterministic class order (`Visit::Takes(c)` for each class taken inside, `Visit::Disables(c)` for each weak class enabled somewhere inside but untaken, plus `Visit::Needed` for `Settles` non-`P` state, `StepsSettle` failing edge, or `LeadsTo` `Stem::Direct` trigger state), then BFS-chain shortest internal segments meeting remaining obligations and returning to `entry` (empty `cycle` when `entry` stutters fairly with no obligations).
     - Recall concrete states and reconstruct `stem` and `cycle` `Trace<M>` events (including `cycle.init` at the cycle entry state) matching `Replay::run` (`src/liveness.rs:1352-1454`): because parallel edges between the same states/keys can carry different fairness classes or `steps_settle` outcomes, each reconstructed hop must match the recorded target key, exact fairness class set, AND `steps_settle` predicate bit — never target state alone — so `Violation::replay()` and `cycle.replay()` produce valid fair counterexamples identically to Rust `klaw`.

3. **Differential parity, quotient-loop coverage, and `[external.klaw]` smoke test**
   - Extend `rattle/klaw_parity/` and `tests/rattle_parity.rs` to test `live()` 1:1 against Rust `klaw` (sharing the `tests/tlc_oracle.rs` random graph/control generators via `tests/common/` alongside `tests/common/liveness/` so nothing is duplicated):
     - Every directed-graph test from `tests/liveness.rs` (weak fairness forbidding stopping, strong fairness outlasting flapping, strong fairness keeping non-enabling subcycles, overlapping weak/strong classes, outcome-dependent fairness reading `next`, conflicting class strength returning `ContractError`, `LeadsTo` direct vs triggered stems, `Settles`, `StepsSettle`, 0-step stutter lassos, and `cover*` + `live()`).
     - Quotient-loop parity from `tests/quotient.rs` and `tests/common/liveness/quotient.rs`: directed flapping/parallel-edge cases (`a_fair_step_within_a_key_is_no_stutter`, `replays_the_step_that_breaks_the_predicate`) plus random lifts validated with `Copies::validate` (checking that quotient cycles return to their entry key, take every owed class, and break the property).
     - Seeded random fair-graph differential suite matching `tests/common/liveness/mod.rs` (500+ random graphs across all 4 `Property` forms and overlapping weak/strong promises) and `tests/tlc_oracle.rs`'s 160 random graphs + control cases: assert 1:1 agreement with Rust `klaw` (and brute-force `oracle`) on pass/fail verdict, shortest stem length, `Stats`, and independent replay validation of every returned lasso (stem replays, cycle closes on state/key, cycle takes every owed weak/strong class, cycle breaks the property).
   - Add an `[external.klaw]` consumption smoke check (in `just rattle-parity`): materialize a clean throwaway git repo under `.tmp/` from the current working tree's `snek.toml` and `rattle/klaw/` (avoiding `nightly.yml`'s `filter: blob:none` partial clone and working cleanly on dirty local trees), point `[external.klaw]` (`path = "rattle/klaw"`) at its commit SHA via `GIT_CONFIG` `url.<tmp-repo>.insteadOf` (matching `rattle2/rattle/test_external.sh`), and prove a tiny downstream consumer crate depending on `klaw`, verifying `snek` resolves root `snek.toml` + `rattle/klaw/snek.toml` cleanly with zero unexpected transitive deps.
   - Update `rattle/klaw/src/lib.rt` trust-boundary doc comment to cover `StateGraph`, Tarjan-SCC pruning, and lasso extraction.

### Verification

- On `x86_64-linux`:
  - `snek prove klaw` passes with status `proven` and zero axioms.
  - `snek prove --tests klaw` passes unit tests for CSR `StateGraph`, Tarjan SCC splitting, conflicting-strength rejection, and lasso replay.
  - `just rattle-parity` (`quest test --only rattle`) passes 1:1 differential parity for BOTH Quest 1's safety/coverage/`walk` suite and Quest 2's full liveness/lasso/TLC-graph suite, plus the `[external.klaw]` resolution smoke test.
  - Plant at least two liveness bugs locally (e.g., skipping strong-fairness re-splitting and ignoring overlapping classes) and confirm `tests/rattle_parity.rs` catches both before cleaning up.
  - Confirm `just rattle-parity` stays comfortably within `.github/workflows/nightly.yml`'s 20-minute step timeout.
- Cross-platform / gate hygiene:
  - `just ci` passes without requiring `snek` (ARM64 merge queue and macOS unaffected).
  - `cargo package --list` still excludes `snek.toml` and `rattle/`, and Rust `klaw` stays `hashbrown`-only.

## Hosts

- linux - standalone `snek` proving and native Rattle executables run only on x86-64 Linux
- x86_64

## Required

- [/quest/m2/native-rattle-safety-core.md](/quest/m2/native-rattle-safety-core.md) - establishes standalone `snek`, `rattle/klaw/`, exact BFS `checker`, `walk`, `cover`, and the `x86_64-linux` parity harness

## Closes

- https://github.com/kixel-ai/klaw/issues/156 - completes the pure-Rattle safety + `Fair` liveness core contract awaited by `kixel-ai/rattle2`
