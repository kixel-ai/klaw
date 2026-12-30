# Comparing klaw against TLC and Stateright

This benchmark compares [klaw 0.9.0](https://github.com/kixel-ai/klaw/tree/v0.9.0),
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
| `klaw` | Exact `Eq` | Safety | 1 | 0.024 (0.018–0.027) | 0.025 | 1,763,573 | 9.3 MiB | 234.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.013 (0.0061–0.028) | 0.015 | 3,149,005 | 10.5 MiB | 264.7 |
| `klaw` | 128-bit | Safety | 1 | 0.017 (0.013–0.019) | 0.018 | 2,501,746 | 5.5 MiB | 137.8 |
| `klaw` | 128-bit | Safety | 8 | 0.023 (0.0038–0.038) | 0.025 | 1,794,638 | 7.9 MiB | 199.1 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 0.025 (0.023–0.066) | 0.026 | 1,661,599 | 7.2 MiB | 182.1 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.017 (0.0071–0.026) | 0.018 | 2,511,303 | 7.8 MiB | 196.9 |
| `TLC` 1.7.4 | 64-bit | Safety | 1 | 7.532 (6.585–9.721) | 8.143 | 5,526 | 2.37 GiB | 61161.8 |
| `TLC` 1.7.4 | 64-bit | Safety | 8 | 3.682 (2.255–7.025) | 4.232 | 11,304 | 2.36 GiB | 60955.1 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.030 (0.024–0.034) | 0.032 | 1,378,992 | 8.3 MiB | 210.0 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.037 (0.012–0.056) | 0.039 | 1,134,034 | 14.0 MiB | 351.9 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.022 (0.021–0.028) | 0.024 | 1,881,657 | 6.5 MiB | 162.8 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.055 (0.011–0.073) | 0.057 | 753,671 | 10.5 MiB | 265.3 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 1 | 8.722 (8.297–12.176) | 9.309 | 4,772 | 2.39 GiB | 61529.2 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 8 | 4.061 (2.329–5.944) | 4.614 | 10,249 | 2.38 GiB | 61285.4 |

### SendCreditStreams (`296,373` distinct states)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-tlc-dark.svg">
  <img src="../../assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw's exact and 128-bit matching and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 0.209 (0.166–0.341) | 0.212 | 1,417,161 | 32.3 MiB | 114.3 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.055 (0.036–0.215) | 0.056 | 5,432,852 | 36.4 MiB | 128.9 |
| `klaw` | 128-bit | Safety | 1 | 0.149 (0.141–0.235) | 0.150 | 1,989,653 | 16.1 MiB | 56.8 |
| `klaw` | 128-bit | Safety | 8 | 0.032 (0.025–0.127) | 0.033 | 9,375,954 | 21.3 MiB | 75.4 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 0.261 (0.231–0.343) | 0.264 | 1,134,914 | 30.5 MiB | 108.0 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.065 (0.046–0.149) | 0.068 | 4,538,636 | 33.0 MiB | 116.6 |
| `TLC` 1.7.4 | 64-bit | Safety | 1 | 56.872 (51.929–57.290) | 57.513 | 5,211 | 2.73 GiB | 9893.9 |
| `TLC` 1.7.4 | 64-bit | Safety | 8 | 12.475 (8.739–17.665) | 13.105 | 23,757 | 2.76 GiB | 9990.3 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 0.233 (0.198–0.264) | 0.235 | 1,269,638 | 34.4 MiB | 121.8 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 0.130 (0.081–0.429) | 0.133 | 2,277,525 | 51.3 MiB | 181.4 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.220 (0.178–0.348) | 0.223 | 1,345,177 | 21.5 MiB | 76.2 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.177 (0.072–0.303) | 0.178 | 1,676,305 | 38.5 MiB | 136.1 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 1 | 71.613 (61.694–79.221) | 72.134 | 4,138 | 2.73 GiB | 9879.9 |
| `TLC` 1.7.4 | 64-bit | Liveness (`WF`) | 8 | 18.466 (12.226–30.240) | 19.031 | 16,050 | 2.79 GiB | 10090.4 |

### SendCreditStreams, 4 groups (`10,969,374` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 10.960 (10.751–16.380) | 10.961 | 1,000,869 | 859.1 MiB | 82.1 |
| `klaw` | Exact `Eq` | Safety | 8 | 1.422 (1.301–4.906) | 1.423 | 7,715,038 | 970.3 MiB | 92.8 |
| `klaw` | 128-bit | Safety | 1 | 8.863 (8.353–10.254) | 8.864 | 1,237,651 | 412.0 MiB | 39.4 |
| `klaw` | 128-bit | Safety | 8 | 1.096 (0.953–1.424) | 1.103 | 10,006,943 | 516.3 MiB | 49.3 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 12.855 (12.514–14.726) | 12.887 | 853,308 | 925.4 MiB | 88.5 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 2.135 (1.943–3.629) | 2.178 | 5,137,687 | 931.7 MiB | 89.1 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 1 | 12.678 (12.083–13.221) | 12.679 | 865,200 | 1.09 GiB | 107.2 |
| `klaw` | Exact `Eq` | Liveness (`WF`) | 8 | 3.516 (2.675–3.584) | 3.534 | 3,119,776 | 1.39 GiB | 136.4 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 12.415 (12.077–12.739) | 12.416 | 883,592 | 632.4 MiB | 60.5 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 2.290 (2.225–2.593) | 2.294 | 4,791,071 | 934.3 MiB | 89.3 |

### Alternating bit (`810,000` distinct states, cyclic, heap-backed channels)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | Exact `Eq` | Safety | 1 | 1.925 (1.833–2.331) | 1.935 | 420,677 | 191.9 MiB | 248.4 |
| `klaw` | Exact `Eq` | Safety | 8 | 0.686 (0.588–0.851) | 0.693 | 1,180,997 | 201.5 MiB | 260.9 |
| `klaw` | 128-bit | Safety | 1 | 1.172 (1.156–1.284) | 1.174 | 691,084 | 29.6 MiB | 38.3 |
| `klaw` | 128-bit | Safety | 8 | 0.277 (0.270–0.320) | 0.278 | 2,927,983 | 39.4 MiB | 50.9 |
| `stateright` 0.31 | 64-bit | Safety | 1 | 2.467 (2.308–2.557) | 2.472 | 328,400 | 65.2 MiB | 84.4 |
| `stateright` 0.31 | 64-bit | Safety | 8 | 0.464 (0.430–0.552) | 0.468 | 1,747,462 | 79.7 MiB | 103.2 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 1 | 1.992 (1.950–2.051) | 1.998 | 406,538 | 255.9 MiB | 331.2 |
| `klaw` | Exact `Eq` | Liveness (`SF`) | 8 | 0.972 (0.916–1.246) | 0.986 | 833,757 | 280.6 MiB | 363.3 |
| `klaw` | 128-bit | Liveness (`SF`) | 1 | 1.512 (1.437–1.540) | 1.514 | 535,687 | 92.8 MiB | 120.1 |
| `klaw` | 128-bit | Liveness (`SF`) | 8 | 0.578 (0.538–0.657) | 0.581 | 1,402,226 | 121.0 MiB | 156.7 |

### Scaling the four-group safety check

The [scaling runs](scaling.csv) use the parallel search even on one thread. Exact matching took
12.79 s (12.47–14.85 s) on one thread and 2.53 s (1.52–6.99 s) on eight. Fingerprints took
9.41 s (9.08–11.81 s) and 1.01 s (0.90–3.80 s), respectively. The 9.3× ratio for fingerprints
compares medians under varying load on a shared host. It does not establish superlinear scaling.

### Async semaphore (`985` histories, of up to 9 polls and cancellations)

On one thread, klaw ran 1,000 checks in 0.505 s (0.504–0.507 s), averaging 0.505 ms per check
or 1.95 million histories a second. Peak RSS was 3.5 MiB. `results.csv` counts all 985,000 histories.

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
