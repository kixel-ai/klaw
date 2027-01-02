# Changelog

Notable changes to klaw, in the format of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versions follow [Semantic Versioning](https://semver.org/): before 1.0, a minor version may break the API.

## [Unreleased]

### Migrating from 0.10

- **Breaking** — Every `Checker` search tells states apart by a 128-bit hash of each state, or of its key. Exact
  matching by `Eq`, the default since 0.7, is gone.
  - After the unsharded prefix, unequal states with the same hash can hide a violation. Run `.audit()`,
    which reports them, on each model unless it derives `Hash` and every field is made of integers, strings, and the
    standard library's collections of them. A handwritten `Hash` may skip a field `Eq` compares, a `PathBuf` hashes
    `x` and `/x` alike, and some collections leave out their length, as those of `im-rc` 15.1 and `bitvec` 1.1 do.
  - Delete `.fingerprint()`. Without a `.canonical(key)` or `.quotient(key)`, delete its `.assume_sound()` too.
- **Breaking** — `klaw::builder::Exact`, the default audit policy, is now `klaw::builder::Unreduced`.
- **Breaking** — `Histories` uses audit and key typestates like `Checker`. A full audit may come before `.key(key)`,
  while a second audit, key, or incompatible assumption is rejected at compile time. Conditional audit branches must
  construct each builder path separately, and explicit `Histories` types that name the audit policy must use
  `klaw::builder::Audited` where appropriate. Explicit types for keyed searches must also end in
  `klaw::history::Keyed`; the default final parameter is `klaw::history::Unkeyed`.
- **Breaking** — `Refinement::map_event` and `Refinement::allow_early_quiet` can each be configured once, bounded by
  the public sealed traits `klaw::builder::CanMapEvent` and `klaw::builder::CanAllowEarlyQuiet`. A second mapper or
  redundant `.allow_early_quiet()` call is rejected at compile time instead of silently replacing or nesting.
- **Breaking** — `Refinement` now checks abstract step matching in `Machine::transition` after `concrete.transition`,
  reporting `RefinementStep` and failed abstract step/transition rules as `ViolationKind::Transition` instead of
  `ViolationKind::StepRule`. Panics inside projection, event mapping, or abstract stepping during a transition are now
  blamed on `` `transition` `` instead of `` `step` ``.

### Changed

- `.audit_merges()` now compares up to two steps at merges under `.canonical`, `.quotient` and `Histories::key`.
  Search bounds can shorten the comparison. Even a pass gives no evidence about unchecked continuations.
- Even without an audit, `Checker` now checks `Eq` on each unsharded fingerprint hit and panics on unequal
  states or keys. This covers only the first `SPLIT` states (16,384, or 64 under Miri), including hits while
  full. The next admission drops all exact copies. Parallel searches start unsharded and can split earlier
  when workers first share a level. Later hits on any key rely on the hash alone. Deep hits inside the
  guard can replay a path to reconstruct a heap-backed state or key instead of keeping every copy.

- A `History` search no longer evaluates an accepted history's first offer early, as 0.10.1 did. A branching async model
  gives up the 1.2× speedup that brought and uses less memory. Verdicts, counts and witnesses are unchanged. A panic in
  the `Drop` of a state the search is done with is no longer hidden, and on one thread each goal is again asked at most
  once of each history.
- A `History` search with `on_progress` asks `quiet` of a history, and any quiet goal, only on that history's turn, so
  stopping the search runs neither early.
- After splitting, the visited set keeps 16 bytes per fingerprint instead of a clone. In the recorded benchmarks that cut
  peak memory from 859 to 412 MiB on 10.97M inline states, and from 192 to 30 MiB on 810k heap-backed ones, and both ran
  faster. Once a search splits past `SPLIT` states, states or keys under 16 bytes can take more memory per entry because
  each sharded entry stores a 16-byte fingerprint.
- `.audit()` always reports unequal states that feed `Hash` the same input, and under a `.canonical(key)` or
  `.quotient(key)` unequal keys too. It used to check only what the search matched by, and only under `.fingerprint()`.
- A `.live()` or `.properties()` search on one thread that finds a broken property searches again to build the
  counterexample, as it did under `.fingerprint()`. Exact matching read the states it had kept. A failing search of a
  model with slow steps can take up to twice as long, and `.on_progress` cannot stop the second pass.
- A parallel search no longer requires its `canonical` or `quotient` keys to be `Send`.
- A one-thread `History` search under `.key().assume_sound()` projects and admits each key in one step, and copies each
  state less. An exhaustive and a merging async model ran about 4% faster, recovering what 0.10.1 cost them.
- A keyed `History` search uses a smaller table and looks up each key once per evaluation at `max_histories`.
  A search with 2,049 keys peaked at 204 KiB of heap, down from 348 KiB. The table holds up to 2^32 entries.
- A parallel search that observes steps, such as `.live()`, no longer explores again in serial order when `max_depth`
  cuts it off. Only a panic still needs that second pass.
- Parallel `.live()` and `.properties()` searches drop the 24 B/state recall table in favor of a 128-bit commitment
  verified on failure, commit wide BFS levels in parallel over chunked frontiers and batches, reuse a persistent worker
  pool across graph floods and peeling, parallelize reverse-graph construction and `recoverable` backward floods, and
  settle small-class SCCs with 64-bit bitmasks. Peak heap on 8-thread `credit-four` dropped from 106.3 to 66.3 B/state
  and parallel liveness and recoverability checks scale significantly faster across 8–24 cores.
- `Refinement` builds the next concrete state over a discarded one, as an unrefined search does, where it used to clone
  a fresh one on every step, and implements `Clone::clone_from` to reuse concrete state storage.
- `Checker::find*` and `Trace::replay` on a `Refinement` no longer run `project` or abstract transitions, and
  `concrete.transition` always runs before projecting the next state.
- `Histories::key` no longer requires `Key: Clone`.

### Fixed

- Keyed `History` searches at `max_histories(n)` now report broken step rules and invariants on already-admitted keys
  instead of returning `Error::Exceeded(Bound::Histories(n))`, keep parallel workers active across merged capped
  levels, and skip redundant `events` calls without an audit.
- `Histories::audit_merges` now blames child key-equality panics on the child history rather than its parent.
- A parallel check now reports a panic in a step goal, fairness callback or step property that a later
  invariant violation in the same level could hide.
- A `live` or `properties` search on one thread that reaches its limit of 2^32 - 2 states reports that limit directly,
  where it used to blame the model's `Hash`, `Eq` or key. On several threads it names that same limit however far a
  level passes it.
- A panic in the concrete `transition` of a `Refinement` step that no abstract step matches is blamed on `transition`.
  It used to be blamed on `step`, and a `find`, which checks no rules, could hit it.
- An audit that panics copying, comparing or hashing the target of a rule-breaking step no longer names that step twice,
  and one that panics comparing or hashing a fairness class names the step promising it.

## [0.10.1] - 2027-01-01

Fixes wrong, hidden and misattributed results in keyed histories, refinement, audits, walks and parallel searches.
Branching histories and failing liveness checks also run faster, and no public API changes.

### Changed

- An unkeyed, unaudited `History` search without `on_progress` or `max_histories` can evaluate an accepted history's
  first offer while its state is live, sparing a rebuild of that prefix. A branching async model ran 1.2× as fast.
  Verdicts, counts and witnesses are unchanged, with one exception: a state may move into its first step where it used
  to be dropped, so a panic in its `Drop` there can go unseen. Callbacks may run on a few histories past the one
  reported. Builds where panics abort do not look ahead.
- `Refinement` reports a broken abstract invariant as `ViolationKind::Invariant` at every depth. Past
  the initial state it was `ViolationKind::StepRule`.
- `Refinement` reports `RefinementStep` before the concrete invariant when one step breaks both, with
  or without bounds.
- A broken `settles` or `steps_settle` reuses the search's own path as its stem, and the stem search for a broken `eventually` or `leads_to` stops at the nearest fair component. On 2.1M-state graphs with cheap steps, these failing checks took 7–16% less time on eight threads.
- A parallel search that observes steps, such as `.live()`, may explore again in serial order when `max_depth` cuts
  it off, so that it reports the same result as one thread. With eight threads, two large models that hit the limit
  took 2.6–2.9× as long as without that second pass.
- An unkeyed, unaudited `History` search checks a history that no event extends while its state is live, instead of
  replaying it. A branching async model ran 31% more histories per second.
- A keyed `History` search takes the key from the live state instead of replaying the history for it, and no longer
  boxes each key.
- A `Refinement` checks the concrete rules once per accepted step instead of twice, and its states are smaller.

### Fixed

- `Refinement` reports `RefinementStep` at a `max_depth` or `max_states` bound even if the step also
  breaks the concrete invariant. The check returned `Error::Exceeded` instead.
- `Refinement::allow_early_quiet` accepts a concrete stop while an abstract event is enabled, without
  asking the abstract `quiet` rule, which defaults to `Err("Deadlock")`.
- A concrete `Step::stay` under `Refinement` no longer clones, projects, or checks the invariant again.
- `audit()` of a `Refinement` checks the projection even if the initial one mismatches, and abstract
  steps in quiet states. It takes each abstract step half as often.
- A serial check stops trying a state's events once one breaks a rule. A later panic can no longer hide that violation. If a model panic disappears on replay, the search stops at the original level.
- Parallel checks report replay progress with the confirmed verdict's counts and stop recording edges once a bound is passed.
- `Walk::outputs` keeps only successful steps' outputs when a step fails or panics.
- Progress polling no longer overflows near `usize::MAX`. The serial search's 2³² state and event limits no longer blame model callbacks.
- `LassoFairness` and the violation text list classes by step, then by `Debug` text. Parallel searches used to list them in the order their threads met them.
- When a fairness class panics in `Clone`, `Eq` or `Hash`, or is promised both strengths, a parallel liveness search no longer reports another thread's `PoisonError` instead.
- `audit()` checks that a reduced key's `Clone` keeps what `Eq` and `Hash` read. It no longer calls the key on a state
  that breaks a rule, nor tries the next state's invariant where only state goals are set, and it reports events that
  change between calls as that rather than as duplicates.
- Keyed history searches respect `max_histories` when two paths reach the same excluded
  state. Merge audits at `max_depth` still check whether an event is accepted, without
  evaluating the next state's invariant, key, or goals.
- Calling `.audit().key(...).assume_sound()` or `.audit().key(...).audit_merges()` now
  panics. Use `.key(...).audit()` to keep the full audit.
- Parallel keyed searches finish deferred goal audits and release unused projected keys.
  `HistoryWalk::check_quiet` checks duplicate offers once.

## [0.10.0] - 2026-12-30

Refinement checking holds a concrete machine to an abstract protocol, and histories can share states by an audited key.
Breaking changes tidy where the builder types live and how properties and task offers are passed.

### Migrating from 0.9.0

- **Breaking** — Import builder markers and builder traits from `klaw::builder` instead of the
  crate root. This includes `Full`, `Parallel`, `Identity`, `Symmetry`, `Quotient`, `Exact`,
  `Unaudited`, `Audited`, `Assumed`, `NoGoals`, `WithGoals`, `NoProperties`, `GraphProperties`,
  `LivenessProperties`, `MixedProperties`, `AuditReady`, `CanAudit`, `WeakenAudit`, `PropertySet`
  and `LiveProperties`. The sealing traits remain internal.
- **Breaking** — Replace `.with_properties(first, rest)` with `.with_properties(props)`.
  Pass any nonempty `IntoIterator` whose items implement `IntoProperty`, such as a
  `&[Property]`, `[p1, p2]` or `Vec<Property>`. `Checker::property` accepts `Property` or
  `&Property`. Empty collections and duplicate property names panic at registration.
- **Breaking** — Move the output buffer last in `Tasks::offer_into(map, out)`. Drop the
  history and extractor arguments from cancellation helpers. Use
  `offer_with_cancels(max_cancels, out)` or `offer_cancels_into(max_cancels, map, out)`.
  The limit counts cancelled tasks in this pool, including background tasks and direct
  calls to `cancel`.

### Added

- `klaw::refinement` checks concrete machines against abstract protocols with existential or explicit
  event matching, strict quiet-state validation, and optional `Fair` forwarding.
- `Histories::key(snapshot)` lets histories share a state key. Choose `.audit()` for a full
  check, `.audit_merges()` to check immediate behavior at merges, or `.assume_sound()` to
  take responsibility for the reduction.
- `HistoryWalk::taken` counts accepted events. `HistoryWalkError` supports `Clone`, `PartialEq` and `Eq`.

### Fixed

- Serial and parallel `History` searches share a breadth-first engine with compact parent
  links and bounded live state storage. Scoped workers join before a level is released,
  even during unwinding. Parallel searches no longer report spurious `SearchPhase::Replay` ticks.
- A `HistoryStep` takes effect only after `accept` or `HistoryCommit::done()`.
  `HistoryCommit` is now `#[must_use]`. Searches and walks report the same event prefix
  on panic. After a step or invariant panics, `walk_history` restores the accepted prefix
  when the model can rebuild it.

## [0.9.0] - 2026-12-29

The compiler now rejects many unsound or incomplete searches, and a reduced search must choose an audit or opt out.
Breaking changes give machine and history steps a typed context to finish, and one pool can hold tasks of different types.

### Migrating from 0.8.0

- **Machine steps are consuming and typed.** `Machine` now requires `Clone + Eq + Hash + Debug`, and `Machine::Event` requires `Clone + Eq + Debug`. Implement `fn step(&self, event: &Self::Event, cx: Step<'_, Self>) -> Transition`. Use `cx.refuse()` for a disabled offer, `cx.update`, `cx.try_update`, `cx.replace`, or `cx.stay` for simple transitions, and `cx.mutate` or `cx.try_mutate` followed by `Commit::done()` when recording rules or outputs.
- **History models initialize once and consume state.** Replace `History::replay` with `History::init(&self, &mut Rules) -> State` and `History::step(&self, state: State, event: &Event, cx: HistoryStep<'_, State>) -> Transition`. Use `Rules` for initialization and model rules. Use `klaw::walk_history` to replay a selected event sequence in counterexample regression tests.
- **Conditional properties are non-vacuous by default.** `.live()` and `.properties()` require unique property names and return `Error::Vacuous` when a conditional trigger is unreachable. Call `Property::allow_vacuous()` only when an unreachable trigger is intentional. Register properties with `.property(...)` or `.with_properties(...)` before the terminal.
- **Reduced searches require an audit decision.** A checker using `.canonical(...)`, `.quotient(...)`, or `.fingerprint()` must choose `.audit()`, `.audit_limit(n)`, or `.audit_merges()` where supported, or explicitly opt out with `.assume_sound()` after its final matching choice. Audits check concrete clones, equality, hashes, keys, and immediate behavior.
- **Tasks can hold heterogeneous futures.** A single `Tasks<'a>` pool can spawn borrowed futures of different types. `spawn` and `spawn_background` return typed `TaskHandle<T>` values. Poll with `poll_handle`, read typed output with `output`, and use `TaskHandle::id` for `TaskStep`. `stale_waker()` and `is_stale_waker` report wakes through superseded poll registrations. `offer_into` and `offer_cancels_into` compose task events into a model's event enum.
- **Reports have one public type.** Use `klaw::Report<P>` for checker and history results. `klaw::history::Report` and the report lifetime parameter are gone. Checker reports use `Report<Trace<M>>`; history reports use `Report<Vec<E>>`.
- **Builder states enforce complete searches.** `.threads(usize)` is shared by checker and history builders and rejects zero. A `.cover*()` goal cannot be followed by `.find*()`, and `.live()` or `.properties()` require at least one registered property.
- **Parallel results may choose among tied traces.** Parallel searches preserve complete state counts and shortest lengths, but tied shortest traces, witnesses, and rules may differ from serial offer order. Use a serial search when event order matters. `.canonical(...).properties()` is supported for graph properties.

### Added

- `.canonical(key).audit().property(p).properties()` checks recovery, deadlines and past-time rules on one or several threads.

### Changed

- **Breaking** — `Machine` now requires `Clone + Eq + Hash + Debug` and its `Event` requires
  `Clone + Eq + Debug`. `Machine::step` takes `&Self::Event` and consumes a `Step`, returning a
  `Transition`. Use `Step::refuse`, `update`, `try_update`, `mutate`, `try_mutate`, `replace`, or
  `stay`, and finish accepted `Commit`s with `.done()`. `Disabled` remains available for
  `Tasks` and `WalkError::Disabled`.
- Audits compare offered events by exact `Eq` and reject duplicate equal events. Mismatch messages
  include state debug output where it helps diagnose the model.
- **Breaking** — Property predicates require `Send + Sync` even on one thread so parallel searches
  can share them through `Arc`.
- **Breaking** — `Checker<'a, M, S, C, A, G, P>` tracks the audit policy in `A`. Plain searches default to `Exact`.
  A reduction or fingerprint requires `.audit()`, `.audit_limit(n)`, `.audit_merges()` (after a key), or
  `.assume_sound()` after the last matching choice. Audits cover later matching choices too. A second audit
  choice no longer compiles and `.audit_limit(0)` panics immediately.
- Reduced audits check that a concrete state and its clone compare equal and hash alike.
- **Breaking:** history models now initialize state once and consume it in `History::step`, using
  `HistoryStep` and `Rules` for refusals and rule checks. Use `walk_history` to replay and inspect a
  chosen history.
- `.live()` and `.properties()` now panic on duplicate property names and return `Error::Vacuous`
  for unreachable triggers. Inspect `error.vacuous()` or `error.into_vacuous()` for names and counts.
  Use `Property::allow_vacuous()` when a trigger may legitimately be absent.
- **Breaking** — Register properties with `.property(p)` or `.with_properties(first, rest)`, then call
  `.live()` or `.properties()` without a slice argument. Chain `.property(p)` to mix graph and fairness
  properties under `.live()`. The builder tracks goals in `G` and properties in `P`. Empty property
  checks, `.check()` or `.find*()` after registering a property, and `.find*()` after `.cover*()`
  no longer compile. `Checker::threads` and `Histories::threads` take `usize` and reject zero.
- Large `.fingerprint()` safety searches store full fingerprints in sharded hash tables. This trades
  increased peak memory for faster searches on the SendCreditStreams and alternating-bit benchmarks.
- Parallel checker runs may choose different shortest traces, witnesses, or rules tied at one
  depth. Complete searches preserve the distinct reachable count. Use serial search for offer order.
- Parallel `.live()` and `.properties()` record each level during exploration. They no longer
  repeat steps to build the graph or merge a second copy of the graph after the search.
- Replace `Report<'a, M>` with `Report<Trace<M>>` and `history::Report<E>` with `Report<Vec<E>>`.
  History witnesses now borrow a vector. Use `.map(Vec::as_slice)` for an `Option<&[E]>`.
  Reports own all shortest witnesses and support `Clone`, `Debug`, `Eq`, and `Send` when the path does.
  Safety checks with coverage goals record an 8-byte parent link per state during exploration.
  They build witnesses before returning, so reads never run the model again.
- Model audits now check for equal states or keys with different hashes against a reproducible sample of up to 256
  later entries as well as the first 256. Conflicts between later entries can still go undetected.

## [0.8.0] - 2026-12-27

Searches report their progress and stop on demand, a multi-threaded history search does all that one thread does, and a
violation says more about what broke. Three breaking changes make goals, names, and threaded searches uniform.

### Migrating from 0.7.0

Most models need no change. Where one stops compiling:

- **A `.cover*()` goal must be `Sync`**, even on one thread. Capture an atomic or a `Mutex` where it captured a `Cell` or
  `RefCell`.
- **`history::Threaded<H>` is gone.** Write `Histories<'a, H, DepthPolicy, Parallel>`, with `'static` where its goals borrow
  nothing, from `klaw::history::DepthPolicy` and `klaw::Parallel`.
- **Goal and rule names are `Cow<'static, str>`**, not `&'static str`: `Witness::name`, `Reached::name`, `Violation::rule`, and
  the entries of `Uncovered::missing`. Comparing one to a string literal still works; match on `violation.rule.as_ref()`.
- **`Error::rule()` borrows from the error.** Call `.to_owned()` on a name that must outlive it.
- **`Reached` is no longer `Copy`.** Borrow or `clone()` it.

```rust
// 0.7
let peak = Cell::new(0);
klaw::checker(init).cover("busy", |pool| {
    peak.set(peak.get().max(pool.held));
    pool.held > 1
});

// 0.8
let peak = AtomicU8::new(0);
klaw::checker(init).cover("busy", |pool| {
    peak.fetch_max(pool.held, Ordering::Relaxed);
    pool.held > 1
});
```

### Added

- `Checker::on_progress` and `Histories::on_progress`, which report counts, levels, and a `SearchPhase` as a search runs,
  on any number of threads. The callback runs on the calling thread, at level boundaries and between worker chunks.
  Breaking during exploration stops the search with `Error::Exceeded` by `Bound::Stopped`.
- `Checker::audit_merges`, which checks determinism, `Eq`, `Hash`, key consistency and immediate behavior at
  every distinct one-step merge from a representative under `canonical` or `quotient`. A finite reduced
  graph suffices even for unbounded histories. Keep history in `Eq` so the audit sees it, and use
  `audit` on a small finite instance to catch differences deeper along merged paths.
- `.cover*()` and `.find*()` on a multi-threaded `Histories`, with one thread's results.
- `Histories::max_histories(n)` bounds a history search by count, ending by `Bound::Histories`.
- `Violation::kind`, a `ViolationKind`, says what kind of rule or property is broken, and `Violation::stats` what the
  search covered, the same on any number of threads.
- Liveness lasso violations expose a `LassoFairness` breakdown and mark the cycle boundary in formatted traces.
- `Tasks::ids` lists every task a pool ever spawned, and `Tasks::is_background` and `Tasks::is_orphaned` say what one
  is, so a tool can show the whole pool at each step.
- `llms.txt` in the published crate and on <https://klaw.kixel.me/llms.txt>: a one-page reference for coding agents, whose
  Rust blocks, like those of `README.md` and `skills/klaw/SKILL.md`, now run as doctests.
- `wasm32-unknown-unknown` is a checked target, listed on docs.rs. Without WASM threads, `.parallel()` runs on one
  thread and `.threads(n)` panics at once for more, rather than when a level grows wide enough to spread.
- `Trace`, `TraceStep`, and `WalkError` have the expected comparison and cloning traits, `Walk::as_trace` borrows a
  walk's path, and result errors expose accessors for their payloads and search statistics.

### Changed

- **Breaking:** every `.cover*()` goal, on `Checker` and `Histories`, must be `Sync`, as a `Property` already must, even on
  one thread. A goal that captures a `Cell` or `RefCell` takes an atomic or a `Mutex` instead; the machine need not be
  `Sync`. In return `Checker`'s `.cover*()` and `.parallel()` or `.threads(n)` go in any order, where goals before
  threads panicked.
- **Breaking:** `history::Threaded<H>` is gone. `Histories::parallel` and `threads` return `Histories<'a, H, D, Parallel>`,
  by a new `S` parameter that defaults to `Full`, so the depth, `audit`, and `max_histories` may be set before or after
  them.
- **Breaking:** coverage goals and `Property` constructors accept both string literals and owned names such as `format!("peer-{i}")`.
  `Witness::name`, `Reached::name`, entries in `Uncovered::missing`, and `Violation::rule` are now `Cow<'static, str>`.
  Match on `violation.rule.as_ref()` or use `Error::rule()`, which borrows the name from the error. `Reached` remains
  `Clone` and loses `Copy`. Machine and history rules still return static strings.
- The README opens with a runnable model and its counterexample, and compares klaw with other tools. The crate docs are
  split into sections, and say which types are only builder markers and how the two `Report` types differ.
- `Checker::audit` and `audit_limit` say how two states sharing a `canonical` or `quotient` key differ, such as by which
  goal, property, or step and its fairness, rather than dumping what they compared. Where the model answers differently
  when asked again they say that it is not deterministic and show both answers, and a hash collision says whether a state
  or its key hashes too little.
- A panicking goal or property is named, and told apart from `fairness`, without an audit too.
- `Walk` panics again naming the callback and events where the machine panicked, as a `Checker` does.
- `Uncovered` displays its main counts and the goals reached, rather than the `Debug` of its `Stats`.
- The panic where `Machine::step` refuses an event after acting on it says how to refuse one.

### Fixed

- `Checker::audit` and `audit_limit` panic where a `canonical` or `quotient` key tells equal states apart, however each is
  reached. They caught it only on a step from a state back into an equal one.
- Parallel `Checker::live` and `Checker::properties` now propagate a panic while checking whether a step stutters
  even when replaying the step on one thread succeeds.

## [0.7.0] - 2026-12-25

One breaking release that makes the sound choice the default: states match exactly, a history says what its depth
means, and a coverage goal costs no second search.

### Migrating from 0.6.0

**`Machine` and `Explore` are one trait.** Move `events`, `transition` and `quiet` into `impl Machine`, and delete
`impl Explore` and `type Output`. `step` takes `&self` and acts through a `Step`: refuse before touching it, change
`cx.mutate()`, and emit outputs with `cx.emit`.

```rust
// 0.6
fn step(&mut self, event: Event, out: &mut Vec<Output>) -> Result<(), Disabled> {
    if self.closed {
        return Err(Disabled);
    }
    self.sent += 1;
    out.push(Output::Send(event));
    Ok(())
}

// 0.7
fn step(&self, event: Event, cx: &mut Step<'_, Self>) -> Result<(), Disabled> {
    if self.closed {
        return Err(Disabled);
    }
    cx.mutate().sent += 1;
    cx.emit(|| Output::Send(event));
    Ok(())
}
```

- `transition(event, next, out)` loses `out`. Check a rule about an output where `step` computes it, with
  `cx.require(holds, "Rule")`.
- Replayed outputs are `Debug` strings, and the `Step` that `Replay::steps` returned is now `TraceStep`.
- Only klaw makes a `Step`. A test that called `step` directly walks a fixed schedule with
  `klaw::walk(init).run(events)?`, which checks every rule and reports a refusal, or calls an inherent method that
  `step` shares.

**States match exactly by default.** Delete `.exact()`. Where a large model runs out of memory, add `.fingerprint()` for
the 128-bit hashes 0.6 used, which need `Hash` to cover every field `Eq` compares.

**`.cover()` runs in the one search, and `check` returns a `Report`.**

| 0.6 | 0.7 |
| :--- | :--- |
| `check()?.distinct` | `check()?.stats.distinct` |
| `Coverage` | `Report`, whose `witness(name)` replays only when read |
| `cover(name, \|state, quiet\| ...)` | `cover(name, \|state\| ...)` or `cover_quiet(name, \|state\| ...)` |
| `find(\|state, quiet\| ...)` | `find(\|state\| ...)` or `find_quiet(\|state\| ...)` |
| a ghost field recording that a step happened | `cover_step(name, \|before, event, after\| ...)` or `find_step(...)` |

On one thread goals may borrow anything, such as a `Cell`. For several threads, call `.parallel()` or `.threads(n)`
before `.cover()`, whose goals must then be `Sync`.

`Checker` and `Histories` now take the lifetime of what their goals borrow. A function returning a `Checker<M>` or
`Histories<H>` returns `Checker<'static, M>` or `Histories<'static, H>` where its goals borrow nothing, and names the
argument's lifetime where they borrow one, as in `fn search<'a>(target: &'a u8) -> Checker<'a, M>`.

**`Fair::fairness` pushes promises, and `Fair::strong` is gone.** A step may promise several classes, and may read the
state it leads to.

```rust
// 0.6
fn fairness(&self, event: &Event) -> Option<Class> {
    matches!(event, Event::Deliver).then_some(Class::Deliver)
}
fn strong(class: &Class) -> bool {
    matches!(class, Class::Deliver)
}

// 0.7
fn fairness(&self, event: &Event, _next: &Self, out: &mut Vec<Fairness<Class>>) {
    if matches!(event, Event::Deliver) {
        out.push(Fairness::Strong(Class::Deliver));
    }
}
```

`Property` closures may borrow, and must be `Sync`. Register a property with `.property(..)` before
calling `.live()` or `.properties()`.

**A history search says what its depth means.** Replace `history(model, depth)` with one of:

- `history(model).max_depth(depth)`, which fails with `Error::Exceeded` if any history goes on past the depth.
- `history(model).up_to(depth)`, which leaves longer histories out, as 0.6 did.

`History::replay` also takes a `&mut ReplayCx`, whose `cx.require(holds, "Rule")` names a rule broken partway through.
`find` returns `Ok(None)` where it returned `Unreached`.

**Graph and history searches share `Error<P>` and `Violation<P>`**, where `P` is a `Trace<M>` or a `Vec<Event>`. The
payloads are boxed.

| 0.6 | 0.7 |
| :--- | :--- |
| `Error<M>` | `Error<Trace<M>>` |
| `history::Error<E>` | `Error<Vec<E>>` |
| `history::Error::Broken`, `broken()`, `into_broken()` | `Error::Violation`, `violation()`, `into_violation()` |
| `violation.trace`, `broken.events` | `violation.trace()` |
| `violation.cycle` | `violation.cycle()` |

**`Tasks` catches more broken futures.** Every poll passes a fresh `Waker`, so a future that keeps an earlier one is
`orphaned()`, which also makes `is_stuck()` true. `TaskId` is opaque: keep the one `spawn` returns, and read its position
with `index()`. Polling or cancelling a task the pool never spawned panics instead of returning `Disabled`.

**`Safety` is now `Parallel`**, the type of a checker on several threads.

### Added

- `Checker::quotient`, which matches states by a key that drops what no behavior reads, under `live` and `properties` too.
- `Checker::properties`, which checks the state graph of any `Machine` without a `Fair` impl: `Property::recoverable` and
  `can_reach`, their `_within` forms, the deadlines `eventually_within` and `leads_to_within`, and the past-time rules
  `once`, `historically` and `since`. `live` takes them too.
- `klaw::walk`, which steps a machine through a fixed schedule and checks its rules.
- `live` and `properties` on several threads, after `.parallel()` or `.threads(n)`, by a `quotient` key too, with one
  thread's verdict and trace. The threads also analyze the state graph, checking several properties at once.
- `Histories::threads` and `parallel`, `find_quiet` and `cover_quiet`.
- `Checker::audit_limit`, which caps the concrete states an audit covers.
- `TaskStep`, with `Tasks::apply`, `replay`, `offer` and `offer_with_cancels`, plus `spawn_background`, `poll_spurious`,
  `orphaned`, `check_stuck` and `check_settled`.
- `Stats::quiet`, which counts the states or histories a quiet rule was checked on.
- The shortest events reaching a panic inside a model, named before its message.
- `CHANGELOG.md` and `skills/klaw/SKILL.md` in the published crate.

### Changed

- Searches keep less memory per state, and build traces and witnesses on every thread.
- States hash with AES instructions where the CPU has them, compiled inside klaw, so a dev build that optimizes only klaw
  hashes fast too.
- `check` and `live` search faster in a dev build that optimizes only klaw, as more of each step is compiled inside klaw.
- `hashbrown` is the only dependency; `siphasher` is gone.
- `live` and `audit` panic where they find equal states that `Hash` tells apart. Derive both, or make `Hash` agree with `Eq`.
- `audit` under `.canonical()` also panics where states sharing a key take or refuse different numbers of events.
- Searches on several threads use them on narrow levels too where steps are slow, timing those levels to tell.

### Fixed

- `audit` ends under `max_depth` even where infinitely many concrete states share a canonical key.

## [0.6.0] - 2026-12-16

### Added

- `klaw::tasks`, which polls and cancels real futures in a `History` with no async runtime.
- `rule`, `violation`, `into_violation`, `broken` and `into_broken` accessors on errors.

### Changed

- **Breaking:** `History::events` also takes what the history's replay observed.

## [0.5.0] - 2026-12-13

### Added

- `cover`, which requires named goals and returns their shortest witnesses.
- `audit`, which panics where a model is not deterministic, or its fingerprints or canonical keys are wrong.
- `History::quiet`, a rule for histories that no event extends.
- `Stats::refused` and `Exceeded::levels`, which show what grows a search.

### Changed

- **Breaking:** a terminal history shorter than the depth is a `"Deadlock"` unless `History::quiet` accepts it.
- **Breaking:** a history `check` fails with `history::Error`, whose `Broken` variant holds the rule and its events.
- Small searches on one thread run several times faster.

## [0.4.1] - 2026-12-12

### Added

- `klaw::history`, which checks every event history up to a depth by replaying code that cannot be cloned or hashed.
- `Display` and `std::error::Error` for the graph checker's errors.

## [0.4.0] - 2026-12-12

The first release as `klaw`, renamed from `kla`.
