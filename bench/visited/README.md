# One-thread visited set

A one-thread safety search keeps its visited states in one hash table. It used to share the parallel pass's set of 1,024 shards, each behind a lock. Building and dropping those shards cost more than a tiny search itself. It also tripled the time of the differential oracle test, which runs about 250,000 searches over graphs of at most three nodes.

`quest gate python3 bench/visited/run.py [--base REF]` checks out `REF` (default `origin/main`) under `.tmp/visited/` and alternates the two trees. It times the debug oracle test through nextest and the release probes in [probe.rs](probe.rs), each probe reporting its fastest of 10 searches.

## Results

These results compare base 75ba752 with the single table, using 5 alternating trials on macOS arm64 (a shared host) with Rust 1.100. Each row gives the median and range. Peak RSS is the largest seen over the trials.

| Case | Base | Head | Peak RSS MiB (base / head) |
| --- | ---: | ---: | ---: |
| `oracle::safety_verdicts_match_tiny_graphs` (debug) | 9.049 s (8.780-9.348) | 2.779 s (2.733-2.989) | - |
| 20,000 searches of 8 states | 55.8 ms (55.6-62.1) | 7.1 ms (6.8-7.5) | 2.5 / 2.3 |
| 1,000,000 states, fingerprint | 63.7 ms (61.0-64.9) | 55.3 ms (50.0-62.7) | 145.0 / 72.4 |
| 1,000,000 states, exact | 74.4 ms (72.7-80.1) | 66.6 ms (66.1-79.5) | 44.8 / 39.9 |
| 512,000 states, fingerprint | 30.7 ms (30.0-35.8) | 26.5 ms (25.4-28.6) | 44.9 / 41.0 |
| 512,000 states, exact | 35.7 ms (35.2-39.3) | 32.5 ms (32.0-35.9) | 23.6 / 21.7 |

Sampling the base oracle test showed most of its time in `Seen::default` and its drop: mutex setup and teardown, and copying the 64 KiB shard array. The single table does no such setup.

Large searches did not regress either. The shards each round up to a power of two, which wastes more than one table does, even counting the second copy held while it grows. A prototype that kept 1,024 shards without locks took 5.3 s on the oracle test. It also ran exact matching about 15% slower at 1,000,000 states, so it was dropped.

The rest of the oracle test's time goes mostly to the parallel passes, which still build a sharded `Seen` for every search because their threads share it.
