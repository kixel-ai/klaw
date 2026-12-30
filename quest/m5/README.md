# m5 — Post-0.10.0 verification hardening, performance recovery, and release automation

## Goal

Recover parallel liveness throughput and memory headroom after [PR #209](https://github.com/kixel-ai/klaw/pull/209), refresh Linux x86-64 benchmark baselines and charts, lock down mechanical safety/CI gates (`unsafe_code`, `hashbrown`-only deps, version/lockfile sync, path-scoped `eval-check` and `tlc-oracle`, Miri/TSan verification, fixed TLC quotient & `History`/`Tasks` oracles + fuzzing, deterministic allocation/RSS regression gates), and automate `klaw.kixel.me` release deployment with headless Chromium verification.
