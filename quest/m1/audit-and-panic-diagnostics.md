# [M] Sharpen audit, Uncovered, Walk, and un-audited panic diagnostics

## Goal

Replace opaque internal dumps and unattributed panics in `klaw` with actionable, deterministic diagnostics:
- Make `Checker::audit` / `audit_limit` key-disagreement panics name the exact mismatch (invariant, quiet, goal, property, refused count, or differing successor with representative paths and named fairness/property verdicts) instead of dumping the private `Behavior` struct with raw bitmasks and integer key IDs.
- Sharpen `audit` hash-collision and nondeterminism messages so users immediately see what broke and how to fix it.
- Format `Uncovered`'s `Display` with human-readable counts and reached goals/depths instead of raw `Stats { ... }` debug output.
- Attribute un-audited `Checker` panics to the exact `goal "name"`, `property "name"`, or `` `fairness` `` (separating `fairness` from `steps_settle`), and add `panic::blame` step/prefix context to `klaw::walk`.

Non-goals: changing search semantics, adding `Debug` bounds to `Machine` or matching keys, or changing `Refusal`/`NotQuiet` `Display` strings.

## Plan

### Verified diagnostic gaps & triggers

1. **Opaque `Behavior` struct dump on `canonical`/`quotient` key disagreement (`src/audit.rs:51-62, 488-505`)**
   - `assert_eq!(first, &behavior, "{kind} key {group} disagrees after {} and {}", ...)` prints the private `Behavior` struct: raw property bitmasks (`marks: [1, 0]`), raw step-predicate vectors (`holds: [None, Some(false)]`), and an unsorted `HashMap<(usize, Verdict, Answers, Option<Observed>), usize>` keyed by meaningless internal integer key IDs (`2`, `4`) with no event names and no paths for those target keys.
   - **Fix**:
     - Store a `key_paths: Vec<(usize, Option<M::Event>)>` (or keep `keys` indexed by `id`) so any target key `id` formats as `key {id} (first reached after {path})`.
     - Track one representative `M::Event` alongside each successor entry's count in `Behavior::successors` (`(usize, M::Event)`), and keep `(usize, bool, String)` (`(number, strong, debug_name)`) in `Observed::classes` so fairness prints as `Weak(Class::Next)` / `Strong(Class::Deliver)` rather than `(0, "Next")`.
     - Add `property_name(&self, index: usize) -> &'static str` to `Temporal<M>` (`src/audit.rs:70-86`) so `Promises` exposes each `Property`'s name for both `marks` and `holds`.
     - Write a dedicated `explain_disagreement(...) -> String` helper that compares `first` and `behavior` deterministically and formats the first concrete mismatch(es) while preserving the existing prefix `"{kind} key {group} disagrees after {first_path} and {here}: {reason}"` (which `tests/audit.rs:749, 1122` assert):
       - `invariant`: `Ok(())` vs `Err("...")`
       - `quiet`: quiet vs enabled, or different rules
       - `goal "{name}"`: `true` vs `false`
       - `property "{name}"`: state predicates disagree
       - `refused` count (under `canonical`): `N` vs `M`
       - differing successor (sorted deterministically by target key `id`, verdict, goals, fairness, holds): names the example event(s), target key's first-reached path, step verdict, fairness classes, and step-property verdicts, plus multiplicity under `canonical`.

2. **Confusing `audit` Hash-collision and nondeterminism messages (`src/audit.rs:115, 140, 157, 201-227, 277, 317-344, 375, 463-474`)**
   - At `src/audit.rs:375`, under identity matching (`!C::REDUCED`) with `.fingerprint()`, a broken manual `Hash` prints `"Hash collision {fingerprint:?} for unequal keys after ..."` even though no key function is in use. Say `"unequal states"` when `!C::REDUCED` and `"unequal {kind} keys"` when `C::REDUCED`, and add a hint that `Hash` must feed every field `Eq` compares (keeping the `"Hash collision"` prefix asserted by `tests/audit.rs:146, 555`).
   - Add explicit `"is not deterministic"` phrasing to repeated-call `assert_eq!` failures (`invariant`, `events`, `quiet`, `goal`, `property`, `fairness`, `step`, `transition`), format fairness pairs as `Weak(...)`/`Strong(...)` instead of `(class, bool)` tuples, and drop raw `[u64; 2]` hash arrays from unequal-state/key nondeterminism messages (`audit.rs:212, 277`).

3. **`Uncovered::fmt` dumps raw `Stats` debug and hides `reached` goals (`src/coverage.rs:46-50`)**
   - Currently prints `uncovered goals ["x"] after Stats { distinct: ..., generated: ..., depth: ..., queue: ..., refused: ..., quiet: ... }` and omits `self.reached` entirely.
   - Change to `uncovered goals {:?} after {} distinct (depth {}, {} quiet)` (preserving `"uncovered goals [...] after "` checked by `tests/history.rs:1343` and `src/tests.rs:596`), appending `; reached: "a" (depth 1), ...` when `!self.reached.is_empty()`.

4. **Unattributed panics in un-audited `Checker` runs and `Walk` (`src/search.rs:459-520`, `src/liveness.rs:1244-1285`, `src/liveness/threads.rs:433-458`, `src/coverage.rs:254-265`, `src/walk.rs:131-248`)**
   - In `src/search.rs:459-520`, add `pub(crate) name: Cell<Option<&'static str>>` to `At` (stack-only, zero allocation) so `At::label()` renders:
     - `What::Goal` with `Some(name)` -> `goal "{name}"` (matching `src/history.rs:641`), or `"a goal"` when `None` (for anonymous `find*`).
     - `What::Property` with `Some(name)` -> `property "{name}"` (matching `src/audit.rs:112`).
     - `What::Fairness` -> ``"`fairness`"`` alone (removing the ambiguous ``"`fairness` or a property"`` string at `src/search.rs:514`).
   - Pass `&At` into `Record::expand` / `Record::step` and into goal observers so `Recorder::expand`, `Recorder::step` (separating `F::promise` under `What::Fairness` from `property.holds` under `What::Property` + `property.name`), `Watcher::expand`/`step`, and `Goals::observe` set the exact name before invoking user closures.
   - Wrap model callbacks in `Walk::check_init`, `Walk::take`, and `Walk::check_quiet` (`src/walk.rs:131-248`) with `panic::blame(..., || panic::context(..., &self.events, event))` so a `debug_assert!` or panic partway through `klaw::walk(init).run(events)` reports which callback, event, and prefix panicked.
   - Update `tests/panic.rs:170-260` (and `tests/walk.rs:445` if `Walk` wraps `step` panics) to assert the sharper named messages, and add tests in `tests/audit.rs`, `tests/panic.rs`, `tests/walk.rs`, and `src/coverage/test.rs` covering every improved diagnostic (including `canonical` and `quotient` disagreements across invariant, quiet, goal, property, refused count, fairness, and successor target keys).

## Waiting

- Maintainer: Should `Step`'s refusal-after-acting panic (`src/step.rs:116`, currently ``"`step` refused {event:?} but {acted}"``) also append a short fix hint (e.g., `"; refuse with Err(Disabled) before touching cx, or try on a clone and call cx.replace(next)"`), updating exact-match tests in `tests/step.rs:133` and `tests/walk.rs:445`?
  - Append the fix hint and update `tests/step.rs:133` and `tests/walk.rs:445` to match (Recommended) - first-time users routinely hit this when wrapping fallible production helpers and immediately learn the `cx.replace(next)` pattern from the panic itself.
  - Keep the short panic string unchanged - preserves exact-string assertions in callers that match the whole message rather than a substring.
