# One-thread visited set

A one-thread safety search starts its visited states in one hash table. At 16,384 states it moves them into the parallel pass's 1,024-shard `Seen`, then inserts without locking. Before this change, every one-thread search built that `Seen` up front. Building and dropping its locked shards cost more than a tiny search itself, and tripled the time of the differential oracle test, which runs about 250,000 searches over graphs of at most three nodes. Large searches still grow one shard at a time, which [cut one-thread peak memory by 21% / 26%](../state-matching/README.md#parallel-safety-search) at 11 million states.

`quest gate python3 bench/visited/run.py [--base REF]` (POSIX only) checks out `REF` (default `origin/main`) under `.tmp/visited/` and alternates the two trees. It times the debug oracle test through nextest, summing its shards run one at a time, and the release probes in [probe.rs](probe.rs), each probe reporting its fastest of 10 searches.

## Results

These results compare base 75ba752 with this change, using 5 alternating trials on macOS arm64 (a shared host) with Rust 1.100. Each row gives the median and range. Peak RSS is the largest seen over the trials.

| Case | Base | Head | Peak RSS MiB (base / head) |
| --- | ---: | ---: | ---: |
| `oracle::safety_verdicts_match_tiny_graphs` (debug) | 9.270 s (8.685-11.420) | 2.761 s (2.673-3.384) | - |
| 20,000 searches of 8 states | 61.8 ms (56.5-72.2) | 6.4 ms (6.2-8.1) | 2.5 / 2.3 |
| 1,000,000 states, fingerprint | 64.9 ms (56.0-93.4) | 62.6 ms (60.8-91.3) | 166.3 / 140.2 |
| 1,000,000 states, exact | 74.7 ms (69.5-126.7) | 75.8 ms (73.9-117.1) | 45.2 / 46.3 |
| 512,000 states, fingerprint | 31.4 ms (27.4-53.4) | 32.2 ms (29.6-37.4) | 45.0 / 47.8 |
| 512,000 states, exact | 36.4 ms (34.1-59.2) | 38.9 ms (36.8-51.1) | 23.7 / 25.0 |

Sampling the base oracle test showed most of its time in `Seen::default` and its drop: mutex setup and teardown, and copying the 64 KiB shard array. Large searches run the same sharded set as before, and their times overlap within the shared host's noise.

At these sizes, a single table that never moves peaked lower than the shards did. But at 11 million states the shards cut peak memory, because a growing single table holds its old and new copies at once. Keeping 1,024 lock-free shards in place of `Seen` took 5.3 s on the oracle test, and ran exact matching about 15% slower at 1,000,000 states.

The rest of the oracle test's time goes mostly to the parallel passes. Their threads split the visited set by shard, so each one still builds a sharded `Seen` for every search a second thread joins.

