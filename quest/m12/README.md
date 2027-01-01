# m12 — Upstream-gated `site/wasm` → `snek js`, native TLC/bench, and Rust-shell retirement

## Goal

Finish retiring the remaining Rust surfaces in `kixel-ai/klaw` once their longer-horizon `kixel-ai/rattle` and `kixel-ai/snek` prerequisites land: rewrite `site/wasm/` (`klaw.kixel.me`) onto pure Rattle + `snek js` (12 `.rs` files → 0), port `tests/tlc_oracle.rs` and `bench/compare/`'s `klaw` runner onto native Rattle, and retire (or explicitly settle) the remaining thin generic Rust crates.io adapter once `mir2rs` generic-library, threading, and unwind capabilities are decided upstream.
