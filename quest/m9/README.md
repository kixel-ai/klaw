# m9 — 0.11.0 breaking anti-misuse typestate tightening

## Goal

Tighten builder typestates that require breaking public API changes — unifying `Histories` onto `CanAudit`/`WeakenAudit` and forbidding silent `Refinement::map_event` overrides at compile time — once `moq-dev/moq` merges its upgrade to `0.10.x` ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)) and the `0.10.x` breaking-API freeze lifts.
