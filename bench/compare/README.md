# Comparing klaw against TLC and Stateright

This benchmark measures klaw at commit [0496f9457a9b4fa1eb22375ac6869744c4c4a71b](https://github.com/kixel-ai/klaw/commit/0496f9457a9b4fa1eb22375ac6869744c4c4a71b) and compares it with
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
- **SendCreditStreams, 5 groups live** (`credit-five-live`, `130,416,327` distinct states, opt-in via
  `--scale` or `--case credit-five-live`): extends `SendCreditStreams` to 5 groups per subscription
  with group 5 live on each (64 inline bytes per state, 436.6M generated transitions, depth 33).
  Excluded from default runs and nightly `bench-regress` so nightly stays fast.
- **Alternating bit** (`810,000` distinct states): two independent links over lossy, heap-backed
  4-slot FIFO channels ([`models/abp.rs`](models/abp.rs)). Its state graph is
  cyclic, most offered events are refused, and its liveness property requires strong fairness.
  The first Tarjan pass finds 20 components that starve a strongly fair class. Removing states
  that enable a starved class empties 16 components and leaves four for another pass each.
- **Async semaphore** (`985` histories): three real `async` tasks contend on a one-permit
  semaphore, one of which may be cancelled at any await ([`async_sem.rs`](models/async_sem.rs)).
  `klaw::history` replays every schedule of polls and cancellations through `klaw::Tasks`. Neither
  other tool polls futures, so it has nothing to compare against.
- **Keyed async semaphore** ([`async_sem/keyed.rs`](models/async_sem/keyed.rs)): the same semaphore
  through `History`'s `.key()`, for the nightly check below rather than the tables. `async-sem-keyed`
  keys those `985` histories by their own steps, so none merge. It is slower than `async-sem` by more
  than its keys, as it also records each step and a keyed search settles no history early.
  `async-sem-merged` runs five tasks and keys them by where each future stopped, so
  the empty history and `35,420` steps reach `13,096` keys. Both skip the audit, which the models' tests in
  `just ci` run instead: in full at three and four tasks, and at each merge at five.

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

[`run.py`](run.py) builds with `--locked`. [`Cargo.lock`](Cargo.lock) pins Stateright's dependencies, and klaw's
come from the root `Cargo.lock` of the revision it measures. To change Stateright's version, update `STATERIGHT`
in `run.py` and regenerate this lockfile from a crate named `klaw-compare` that depends on nothing else.

## Methodology

- Host: Linux x86-64, Intel Core Ultra 7 270K Plus (24 cores), Rust 1.101.0, OpenJDK 8u514 (via
  `nixpkgs#tlaplus` 1.7.4). Other work shared the host. Treat overlapping timing ranges as inconclusive.
- Five runs per workload and tool, rotating tool order across repeats, each sample in a fresh
  process.
- **Search** time is what each tool reports. `klaw` and `stateright` time the search alone. TLC's
  `Finished in` leaves out JVM startup and shutdown but includes parsing the spec. States/s divides
  the distinct state count by search time.
- **Process** time is the wall clock around the whole process, JVM startup included.
- **Matching** is how a tool tells states apart. A hash can merge two different states, more likely
  the narrower it is and the more states there are.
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
  search pass to record the graph on eight threads. No run audits its model.
- The measured revision also offered exact `Eq` matching. These runs chose its 128-bit matching, which klaw
  has since made its only kind.
- Raw per-run data is in [results.csv](results.csv).

## Results

Each column shows the median of five runs. Search times also show the minimum and maximum.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-stateright-dark.svg">
  <img src="../../assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state of klaw and Stateright on three models" width="100%">
</picture>

### SendCreditLive (`41,622` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | 128-bit | Safety | 1 | 0.0167 (0.0165–0.0169) | 0.0177 | 2,498,763 | 5.3 MiB | 132.6 |
| `klaw` | 128-bit | Safety | 8 | 0.00392 (0.00372–0.00533) | 0.0048 | 10,628,339 | 7.1 MiB | 178.3 |
| `stateright 0.31` | 64-bit | Safety | 1 | 0.0248 (0.0242–0.0268) | 0.0261 | 1,677,326 | 7.4 MiB | 186.5 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.00674 (0.00651–0.00691) | 0.00764 | 6,175,950 | 8.0 MiB | 200.7 |
| `TLC 1.7.4` | 64-bit | Safety | 1 | 6.48 (6.36–6.6) | 6.97 | 6,423 | 2.37 GiB | 61101.7 |
| `TLC 1.7.4` | 64-bit | Safety | 8 | 1.77 (1.74–2.17) | 2.24 | 23,568 | 2.35 GiB | 60677.6 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.0234 (0.0223–0.0246) | 0.0245 | 1,776,280 | 6.5 MiB | 164.7 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.0107 (0.0104–0.0126) | 0.0117 | 3,881,450 | 10.3 MiB | 259.5 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 1 | 7.37 (7.29–7.55) | 7.85 | 5,648 | 2.39 GiB | 61548.1 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 8 | 1.89 (1.86–1.97) | 2.36 | 22,046 | 2.38 GiB | 61322.6 |

### SendCreditStreams (`296,373` distinct states)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-tlc-dark.svg">
  <img src="../../assets/charts/vs-tlc-light.svg" alt="Search throughput and peak memory of klaw and TLC on SendCreditStreams, for safety and liveness on 1 and 8 threads" width="100%">
</picture>

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | 128-bit | Safety | 1 | 0.129 (0.126–0.13) | 0.13 | 2,298,196 | 15.8 MiB | 55.9 |
| `klaw` | 128-bit | Safety | 8 | 0.0321 (0.0285–0.0343) | 0.0347 | 9,231,982 | 20.4 MiB | 72.2 |
| `stateright 0.31` | 64-bit | Safety | 1 | 0.21 (0.209–0.222) | 0.215 | 1,408,046 | 30.2 MiB | 106.8 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.0484 (0.0444–0.0505) | 0.052 | 6,118,576 | 32.8 MiB | 116.1 |
| `TLC 1.7.4` | 64-bit | Safety | 1 | 47.3 (47.2–48.9) | 47.8 | 6,261 | 2.70 GiB | 9788.4 |
| `TLC 1.7.4` | 64-bit | Safety | 8 | 8.14 (8–8.26) | 8.64 | 36,418 | 2.77 GiB | 10043.6 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 0.177 (0.169–0.18) | 0.178 | 1,676,687 | 21.0 MiB | 74.2 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 0.0708 (0.0648–0.0724) | 0.0743 | 4,183,786 | 38.3 MiB | 135.6 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 1 | 57.5 (55.6–59.2) | 58.1 | 5,151 | 2.75 GiB | 9958.8 |
| `TLC 1.7.4` | 64-bit | Liveness (`WF`) | 8 | 10.2 (10.1–10.6) | 10.7 | 28,977 | 2.78 GiB | 10084.0 |


### SendCreditStreams, 4 groups (`10,969,374` distinct states)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | 128-bit | Safety | 1 | 7.15 (6.75–8.05) | 7.15 | 1,533,756 | 412.4 MiB | 39.4 |
| `klaw` | 128-bit | Safety | 8 | 0.869 (0.823–0.909) | 0.875 | 12,626,936 | 515.8 MiB | 49.3 |
| `stateright 0.31` | 64-bit | Safety | 1 | 11.3 (10.6–12.2) | 11.4 | 967,375 | 925.5 MiB | 88.5 |
| `stateright 0.31` | 64-bit | Safety | 8 | 1.86 (1.78–1.93) | 1.9 | 5,889,347 | 932.2 MiB | 89.1 |
| `klaw` | 128-bit | Liveness (`WF`) | 1 | 10.5 (10.2–11.4) | 10.5 | 1,039,945 | 633.4 MiB | 60.5 |
| `klaw` | 128-bit | Liveness (`WF`) | 8 | 2.06 (1.96–2.18) | 2.07 | 5,333,046 | 933.0 MiB | 89.2 |

### Alternating bit (`810,000` distinct states, cyclic, heap-backed channels)

| Tool | Matching | Check | Threads | Search (s) | Process (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `klaw` | 128-bit | Safety | 1 | 1.07 (1.05–1.1) | 1.07 | 759,230 | 29.7 MiB | 38.5 |
| `klaw` | 128-bit | Safety | 8 | 0.245 (0.233–0.254) | 0.248 | 3,310,236 | 38.7 MiB | 50.1 |
| `stateright 0.31` | 64-bit | Safety | 1 | 2.13 (2.1–2.17) | 2.14 | 379,705 | 65.1 MiB | 84.3 |
| `stateright 0.31` | 64-bit | Safety | 8 | 0.439 (0.431–0.45) | 0.442 | 1,845,506 | 80.2 MiB | 103.8 |
| `klaw` | 128-bit | Liveness (`SF`) | 1 | 1.32 (1.31–1.38) | 1.33 | 611,482 | 93.0 MiB | 120.4 |
| `klaw` | 128-bit | Liveness (`SF`) | 8 | 0.481 (0.476–0.488) | 0.486 | 1,682,804 | 120.9 MiB | 156.5 |

### Scaling the four-group safety check

The [scaling runs](scaling.csv) use the parallel search even on one thread. It took
6.98 s (6.55–8.35 s) on one thread and 0.872 s (0.860–0.912 s) on eight. The 8.0× ratio
compares medians under varying load on a shared host. It does not establish linear scaling.


### Async semaphore (`985` histories, of up to 9 polls and cancellations)

On one thread, klaw at commit 0496f9457a9b4fa1eb22375ac6869744c4c4a71b ran 1,000 checks in 0.510 s (0.506–0.512 s), averaging 0.510 ms per check
or 1.93 million histories a second. Peak RSS was 3.6 MiB. `results.csv` counts all 985,000 histories.

## Reproduce

From the repository root on Linux:

```sh
nix develop --command nix shell --inputs-from . nixpkgs#tlaplus --command quest gate python3 bench/compare/run.py --runs 5 > bench/compare/results.csv
nix develop --command quest gate python3 bench/compare/run.py --scaling --runs 5 > bench/compare/scaling.csv
python3 bench/charts.py
```

The first command regenerates [results.csv](results.csv) for the comparison tables (`just bench` runs `bench/compare/run.py` directly, skipping TLC if `tlc` is not on `PATH`). The second regenerates [scaling.csv](scaling.csv) for the scaling chart. Its one-thread rows use the parallel search, matching the 8-thread scaling comparison rather than the serial search in the comparison tables. `python3 bench/charts.py` draws all six charts from both files, and `site/benchmarks.py` draws the figures on `klaw.kixel.me` from them.
Update `COMMIT` in `bench/charts.py` to name the revision measured. `KLAW` derives its label from that commit.
Pass `--skip-tlc` to run only `klaw` and `stateright`, or `--case <name>` (repeatable: `credit-live`, `credit-streams`, `credit-four`, `abp`, `async-sem`, `async-sem-keyed`, `async-sem-merged`) to run specific workloads.

Use `--klaw-only` to skip both Stateright and TLC. Scaling, scale (`--scale`), history-only
selections, local pairs and the nightly regression check already build only klaw and its locked
dependencies. Scale runs (`--scale`, e.g. `python3 bench/compare/run.py --scale --tool klaw-check-8`)
default to 1 run and measure Linux `VmHWM` directly; check free RAM before running (100M+ states
require several GiB).

### Local pairs

Compare the working tree against the merge base of `HEAD` and `origin/main`, or name a trusted local
Git revision with `--base`. Pass `--profile dev` to match the nightly `dev` build (`CARGO_PROFILE_DEV_DEBUG=0`
with `[profile.dev.package.klaw]` at `opt-level = 3`). The runner prints the full baseline commit. For example, on Linux:

```sh
nix develop --command quest gate just bench --pair --case async-sem-keyed
nix develop --command quest gate just bench --pair --base HEAD --case credit-live --case abp --tool klaw-live-8 --runs 5
nix develop --command quest gate just bench --pair --profile dev --case credit-live --tool klaw-check-1
```

Select at least one `--case`. Each runs all its klaw tools unless `--tool` selects one supported by
every case. Each pair builds two binaries from the current checkout's models: an uninstrumented
`klaw-compare` binary for throughput and OS `VmHWM`, and a dedicated `klaw-compare-heap` binary with
a `GlobalAlloc` high-water mark (`PeakAlloc`) for peak live heap bytes on serial and smaller
workloads (`credit-live`, `credit-streams`, `async-sem*`, single-thread `abp`). Three pairs run in
alternating order by default. The output prints median working tree / baseline ratios for throughput,
Linux `VmHWM`, and `PeakAlloc` peak heap (`-` on `credit-four` and eight-thread `abp`, which stay on
uninstrumented `VmHWM`). Higher throughput and lower peak memory are better. These are diagnostics only.

Local runs cache baseline binaries in `.tmp/klaw-regress/bins/`. A hit skips source extraction and
compilation after resolving the runner lock. The key includes the commit, native toolchain and target,
profile, generated manifest and lock, runner sources, Cargo configuration and build-affecting flags
(ignoring non-codegen variables such as `CARGO_TARGET_DIR`, `CARGO_BUILD_JOBS`, `CARGO_TERM_COLOR`,
`RUST_BACKTRACE`, and `RUST_LOG`). Mutable Cargo path overrides (`paths`, `[patch.*].path`,
`[source.*].directory`, `[source.*].local-registry`, and their environment equivalents) are rejected
because their edits can change the binary without changing the lock. Every baseline must build the
current models as written. Local pairs leave the nightly artifacts alone and the nightly job bypasses
this cache.

### Nightly regression check

Run `nix develop --command quest gate quest test --all --only bench-regress` (or `just bench --regress`)
on Linux with Git history available. The runner builds the pinned `BASE` in [run.py](run.py) and the
checkout with the same models, `runner.rs`, and toolchain. Update the pin deliberately when accepting
a new baseline or changing the model API. An incompatible baseline fails the build.

The release build covers every workload. A second build runs single-threaded `credit-live` safety
with `--profile dev`, `CARGO_PROFILE_DEV_DEBUG=0` and `[profile.dev.package.klaw]` set to
`opt-level = 3`. This checks the cost of running tests when only klaw is optimized. Code that
becomes generic can move into the unoptimized model crate and slow these runs down.

Five pairs of fresh processes alternate which revision runs first. Both must reach the expected
count. Each trial runs the uninstrumented throughput pair back-to-back, then (for `PeakAlloc`-gated
cases) the `klaw-compare-heap` pair back-to-back, and fails closed if either binary reports an
unexpected peak metric tag. For each case and mode, peak memory must increase in at least four of
five pairs or throughput must drop in all five to signal a sustained change in that metric. This
guards against scheduling noise on short runs.

Serial and medium workloads (`credit-live`, `credit-streams`, `async-sem*`, `dev/credit-live`) gate
exact peak live heap bytes (`PeakAlloc`) rather than Linux `VmHWM - RssFile`. On Linux 6.2+ with
glibc 2.43+, `VmHWM - RssFile` mixed peak and exit-time counters under two noise sources: glibc's
default `brk` `MADV_HUGEPAGE` alignment on arm64 (2 MiB transparent hugepage jumps under ASLR and
fragmentation) and per-CPU RSS batching (`2 * nr_cpus` pages = 1 MiB quanta per CPU on 128-core
hosts). Measuring live heap in a dedicated `klaw-compare-heap` binary eliminates both sources while
keeping throughput runs completely uninstrumented. Large multi-worker runs (`credit-four/klaw-check-8`,
`credit-four/klaw-live-8`, `abp/klaw-live-8`) stay on full OS `VmHWM` from `klaw-compare` (with no
`RssFile` subtraction) so they keep OS-level RSS/arena/fragmentation coverage without shared-atomic
allocator overhead, and the public tables above keep full OS `VmHWM`.

The nightly job fails when the median checkout/baseline ratio for such a sustained change exceeds
1.15 for peak memory or falls to 0.80 or less for throughput, targeting the slowdown seen in
[PR #209](https://github.com/kixel-ai/klaw/pull/209). Both eight-thread `credit-four` checks
use the tighter 1.10 OS `VmHWM` limit. Every release case gates both throughput and peak memory,
including `credit-streams/klaw-check-8`; only the `dev` run gates throughput alone while still
reporting peak heap.

Inspect `.tmp/bench-regress/samples.csv` and `summary.json` locally or download the nightly
artifact. They include all measured cases even when a threshold fails. The CSV names the Cargo
`profile` and `memory_metric` (`heap` or `vmhwm`), recording both `peak_memory_bytes` (gated) and
`peak_rss_bytes` (`VmHWM`). The summary prefixes dev results with `dev/` and gives each result its
`memory_metric`, `max_memory_ratio` (`null` for diagnostic memory), `memory_ratio`, and `rss_ratio`.
