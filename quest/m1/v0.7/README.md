# [S] Document, polish, and release klaw 0.7.0

## Goal

Ship `klaw 0.7.0` as one cohesive breaking release uniting the simplified, sound-by-default API (`Machine` + `Step`, exact-by-default + `.quotient()`, 1-pass lazy `Report` + `cover_step`, `Fairness<C>` + liveness auditing, compile-time `History` depth policies + `&mut ReplayCx`, hardened `Tasks`, and boxed unified `Error`/`Violation`), update all crate docs, examples, `README.md`, `skills/klaw/SKILL.md`, and `site/`, publish to crates.io, and file downstream migration issues.

Non-goals: migrating downstream repositories inside this PR; adding new graph property operators (tracked in `m2/graph-properties`).

## Plan

Once every child quest in `/quest/m1/v0.7/` has landed:

1. **Cohesion pass & docs**:
   - Audit the full `0.7.0` public surface (`src/lib.rs` re-exports, docstrings, doctests, `examples/history.rs`, `examples/async_tasks.rs`, `bench/` harnesses) for naming consistency, single-line docstrings on every export, and zero stale references to removed types (`Explore`, `Output`, `Goals`, `StateGoals`, `HistoryGoals`, `Fair::strong`, `history::Broken`, `history::Error`).
   - Update `README.md`, `skills/klaw/SKILL.md`, and `site/index.html` to reflect the `0.7.0` API (unified `Machine`, exact-by-default + `.fingerprint()`, `.quotient()`, 1-pass `.cover()`/`.cover_step()`, `Fairness<C>`, `history(model).max_depth(d)`/`.up_to(d)`, and `Tasks` orphaned-waker checks).
   - Verify `just ci` passes cleanly (including `cargo test --doc`, examples, clippy, and `just site`).
2. **Release `0.7.0`**:
   - Bump `version = "0.7.0"` in `Cargo.toml` and update `Cargo.lock` (merging to `main` triggers automated OIDC publish via `.github/workflows/release.yml`).
3. **Downstream migration follow-ups**:
   - File migration issues (after checking for existing ones) in `moq-dev/moq` (noting `moq#13553` can replace its `RefCell`-in-`canonical` hacks in `stale_model.rs`, `copies.rs`, and `relay_model.rs` with 1-pass `.cover()`/`.cover_step()`, and `test-env/src/schedule.rs` can move to `klaw::history(...).max_depth(...)`), `moq-dev/kodecs`, `kixel-ai/moq.pro`, and `kixel-ai/rattle2`.

Public API: finalizes `0.7.0` release. Wire: none.

## Related

- [Add animated "How it works" section to klaw.kixel.me](/quest/m1/site-how-it-works.md) - align site code snippets (including removing `.exact()` once exact is default) with the `0.7.0` API if landed first
