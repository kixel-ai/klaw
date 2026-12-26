# [S] Add weak_until and until temporal properties

## Goal

Add two fundamental temporal properties missing from `klaw`'s `Property` catalog so models stop encoding monotonic/latch/continuity obligations as ghost state fields:
1. `Property::weak_until(name, from, kept, until)` (`[](P => (Q W R))`): once `from` holds, `kept` continues to hold at that state and every subsequent state until (and unless) `until` holds (or forever if `until` never holds). Works in both `Checker::properties()` (`Graph` safety) and `Checker::live()` (`Liveness`).
2. `Property::until(name, from, kept, until)` (`[](P => (Q U R))`): once `from` holds, `kept` continues to hold until `until` holds, AND `until` must eventually hold along every fair behavior (`Liveness`, checked by `Checker::live()`).

Non-goals: nested temporal formulas or changing `Property::once` / `Property::historically` / `Property::since` semantics.

## Plan

### Friction observed in real downstream models

Models routinely check continuity and monotonicity obligations of the form *"once condition `P` becomes true, `Q` must hold until `R` happens"* — for example:
- `moq-dev/moq` `rs/moq-hls/src/export/segments/model.rs:766-768` stores a ghost `known: Vec<Known>` field in state just to assert a removed segment never reappears (`RemovedStaysUnlisted`).
- `moq-dev/moq` `rs/kixel-net/src/route/tests/multicast_search.rs:94, 294-301` maintains a ghost `ended` set in state solely to assert a terminated stream never revives (`NoRevival`).
- Downstream production lease, webhook, topology-drain, and claim models repeatedly encode drain-latch continuity, non-regressing counters while active, serving continuity across handoffs, and refusal persistence until state change either via ghost state latches or ad-hoc post-hoc trace walks.

Existing past-time operators in `src/liveness/past.rs:13-41` (`Once`, `Historically`, `Since`) cannot express `[](P => Q W R)`:
- `Property::since(name, q, r, p)` requires `R` to have held *before* `P`, which fails at the initial state `s == 0` whenever `!R(s0)` even if `P` has never held.
- Encoding `Q W R` with ghost state inflates the state graph and forces models to pollute `Eq`/`Hash` or hand-maintain projection keys.

### Concrete design

1. **Public constructors (`src/liveness.rs:547-595`)**
   - Add `Property::weak_until<F>(name, from, kept, until) -> Property<'a, M, F>` (generic over `F` just like `once`, `historically`, `since`, so it works in both `Checker::properties()` and `Checker::live()`):
     - Exact semantics: along every path `s_0 -> s_1 -> ...`, for every index `i` with `from(s_i)`: either there exists `j >= i` such that `until(s_j)` and `kept(s_k)` for all `i <= k < j`, OR `kept(s_k)` holds for all `k >= i`.
     - Equivalently, a counterexample exists iff some reachable state `s_i` satisfies `from(s_i) && !until(s_i)` and reaches (in 0 or more steps through `!until` states) a state `s_m` satisfying `!kept(s_m) && !until(s_m)`.
     - Notice: if `until(s_i)` holds at the same state as `from(s_i)`, the obligation is discharged immediately (standard LTL weak-until semantics: `R` at `i` satisfies `Q W R` even if `!Q(s_i)`).
   - Add `Property::until(name, from, kept, until) -> Property<'a, M, Liveness>` (for `Checker::live()`):
     - Exact semantics: `from => (kept W until)` AND `from ~> until`.
     - Equivalently, it holds iff (a) `weak_until(from, kept, until)` has no finite safety counterexample AND (b) no fair behavior from a state with `from && !until` stays in `!until` forever.

