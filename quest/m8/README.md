# m8 — Non-breaking hardening, measurement root causes, and physics-limit engine scaling

## Goal

Close open site-selection (`#298`) and benchmark-RSS measurement (`#303`) root causes, and push `klaw`'s hot paths toward hardware limits in Rust ahead of `m10`/`m11` Rattle migrations — flat 1-cache-line batched 128-bit visited tables with LFB/MLP prefetching (with a go/no-go gate to retire `hashbrown` from `matching` and drop `kixel-ai/rattle#246`), 1..24-core parallel safety BFS without `O(T²)` throttling or double-frontier retention, zero-`recall::Shared` / persistent-`Crew` parallel liveness and graph analysis, and flat-arena parallel `History` + low-allocation `Tasks` — keeping `m8` non-breaking while `/quest/m9/release-0-11-0.md` gates publishing `0.11.0` on [moq-dev/moq#14949](https://github.com/moq-dev/moq/issues/14949).
