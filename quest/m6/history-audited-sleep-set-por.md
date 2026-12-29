# [M] Add audited sleep-set partial-order reduction for History and Tasks

## Goal

Add audited event-independence / sleep-set partial-order reduction (`Histories::independent(|e1, e2| ...)`, gated by `AuditReady`) so `History` and `Tasks` models with commuting events prune redundant interleavings soundly without blind assumptions about hidden `Rc<RefCell<_>>` mutations inside arbitrary Rust `Future`s.

## Plan

- Decided 2026-12-29 (maintainer, `/quest-plan`): ✅ **Add audited sleep-set independence (`Histories::independent`) gated by `AuditReady` rather than unsound automatic `Future` DPOR** — arbitrary Rust futures can share interior-mutable state invisible to `Tasks`, so soundness requires explicit independence declarations checked mechanically by `.audit()` for diamond commutativity (rejected: automatic waker-only DPOR on arbitrary `Future`s; skip POR on `History`).
- Public API (`src/history.rs`):
  - `Histories::independent<F>(self, indep: F)` where `F: Fn(&H::Event, &H::Event) -> bool + Sync` (symmetric irreflexive relation declaring pairs of events that commute), weakening audit policy to `Unaudited` until `.audit()` or `.assume_sound()`.
  - Implement sound BFS sleep-set propagation:
    - Each frontier node carries a compact sleep set of events already explored via independent siblings; when advancing by event `e`, propagate only sleep-set events `s` with `indep(e, s)` (dropping any event dependent on `e` so dependent follow-ups are never missed).
    - Guarantee that any safety violation (invariant, step rule, or quiet deadlock) reachable in the full history tree within `.max_depth(d)` / `.up_to(d)` remains reachable (with a valid shortest-class trace) and that quiet/terminal detection does not misclassify sleep-set-pruned states as deadlocks (`History::quiet` runs only when the true enabled event set is empty, never merely because remaining enabled events are in the sleep set!).
    - Keep serial and `.threads(n)` parallel runs deterministic and matching.
- Audit contract (`Histories::audit()` with `.independent(f)`):
  - Check symmetry (`indep(a, b) == indep(b, a)`), irreflexivity (`!indep(a, a)`), and determinism of `indep`.
  - Full `.audit()` explores the **unreduced** history tree within the depth bound: at every reached history where both `a` and `b` are offered with `indep(a, b)`, verify diamond commutativity (enabledness/refusal, rule verdicts, invariant, quietness, offered events, coverage goals, and state keys when `.key()` is set) AND verify that continuing from both `[..., a, b]` and `[..., b, a]` preserves full suffix behavior within the depth bound, panicking with the exact witness history on any violation (catching hidden waker/flag divergences visible only on later steps).
- Verification & docs:
  - Differential oracle tests over random branching `History` and `Tasks` models verifying that whenever `.audit()` passes, reduced search agrees on every safety verdict, deadlock verdict, and reachability witness while dramatically cutting explored histories, and that any broken independence relation (e.g. hidden shared `RefCell` mutation between two polled futures) panics loudly under `.audit()`.
  - Update `examples/`, `llms.txt`, `skills/klaw/SKILL.md`, and rustdoc.
- Verify with `nix develop --command quest gate just ci`, `just eval-check`, and `just site-check`.

## Related

- [/quest/m4/fix-history-engine-and-tests.md](/quest/m4/fix-history-engine-and-tests.md) - unifies the `History` BFS engine
- [/quest/m6/history-state-key-dedup.md](/quest/m6/history-state-key-dedup.md) - composes with sleep-set reduction for maximum depth scaling