That was before a shard was set up only once a state reaches it, [below](#compact-shards).

## Compact shards

A shard now keeps fingerprints in [quotient filters, and exact states apart from their index](../state-matching/README.md#compact-visited-set), and is set up once a state reaches it. These results compare base a43369d, from before AES fingerprints, with that change, using 5 alternating trials on Linux arm64 (a shared host) with Rust 1.100. Peak RSS is left out below 21 MiB, which is the runner's own.

| Case | Base | Head | Peak RSS MiB (base / head) |
| --- | ---: | ---: | ---: |
| `oracle::safety_verdicts_match_tiny_graphs` (debug) | 5.499 s (4.400-9.740) | 5.356 s (4.157-7.148) | - |
| 20,000 searches of 8 states | 12.9 ms (12.9-12.9) | 12.9 ms (12.8-13.0) | - |
| 1,000,000 states, fingerprint | 168.4 ms (153.1-182.5) | 326.8 ms (321.5-347.4) | 40.6 / - |
| 1,000,000 states, exact | 170.5 ms (166.3-183.8) | 174.3 ms (171.3-194.4) | 22.6 / 32.6 |
| 512,000 states, fingerprint | 80.6 ms (75.1-87.2) | 151.1 ms (143.6-155.6) | 22.6 / - |
| 512,000 states, exact | 85.1 ms (82.2-89.3) | 89.6 ms (83.6-93.0) | - |

Tiny searches cost the same. A grid state steps in a few nanoseconds, so its fingerprint searches mostly measure the visited set, and take about twice as long in return for its memory. An exact grid state is 8 bytes, less than its 8-byte index entry and tag, so keeping the two apart costs memory there; at a hash table's average load, it saves memory once a state is over about 24 bytes.

## Downstream dev builds

A crate checking models compiles klaw's generic code itself, at its own `opt-level`, so `[profile.dev.package.klaw] opt-level = 3` alone leaves that code slow. Fingerprint matching never reads the state, so its table operations are concrete functions compiled once inside klaw, at klaw's `opt-level`. Exact matching compares states, so it stays generic.

`quest gate python3 bench/visited/dev.py [--base REF]` (POSIX only) builds [dev.rs](dev.rs), with 1 and then 8 models, at `opt-level = 0` against klaw and hashbrown at 3. It times rebuilding that crate alone, then one model's 64,000-state searches, each run reporting its fastest of 3.

These results compare base 0aab911 with the concrete operations, with siphasher, since dropped, at 3 too, using 5 alternating trials on Linux arm64 (a shared host) with Rust 1.100. Each row gives the median and range. `live` then ran without a property, which it now requires.

| Case | Base | Head |
| --- | ---: | ---: |
| `check` | 96.2 ms (96.0-96.7) | 59.7 ms (59.6-59.7) |
| `threads(2)` | 65.8 ms (65.0-69.4) | 47.1 ms (46.7-48.2) |
| `live` | 140.4 ms (139.4-141.4) | 95.7 ms (95.2-96.6) |
| Build, 1 model | 0.276 s (0.260-0.452) | 0.284 s (0.252-0.471) |
| Build, 8 models | 0.471 s (0.467-1.216) | 0.460 s (0.434-1.216) |
| Binary, 1 model | 1,716 KiB | 1,708 KiB |
| Binary, 8 models | 7,259 KiB | 7,071 KiB |

Build times overlap, so they show no change. Release searches, which `run.py` times, also overlap with the base.

Hashing a state runs in the models' crate too, as its `Hash` does. So where klaw is built with debug assertions, as an `opt-level` override leaves them, [hash.rs](../../src/hash.rs) keeps the hasher's methods out of line, and writes them once per hash rather than generically, so klaw compiles them at its own `opt-level`. A release build inlines them. Medians and ranges of 9 alternating trials on Linux arm64 (Neoverse-V3, shared), with one model and only the hash differing: SipHash is 87b4918, with siphasher at 3 too, and generic methods are its child 2ae7731:

| Case | SipHash | AES, generic methods | AES, a method per hash |
| --- | ---: | ---: | ---: |
| `check` | 61.7 ms (61.4-65.6) | 68.0 ms (67.8-69.5) | 49.2 ms (48.8-49.7) |
| `live` | 87.6 ms (86.6-89.0) | 94.4 ms (92.4-107.6) | 74.1 ms (73.4-77.1) |

Before that, only packing words and the AES rounds were out of line. Medians and ranges of 5 alternating trials on Linux x86_64 (Core Ultra 7 270K Plus, shared), one model:

| Case | SipHash (dc86df1) | AES, all inlined | AES, out of line in dev |
| --- | ---: | ---: | ---: |
| `check` | 22.3 ms (22.1-22.4) | 37.6 ms (37.4-38.1) | 26.1 ms (26.0-44.7) |
| `threads(2)` | 26.7 ms (26.2-27.8) | 45.8 ms (44.8-47.2) | 32.0 ms (31.1-32.9) |
| `live` | 33.7 ms (33.4-34.1) | 50.1 ms (49.9-50.2) | 36.5 ms (36.2-36.6) |
| `check`, 27,000 states of 37 small fields | 36.5 ms (36.3-36.7) | 65.6 ms (65.3-65.6) | 24.8 ms (24.8-24.9) |

What was left of a dev build's search outside the hash was mostly klaw's own code compiled unoptimized with the model. Now a check without goals offers its steps to nothing, a liveness search's graph is written by code compiled inside klaw, and the hash starts from a constant. rustc inlines a small function into other crates unasked, so those that must stay in klaw say `inline(never)` where debug assertions are on. Medians and ranges of 5 alternating trials on Linux aarch64 (shared), one model, against 7dded9c:

| Case | Base | Head |
| --- | ---: | ---: |
| `check` | 69.1 ms (68.9-69.3) | 39.4 ms (39.3-40.4) |
| `threads(2)` | 44.7 ms (44.5-44.7) | 35.0 ms (34.9-35.1) |
| `live` | 107.2 ms (107.1-107.6) | 51.6 ms (51.5-51.7) |

Build times overlap, and binaries are no larger. The quotient filters, already optimized inside klaw, take about a sixth of what `check` has left, the price of their memory. The rest is mostly the model's code and the search loop generic over it.

In release, the [state-matching](../state-matching/README.md) searches overlap in time. Counting instructions, `grid` takes 1% to 5% fewer, but `abp`'s `check` depends on how rustc splits the benchmark into codegen units, which decides whether its `Hash` is inlined: from 6% fewer at 8 units to 4% more at the default 16, and up to 0.6% fewer at 1.
