# [XS] Export ergonomic goal type aliases for covered Checker and Histories

## Goal

Let test helpers return a configured covered `Checker` or `Histories` without spelling out `klaw::Goals<dyn Fn(...)>` or running into private type aliases.

## Plan

Dogfooding `klaw 0.6.0` on both `str0m` and `hyperium/h2` hit private goal type aliases (`StateGoals` in `src/coverage.rs` and `HistoryGoals` in `src/history.rs`) when factoring helper functions that build a `.cover(...)`-configured search.

- Export `pub type StateGoals<'a, M>` from `src/coverage.rs` (re-exported at the crate root alongside `Goals`) and `pub type HistoryGoals<'a, H>` from `src/history.rs`, with concise rustdoc explaining their use in helper return types.
- Add compile/usage tests in `src/lib.rs` and `src/history/test.rs` with helper functions returning covered `Checker<M, Full, Identity, StateGoals<'_, M>>` and `Histories<H, HistoryGoals<'_, H>>`.