2. **Zero-product search implementation (`src/liveness/past.rs:13-57`, `src/liveness/lasso.rs:14-60`, `src/liveness.rs`)**
   - Use a single consistent 3-bit per-state mark encoding for both `weak_until` and `until`: bit 0 = `from`, bit 1 = `until`, bit 2 = `kept`.
   - Implement `weak_until` in `src/liveness/past.rs` (or a sibling helper) using `Stems::search` with zero product-graph expansion:
     - `starts = { s | (mark(s) & 0b011) == 0b001 }` (`from && !until`)
     - `stays  = { s | (mark(s) & 0b010) == 0 }` (`!until`)
     - `ends   = { s | (mark(s) & 0b110) == 0 }` (`!kept && !until`)
     - Fast-path check: if no state satisfies `ends`, return `None` immediately.
     - Note `s` where `from(s) && !kept(s) && !until(s)` is both a start and an end, returning the shortest path from `init` to `s` (0-hop extension after `s`).
   - For `Property::until`, add a dedicated `Form::Until` in `src/liveness/lasso.rs:14` (do **not** reuse `Form::LeadsTo`'s `mark == 1` check, which would fail whenever bit 2 `kept` is set!):
     - Safety check: run the `weak_until` search above.
     - Liveness check (`Form::Until`): `starts = { s | (mark(s) & 0b011) == 0b001 }` (`from && !until`) and `stays = { s | (mark(s) & 0b010) == 0 }` (`!until`), using the fair-component lasso search (and respecting any liveness assumptions if combined with conditional assumptions).
     - Report the finite `weak_until` safety failure before any liveness lasso failure (matching `klaw`'s safety-before-liveness precedence). When assumptions are attached, first require the bad endpoint to reach an assumption-filtered fair component, using the same fair-component search as the liveness branch. A finite safety failure with no fair continuation satisfying every attached assumption is outside the assumed behaviors and must not be reported.
     - Add `ViolationKind::Until` (`#[non_exhaustive]` in `src/error.rs:34`, updating `KINDS` and `kind_str` in `crates/klaw-trace/src/export.rs:535,549`, `KINDS` in `crates/klaw-trace/assets/viewer.js:415`, and the kind table in `crates/klaw-trace/README.md:66`) for `Property::weak_until` and the safety failure branch of `Property::until`.
   - Ensure full support across `Checker::properties()`, `Checker::live()`, `.parallel()`, `.quotient()`, `.fingerprint()`, and `Checker::audit()` (`src/audit.rs:160-200`).

### Verification

- Add unit and integration tests in `tests/liveness.rs` and `tests/quotient.rs`:
  - Boundary cases: `from && until && !kept` at the same state passes; `from && !kept && !until` fails at the shortest path to that state; `from` never holds passes; `from` followed by `kept` forever without `until` passes `weak_until` and fails `until` with a fair lasso (specifically testing `mark == 0b101`, i.e., `from && kept && !until`!); `from` -> `until` -> `!kept` passes both (`until` discharges the obligation); second trigger of `from` after `until` re-arms the obligation and catches a subsequent `!kept`.
  - Differential test against a brute-force explicit-path / product-graph oracle on random graphs (including cycles and weak/strong fairness) verifying exact agreement on both pass/fail and minimal counterexample validity.
  - Differential test in `tests/tlc_oracle.rs` comparing `klaw` against TLC on `[](P => (Q W R))` and `[](P => (Q U R))`.
  - Replay every returned counterexample trace/lasso against the machine and verify exact parity between single-threaded, `.parallel()`, and `.quotient()`.
  - Add `klaw-trace` tests covering `ViolationKind::Until` export, validation, `Summary`, `format_diff`, and `render_html` (`viewer.js` `KINDS["until"]`).

### Settled decisions

- Decided 2026-12-26 (afk, `/quest-afk`): ✅ When `Property::until` is violated by both an assumption-admissible finite `weak_until` safety failure (`!kept` before `until`) and a fair lasso staying in `!until` forever, report the finite `weak_until` failure first — matches `klaw`'s safety-before-liveness precedence and gives the shortest finite trace where `kept` actually broke. With assumptions attached, a safety endpoint must first reach a fair component satisfying every assumption, so a fault-only prefix with no admissible continuation is ignored (rejected: comparing stem lengths or reporting an inadmissible finite prefix).
- Decided 2026-12-26 (afk, `/quest-afk`): ✅ Add `ViolationKind::Until` (`#[non_exhaustive]` in `src/error.rs:34`, updating `klaw-trace` `KINDS`/`kind_str`/`viewer.js`/`README.md`) for `Property::weak_until` and the safety failure branch of `Property::until` — keeps `ViolationKind::Past` truthful to past-time properties (rejected: reusing `ViolationKind::Past`).

## Related

- [Add eventual-stability and recurrence assumptions to liveness properties](/quest/m2/conditional-liveness-assumptions.md) - lets `Property::until` be conditioned on eventual-stability or recurrence assumptions
