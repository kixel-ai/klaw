# m9 — 0.11.0 breaking architecture, anti-misuse tightening, and gated release

## Goal

Land `0.11.0` breaking architecture and anti-misuse improvements on `main` — always-128-bit matching (PR `#282`, which also updates `VISION.md` from exact `Eq` default to audited `Hash` coverage), unifying `Histories` onto `CanAudit`/`WeakenAudit`, forbidding silent `Refinement::map_event` overrides, and deepening reduction and `Hash`-coverage auditing — while gating only the `0.11.0` `Cargo.toml` release quest on `moq-dev/moq`'s `0.10.x` upgrade ([moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949)). Once breaking `0.11.0` changes land on `main`, `0.10.x` patch releases from `main` stop (`release.yml` enforces `cargo-semver-checks` on `main`); any emergency `0.10.2` fix would use a `v0.10.1`-based branch or lift the `0.11.0` gate.
