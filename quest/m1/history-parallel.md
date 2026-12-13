# [M] Revisit threaded history replay once MoQ's checks run long

## Goal

Decide again whether `klaw::history` should replay a level on several threads, once a MoQ history check is slow enough on one thread that its wall time matters inside `cargo test`. Keep a threaded path only if it beats one thread on that workload under `cargo test`'s own load, with the same verdict, history, and passing `Stats` as one thread.

## Plan

[kixel-ai/klaw#17](https://github.com/kixel-ai/klaw/pull/17) built and measured an opt-in threaded search (`Histories::threads`/`parallel`) and landed only the measurements ([On several threads](/bench/history-baseline/README.md#on-several-threads)). Start from `b71d0c017a65a26d5ba6aa552b55cdf1b3c35c00`, the last commit with the threaded code and an ancestor of the PR's final head (`git fetch origin pull/17/head`, then check out that SHA, not `FETCH_HEAD`): the per-level claim and ordered-combine code, its differential tests (forced out-of-order completion, deadlock versus child verdicts, claim boundaries), and the bench harness's threaded cases. That code predates `History::quiet`: the revived combine must check a terminal parent's quiet rule on a fresh replay, with the precedence `check` documents, instead of returning `"Deadlock"`.

What it found at MoQ `b73c6234`, fastest of five on a loaded 15-core M5 Pro:

- Eight threads halved the passing checks (spans 99.9 → 48.0 ms, gaps 26.4 → 13.9 ms) for about 3.7× the CPU, within 4–7% of the same replays split over threads without klaw.
- Two threads were slower than one (spans 106.3 ms, gaps 31.8 ms), and the millisecond-scale overlap `find` and failing `check` lost 0.4–1.1 ms on any count of threads.
- The limit is allocator contention inside MoQ's producers: each span replay allocates about 120 times, and macOS libmalloc's shared xzone free lists showed up 5–6× as often per replay on eight threads. With mimalloc the gap check ran 4.2× faster on eight threads and two threads gained, so reducing MoQ's per-replay allocations may matter more than klaw's threading.

Decided 2026-12-12 (maintainer, `/quest-run`): wait on a seconds-long MoQ `History` check, with `publisher_accounting.rs`'s sweeps as the likely first, since `rs/moq-net/src/model/`'s history-shaped checks stay at depth 3–4 and none run as a `History` model yet.

Re-measure on the deeper depths with the system allocator and with other test binaries running, against the CPU cost, before proposing any API.

## Waiting

- moq-dev/moq: a `History` check in MoQ's tests takes seconds on one thread, such as the depth-5 expiry sweeps in `rs/moq-net/tests/integration/publisher_accounting.rs` (about 10 s combined before [moq-dev/moq#11278](https://github.com/moq-dev/moq/pull/11278) split them into cold and warm halves) once they run as a `History` model instead of a `Machine`; time the cold and warm halves together under `cargo test` there.
