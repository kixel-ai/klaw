# m10 — Hardware-limit scaling (100M–1B+ states, parallel liveness) and prover composition

## Goal

Close the major long-term `VISION.md` capability gaps beyond `0.11.0`: push in-RAM 128-bit safety checking to 100M+ states at ≤ 24 B/state, add opt-in out-of-core BFS and external-merge fingerprint storage to scale past single-machine RAM toward 1B+ states, eliminate parallel liveness recording/memory bottlenecks so 8-thread liveness scales cleanly without a +47% RSS spike, and add multi-initial-state inductive-invariant workflows for composing `klaw` with Lean, Verus, and Kani.