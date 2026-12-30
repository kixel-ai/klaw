# Comparing klaw against TLC and Stateright

This benchmark compares [klaw 0.10.0](https://github.com/kixel-ai/klaw/tree/v0.10.0),
`stateright 0.31.0`, and `TLC 1.7.4`.
The harness checks each run against the expected number of distinct states.
Matching counts alone cannot establish that two graphs have the same states and transitions.

## Workloads

- **SendCreditLive** (`41,622` distinct states) and **SendCreditStreams** (`296,373` distinct
  states): moq's send-credit protocol, in [`SendCredit.tla`](models/SendCredit.tla) for TLC and in
  its direct Rust port, [`send_credit/world.rs`](models/send_credit/world.rs), for the others.
  All three tools reach the exact same state counts. Safety includes the spec's `Progress`, an action
  property that every step raises a measure. Liveness adds `<>Quiet` under `WF_vars(System)`.
- **SendCreditStreams, 4 groups** (`10,969,374` distinct states): extends `SendCreditStreams` from
  3 to 4 groups per subscription (56 inline bytes per state, 35.2M generated transitions).
- **Alternating bit** (`810,000` distinct states): two independent links over lossy, heap-backed
  4-slot FIFO channels ([`models/abp.rs`](models/abp.rs)). Its state graph is
  cyclic, most offered events are refused, and its liveness property requires strong fairness.
  The first Tarjan pass finds 20 components that starve a strongly fair class. Removing states
  that enable a starved class empties 16 components and leaves four for another pass each.
- **Async semaphore** (`985` histories): three real `async` tasks contend on a one-permit
  semaphore, one of which may be cancelled at any await ([`async_sem.rs`](models/async_sem.rs)).
  `klaw::history` replays every schedule of polls and cancellations through `klaw::Tasks`. Neither
  other tool polls futures, so it has nothing to compare against.

The models are vendored in [`models/`](models), so a run downloads nothing but crates and TLC:

| Files | From | Changes |
| --- | --- | --- |
| `SendCredit.tla`, its `*.cfg` | [`moq-dev/moq` at `b45179d`](https://github.com/moq-dev/moq/tree/b45179d39b1148cb9d3628bc73e1bed08ec2ab35/rs/moq-net/verify/credit) | None |
| `send_credit.rs`, `send_credit/` | [`kixel-ai/kio` at `83330d6`](https://github.com/kixel-ai/kio/tree/83330d603dbf330eee226e95672456e012776d57/lab/pure-machine/src) | Ported to klaw |

[`SendCreditQuiets.tla`](models/SendCreditQuiets.tla) is this benchmark's own. The spec argues that
every behavior ends quiet through `Progress`, so none of its configs has TLC check liveness. The module
adds the property and expresses fairness through the spec's hand-written `Enabled`. This avoids
having TLC compute `ENABLED System` by trying every step.

Both repositories are licensed under MIT or Apache-2.0, as klaw is. The port keeps every rule and
state. A session's step now returns the next session, and the world asks klaw for a copy to change
only once an action is enabled, so a refused one clones no world. It also gained the fairness and
liveness property the harness used to declare, and lost its Kani attributes and the replay helper
nothing here uses. The tests in `just ci` check all four TLA+ configs' state counts and three
injected regressions that must each break a rule.

## Methodology

- Host: Linux x86-64, Intel Core Ultra 7 270K Plus (24 cores), Rust 1.101.0, OpenJDK 8u514 (via
  `nixpkgs#tlaplus` 1.7.4). Other work shared the host. Treat overlapping timing ranges as inconclusive.
- Five runs per workload and tool, rotating tool order across repeats, each sample in a fresh
  process. The [scaling runs](scaling.csv) alternate exact and fingerprint matching at each thread count.
- **Search** time is what each tool reports. `klaw` and `stateright` time the search alone. TLC's
  `Finished in` leaves out JVM startup and shutdown but includes parsing the spec. States/s divides
  the distinct state count by search time.
- **Process** time is the wall clock around the whole process, JVM startup included.
- **Matching** is how a tool tells states apart. Exact `Eq` cannot merge two different states. A
  hash can, more likely the narrower it is and the more states there are.
- Peak RSS is Linux `VmHWM` for the Rust binaries, built with `--release`, and `wait4` `ru_maxrss`
  for TLC. TLC ran with the JVM's default heap limit, which bounds how much it takes.
- `stateright` adapts the exact same machine via `stateright::Model` with identical
  `invariant()` and `transition()` checks, using default `checker().threads(n).spawn_bfs().join()`.
  klaw also checks the model's `quiet()` rules in each state with no enabled event, as TLC does in
  its invariants.
- `TLC` runs with `-deadlock -cleanup -nowarning -tool -workers N`, on the spec's own configs for
  safety and with `Quiets` added for liveness. The harness fails if TLC checks a temporal property in
  the first or none in the second. `-tool` reports its time in milliseconds rather than whole seconds.
- klaw's `live` checks the safety rules too, as TLC's liveness runs do. klaw uses a single parallel
  search pass to record the graph on eight threads. The 128-bit runs use the plain fingerprint table
  with `.assume_sound()`, so they exclude audit costs.
- Raw per-run data is in [results.csv](results.csv).

## Results

Each column shows the median of five runs. Search times also show the minimum and maximum.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-stateright-dark.svg">
  <img src="../../assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state of klaw's exact and 128-bit matching and Stateright on three models" width="100%">
</picture>

### SendCreditLive (`41,622` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 0.0213 (0.0203–0.023) | 0.0239 | 1,952,812 | 8.6 MiB | 217.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.00704 (0.00611–0.00797) | 0.00811 | 5,911,625 | 10.0 MiB | 251.8 |
| `klaw` | 128-bit | Safety | 1 | 0.0166 (0.0165–0.017) | 0.0175 | 2,503,335 | 4.9 MiB | 124.3 |
| `klaw` | 128-bit | Safety | 8 | 0.00456 (0.00378–0.00475) | 0.00527 | 9,136,869 | 6.9 MiB | 173.8 |
| `stateright 0.31` | 64-bit | Safety | 1 | 0.0251 (0.0248–0.0257) | 0.0259 | 1,660,517 | 6.9 MiB | 174.4 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.00701 (0.00699–0.00735) | 0.00806 | 5,937,685 | 7.4 MiB | 186.2 |
| `TLC 1.7.4` | 64-bit | Safety | 1 | 6.42 (6.15–6.84) | 6.94 | 6,478 | 2.37 GiB | 61192.0 |
| `TLC 1.7.4` | 64-bit | Safety | 8 | 1.73 (1.67–1.95) | 2.19 | 24,004 | 2.35 GiB | 60525.8 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.0244 (0.024–0.025) | 0.0251 | 1,703,293 | 7.9 MiB | 198.0 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.0127 (0.0119–0.0133) | 0.0133 | 3,279,805 | 12.6 MiB | 318.6 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.0222 (0.0218–0.0227) | 0.0232 | 1,875,535 | 5.8 MiB | 146.9 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.0104 (0.0102–0.0111) | 0.0114 | 3,996,096 | 9.8 MiB | 247.7 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 1 | 7.26 (7.06–7.58) | 7.75 | 5,735 | 2.39 GiB | 61550.7 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 8 | 1.84 (1.77–2.4) | 2.33 | 22,633 | 2.37 GiB | 61051.1 |

### SendCreditStreams (`296,373` distinct states)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-tlc-dark.svg">
  <img src="../../assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw's exact and 128-bit matching and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 0.152 (0.146–0.155) | 0.154 | 1,950,818 | 32.1 MiB | 113.4 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.039 (0.0355–0.0428) | 0.0403 | 7,599,764 | 36.8 MiB | 130.1 |
| `klaw` | 128-bit | Safety | 1 | 0.134 (0.128–0.139) | 0.135 | 2,206,120 | 16.0 MiB | 56.6 |
| `klaw` | 128-bit | Safety | 8 | 0.0309 (0.0257–0.032) | 0.0325 | 9,592,959 | 20.4 MiB | 72.3 |
| `stateright 0.31` | 64-bit | Safety | 1 | 0.214 (0.207–0.224) | 0.218 | 1,384,203 | 30.4 MiB | 107.4 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.0461 (0.0449–0.0524) | 0.0482 | 6,426,973 | 33.2 MiB | 117.4 |
| `TLC 1.7.4` | 64-bit | Safety | 1 | 48.8 (47–51.5) | 49.3 | 6,076 | 2.68 GiB | 9706.6 |
| `TLC 1.7.4` | 64-bit | Safety | 8 | 8.06 (8.02–9.77) | 8.57 | 36,771 | 2.79 GiB | 10121.6 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.184 (0.178–0.188) | 0.185 | 1,610,984 | 34.1 MiB | 120.7 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.0822 (0.0754–0.0849) | 0.0854 | 3,607,505 | 53.2 MiB | 188.3 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.167 (0.166–0.177) | 0.169 | 1,769,444 | 20.8 MiB | 73.7 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.0703 (0.0638–0.0714) | 0.0736 | 4,218,337 | 38.3 MiB | 135.6 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 1 | 58.4 (55.6–63.3) | 58.9 | 5,072 | 2.75 GiB | 9976.7 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 8 | 10.2 (10.1–11.9) | 10.7 | 29,005 | 2.78 GiB | 10079.2 |


### SendCreditStreams, 4 groups (`10,969,374` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 10.5 (9.05–10.9) | 10.5 | 1,041,678 | 859.1 MiB | 82.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 1.3 (1.21–1.4) | 1.3 | 8,416,660 | 970.2 MiB | 92.7 |
| `klaw` | 128-bit | Safety | 1 | 7.73 (6.41–8.49) | 7.73 | 1,419,532 | 412.1 MiB | 39.4 |
| `klaw` | 128-bit | Safety | 8 | 0.896 (0.83–0.915) | 0.9 | 12,247,061 | 515.6 MiB | 49.3 |
| `stateright 0.31` | 64-bit | Safety | 1 | 12.1 (10.5–12.5) | 12.1 | 905,570 | 925.4 MiB | 88.5 |
| `stateright 0.31` | 64-bit | Safety | 8 | 1.87 (1.79–2.01) | 1.9 | 5,875,917 | 930.4 MiB | 88.9 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 12.3 (9.65–12.5) | 12.3 | 892,047 | 1.10 GiB | 107.2 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 2.76 (2.57–3.17) | 2.76 | 3,979,866 | 1.56 GiB | 152.5 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 11.4 (9.4–11.9) | 11.4 | 959,518 | 632.8 MiB | 60.5 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 2.22 (2.04–2.33) | 2.23 | 4,930,641 | 932.8 MiB | 89.2 |

### Alternating bit (`810,000` distinct states, cyclic, heap-backed channels)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 1.82 (1.74–1.88) | 1.83 | 445,342 | 191.9 MiB | 248.4 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.537 (0.508–0.675) | 0.543 | 1,508,401 | 200.5 MiB | 259.5 |
| `klaw` | 128-bit | Safety | 1 | 1.13 (1.09–1.23) | 1.13 | 719,275 | 29.5 MiB | 38.1 |
| `klaw` | 128-bit | Safety | 8 | 0.241 (0.239–0.259) | 0.243 | 3,357,414 | 39.2 MiB | 50.8 |
| `stateright 0.31` | 64-bit | Safety | 1 | 2.31 (2.2–2.37) | 2.32 | 349,957 | 65.1 MiB | 84.2 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.437 (0.428–0.452) | 0.442 | 1,854,241 | 84.1 MiB | 108.9 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 1 | 1.8 (1.7–1.91) | 1.8 | 450,361 | 256.0 MiB | 331.4 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 8 | 0.8 (0.778–0.825) | 0.811 | 1,012,462 | 339.4 MiB | 439.4 |
| `klaw` | 128-bit | Liveness (`SF`) | 1 | 1.44 (1.35–1.47) | 1.45 | 560,602 | 92.8 MiB | 120.2 |
| `klaw` | 128-bit | Liveness (`SF`) | 8 | 0.489 (0.478–0.606) | 0.491 | 1,656,913 | 121.1 MiB | 156.8 |

### Scaling the four-group safety check

The [scaling runs](scaling.csv) use the parallel search even on one thread. Exact matching took
11.91 s (11.75–11.96 s) on one thread and 1.61 s (1.44–2.17 s) on eight. Fingerprints took
9.26 s (8.79–9.76 s) and 1.05 s (0.91–1.82 s), respectively. The 8.8× ratio for fingerprints
compares medians under varying load on a shared host. It does not establish superlinear scaling.


### Async semaphore (`985` histories, of up to 9 polls and cancellations)

On one thread, klaw ran 1,000 checks in 0.672 s (0.670–0.688 s), averaging 0.672 ms per check
or 1.47 million histories a second. Peak RSS was 3.3 MiB. `results.csv` counts all 985,000 histories.

## Reproduce

From the repository root on Linux:

```sh
nix develop --command nix shell --inputs-from . nixpkgs#tlaplus --command quest gate python3 bench/compare/run.py --runs 5 > bench/compare/results.csv
nix develop --command quest gate python3 bench/compare/run.py --scaling --runs 5 > bench/compare/scaling.csv
python3 bench/charts.py
```

The first command regenerates [results.csv](results.csv) for the comparison tables (`just bench` runs `bench/compare/run.py` directly, skipping TLC if `tlc` is not on `PATH`). The second regenerates [scaling.csv](scaling.csv) for the scaling chart. Its one-thread rows use the parallel search, matching the 8-thread scaling comparison rather than the serial search in the comparison tables. `python3 bench/charts.py` draws all six charts from both files.
Pass `--skip-tlc` to run only `klaw` and `stateright`, or `--case <name>` (repeatable: `credit-live`, `credit-streams`, `credit-four`, `abp`, `async-sem`) to run specific workloads.

### Fingerprint matching ROI

`quotient-roi.csv` records the controlled five-run alternating comparison used by the visited-table
consolidation quest. It runs the quotient filter and a plain `HashTable<[u64; 2]>` in fresh processes
for the 4-group SendCreditStreams and ABP workloads, in release and dev-opt-klaw builds, with one and
eight search threads. Every run returned the expected state count. RSS is process `VmHWM` and throughput
is distinct states per search second. The five-run medians are recorded in the PR body. The quotient
filter saves less than 20% peak RSS in the eight-thread runs and is slower in every workload, so the
plain table is retained.

### Nightly regression check

Run `nix develop --command quest gate quest test --all --only bench-regress` on Linux with
Git history available. The runner builds the pinned `BASE` in [run.py](run.py) and the checkout
in release mode with the same models and toolchain. Update the pin deliberately when accepting a
new baseline or changing the model API. An incompatible baseline fails the build.

Five pairs of fresh processes alternate which revision runs first. Both must reach the expected
count. For each case and mode, peak RSS must increase in at least four of five
pairs or throughput must drop in all five to signal a sustained change in that metric.
This guards against scheduling noise on short runs. Even unchanged code on Linux arm64 gave paired
peak RSS ratios from 0.74 to 1.44 for eight-thread exact SendCreditStreams liveness.
The nightly job fails when the median checkout/baseline ratio for such a sustained change exceeds
1.15 for peak RSS or falls to 0.80 or less for throughput, targeting the slowdown seen in
[PR #209](https://github.com/kixel-ai/klaw/pull/209).
Inspect `.tmp/bench-regress/samples.csv` and `summary.json` locally or download the nightly
artifact. They include all measured cases even when a threshold fails.
