# [M] Polish Checker builder API, klaw::builder markers, and docs

## Goal

Refine the `Checker` / `Histories` builder surface landed in [PR #213](https://github.com/kixel-ai/klaw/pull/213) and [PR #206](https://github.com/kixel-ai/klaw/pull/206) for `0.10.0`: make bulk property registration ergonomic without `.clone()`/`.skip(1)` ceremony, check duplicate property names immediately on registration, organize builder type-state markers under `klaw::builder`, seal internal builder traits, fix the false parallel `SearchPhase::Replay` notification from [PR #209](https://github.com/kixel-ai/klaw/pull/209), and clean stale docs across the crate.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Keep `.property(p)`, replace `.with_properties(first, rest)` with `.with_properties(props)` accepting `IntoIterator<Item: IntoProperty<'a, M, F>>` (panicking immediately on empty iterator), check duplicate property names on registration, group builder markers into `klaw::builder`, seal `PropertySet`/`LiveProperties`/`IntoProperty`, fix false parallel `SearchPhase::Replay`, and clean stale docs in `m4` for `0.10.0`** — eliminates 50+ `.with_properties(props[0].clone(), props.iter().skip(1).cloned())` sites and ~18 root marker exports while preserving compile-time rejection of empty `.live()`/`.properties()` and `.cover*().find*()` (rejected: revert builder-registered properties back to terminal arguments; keep `(first, rest)` on `with_properties`; keep all builder markers flat at crate root; drop breaking cleanups after `0.9.0`).
- Decided 2026-12-30 (maintainer, `/quest-plan`): ✅ **Fold doc version-archaeology pruning (`"In 0.9..."`, `"Gone since 0.6/0.7"`) and the `.quotient(key).live()` global-fairness doc note into this quest, retiring `quest/m5/prune-version-archaeology-from-docs.md` and `quest/m6/permutation-annotated-symmetric-liveness.md`** — avoids churning the exact same four doc files twice across `0.10.0` and `m5` while documenting today's global-fairness quotient pattern directly (rejected: keep version-archaeology doc cleanup in a separate `m5` quest).
- Ergonomic property registration (`src/lib.rs`, `src/liveness.rs`):
  - Introduce a sealed trait `IntoProperty<'a, M, F>` implemented for `Property<'a, M, F>` (zero-cost move) and `&Property<'a, M, F>` (cheap `Arc` clone).
  - Accept `impl IntoProperty<'a, M, F>` in `Checker::property` so both `.property(p)` and `.property(&p)` work without manual `.clone()`.
  - Change `Checker::with_properties<F, I>(self, properties: I)` to accept `I: IntoIterator, I::Item: IntoProperty<'a, M, F>` so `&[Property]`, `&Vec<Property>`, `[p1, p2]`, and `Vec<Property>` all pass directly; assert immediately that at least one property was provided (`"with_properties requires at least one property"`, matching `.threads(0)` and `.audit_limit(0)`), while keeping `.live()` / `.properties()` with zero registered properties a compile-time error (`E0599`).
  - Check duplicate property names immediately inside `Checker::property` and `Checker::with_properties` (matching `Goals::add` on `.cover*()`), instead of waiting until `.live()` / `.properties()`.
- Organize builder markers into `pub mod builder` (`src/lib.rs`, `src/audit/policy.rs`, `src/history.rs`):
  - Move builder type-state markers and traits out of crate root into `klaw::builder`: `Full`, `Parallel`, `Identity`, `Symmetry`, `Quotient`, `Exact`, `Unaudited`, `Audited`, `Assumed`, `AuditReady`, `CanAudit`, `WeakenAudit`, `NoGoals`, `WithGoals`, `NoProperties`, `GraphProperties`, `LivenessProperties`, `MixedProperties`, `PropertySet`, `LiveProperties`, `IntoProperty` (and keep `history::Unset` / `history::DepthPolicy` documented alongside or re-exported there).
  - Seal `PropertySet`, `LiveProperties`, and `IntoProperty` behind a private `sealed` supertrait, matching `AuditReady`/`CanAudit`/`WeakenAudit`.
  - Keep core modeling, execution, and result types at crate root (`Machine`, `Fair`, `Fairness`, `History`, `Property`, `Graph`, `Liveness`, `Checker`, `Histories`, `Report`, `Error`, `Violation`, `Exceeded`, `Uncovered`, `Vacuous`, `Trace`, `Replay`, `Walk`, `HistoryWalk`, `Tasks`, `TaskHandle`, `TaskId`, `TaskStep`, `TaskState`, `Step`, `Commit`, `HistoryStep`, `HistoryCommit`, `Rules`, `Transition`, `Disabled`, `Stats`, `Progress`, `SearchPhase`, `Bound`, etc.).
- Fix false `SearchPhase::Replay` notification in parallel liveness (`src/liveness/threads.rs:60-64`):
  - Parallel `K::recall_shared` scans already-retained keys/fingerprints in memory without running a second search, so remove the misleading `if K::SEARCHES { progress.tell(stats, SearchPhase::Replay); }` call and update progress tests accordingly.
- Clean stale documentation, version-archaeology prose, comments, and call-site noise:
  - Strip accumulated `"In 0.9..."`, `"Gone since 0.6/0.7"`, and version-scoped phrasing from `README.md`, `llms.txt`, `skills/klaw/SKILL.md`, and `src/` rustdoc so user and agent docs describe the current API directly in present tense (keeping a single concise current-version header in `llms.txt` if useful, and full migration history strictly in `CHANGELOG.md`).
  - Clarify concisely in `src/lib.rs`, `llms.txt`, and `skills/klaw/SKILL.md` that models with symmetric peers whose rules, goals, properties, and fairness classes are all symmetry-invariant (e.g., global `WF(Next)`) can use `.quotient(canonical_key).audit().property(...).live()` (or `.audit_merges()`) directly.
  - `src/lib.rs:56`: update quick-start helper return type to `klaw::builder::*`.
  - `src/lib.rs:1064`: delete stale `# Panics` sentence claiming `Checker::find` panics when `.cover()` registered a goal.
  - `src/liveness.rs:949-962`: align the compile-fail doctest with its comment (test `.properties()` on a `Liveness` property, or label the `Idle: !Fair` test accurately).
  - `src/audit.rs:40`: remove stale comment stating `Machine` need not implement `Debug`.
  - `skills/klaw/SKILL.md`: add `Debug` to the `#[cfg_attr(test, derive(...))]` line (`:15`), update step 5 (`:18`) to reference `klaw::walk_history` for `History` counterexamples, and remove the stale `"two to three times the memory one thread does"` claim (`:136`).
  - Clean up all 50+ `.with_properties(p[0].clone(), p.iter().skip(1).cloned())` and redundant `.clone()` sites across `examples/graph_properties.rs:146`, `examples/liveness_fairness.rs:133`, `src/audit/policy.rs`, `src/liveness/test*.rs`, `src/progress/test.rs`, `tests/`, `bench/compare/`, `site/wasm/`, `eval/cold-start/`, `llms.txt`, `README.md`, and `CHANGELOG.md`.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, `just site-check`, and `just tlc-oracle`.

## Related

- [/quest/m4/release-0-10-0.md](/quest/m4/release-0-10-0.md) - gated on this quest before publishing `0.10.0`
- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - companion `0.10.0` History cleanup
- [/quest/m4/simplify-tasks-cancel-offers.md](/quest/m4/simplify-tasks-cancel-offers.md) - companion `0.10.0` Tasks cleanup
