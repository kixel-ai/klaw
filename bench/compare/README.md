# Comparing klaw against TLC and Stateright

This benchmark compares `klaw 0.4.0` (recorded as `kla` before the rename), `stateright 0.31.0`, and `TLC 1.7.4`.
The harness checks each run against the expected number of distinct states.
Matching counts alone cannot establish that two graphs have the same states and transitions.

## Workloads

- **SendCreditLive** (`41,622` distinct states) and **SendCreditStreams** (`296,373` distinct
  states): moq's send-credit protocol ([`SendCredit.tla`](https://github.com/moq-dev/moq/blob/b45179d39b1148cb9d3628bc73e1bed08ec2ab35/rs/moq-net/verify/credit/SendCredit.tla)
  and its direct Rust port in
  [`kixel-ai/kio`](https://github.com/kixel-ai/kio/blob/83330d603dbf330eee226e95672456e012776d57/lab/pure-machine/src/send_credit/world.rs)).
  All three tools reach the exact same state counts. Liveness checks `<>Quiet` under `WF_vars(System)`.
- **Alternating bit** (`810,000` distinct states): two independent links over lossy, heap-backed
  4-slot FIFO channels ([`../state-matching/abp.rs`](../state-matching/abp.rs)). Its state graph is
  cyclic, most offered events are refused, and its liveness property requires strong fairness
  (21 Tarjan SCC passes).
- **SendCreditStreams, 4 groups** (`10,969,374` distinct states): extends `SendCreditStreams` from
  3 to 4 groups per subscription (56 inline bytes per state, 35.2M generated transitions).

## Methodology

- Host: Linux x86-64, Intel Core Ultra 7 270K Plus (24 cores), Rust 1.98.1, OpenJDK 8u514 (via
  `nixpkgs#tlaplus` 1.7.4).
- Three sequential runs per workload and tool, rotating tool order across repeats, each sample in a
  fresh process.
- Rust binaries (`klaw` and `stateright`) run in `--release` and report in-process search time and
  Linux `VmHWM` peak RSS.
- `stateright` adapts the exact same machine via `stateright::Model` with identical
  `invariant()` and `transition()` checks, using default `checker().threads(n).spawn_bfs().join()`.
- `TLC` runs with `-deadlock -cleanup -nowarning -workers N` on both a safety-only config
  (`PROPERTIES Progress` removed) and the full liveness config; time is wall-clock process time
  (including JVM startup) and peak RSS is Linux `wait4` `ru_maxrss`.
- Raw per-run data is in [results.csv](results.csv).

## Results (medians of 3 runs)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-stateright-dark.svg">
  <img src="../../assets/charts/vs-stateright-light.svg" alt="Single-thread safety throughput and memory per state for klaw and Stateright across three models" width="100%">
</picture>

### SendCreditLive (`41,622` distinct states)

| Tool | Check | Threads | Time (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `klaw` (128-bit) | Safety | 1 | 0.020 | 2,056,220 | 4.2 MB | 107.1 |
| `klaw` (128-bit) | Safety | 8 | 0.026 | 1,621,110 | 4.6 MB | 115.3 |
| `klaw` (exact `Eq`) | Safety | 1 | 0.044 | 952,732 | 6.7 MB | 168.5 |
| `klaw` (exact `Eq`) | Safety | 8 | 0.020 | 2,065,300 | 6.3 MB | 159.0 |
| `stateright` 0.31 | Safety | 1 | 0.032 | 1,297,525 | 6.1 MB | 154.3 |
| `stateright` 0.31 | Safety | 8 | 0.008 | 5,487,409 | 6.7 MB | 168.1 |
| `TLC` 1.7.4 | Safety | 1 | 3.227 | 12,897 | 794.2 MB | 20,007.7 |
| `TLC` 1.7.4 | Safety | 8 | 1.816 | 22,923 | 803.9 MB | 20,252.9 |
| `klaw` (128-bit) | Liveness (`WF`) | 1 | 0.030 | 1,393,205 | 7.9 MB | 198.6 |
| `TLC` 1.7.4 | Liveness (`WF`) | 1 | 8.618 | 4,830 | 3,330.2 MB | 83,897.5 |
| `TLC` 1.7.4 | Liveness (`WF`) | 8 | 4.232 | 9,835 | 3,329.5 MB | 83,879.8 |

### SendCreditStreams (`296,373` distinct states)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../../assets/charts/vs-tlc-dark.svg">
  <img src="../../assets/charts/vs-tlc-light.svg" alt="Throughput and peak memory for klaw and TLC on SendCreditStreams" width="100%">
</picture>

| Tool | Check | Threads | Time (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `klaw` (128-bit) | Safety | 1 | 0.159 | 1,866,869 | 15.3 MB | 54.2 |
| `klaw` (128-bit) | Safety | 8 | 0.058 | 5,117,998 | 16.2 MB | 57.4 |
| `klaw` (exact `Eq`) | Safety | 1 | 0.320 | 926,238 | 35.9 MB | 127.1 |
| `klaw` (exact `Eq`) | Safety | 8 | 0.110 | 2,705,639 | 36.5 MB | 129.1 |
| `stateright` 0.31 | Safety | 1 | 0.266 | 1,115,279 | 29.2 MB | 103.3 |
| `stateright` 0.31 | Safety | 8 | 0.060 | 4,908,544 | 31.4 MB | 111.2 |
| `TLC` 1.7.4 | Safety | 1 | 16.293 | 18,190 | 3,420.9 MB | 12,103.3 |
| `TLC` 1.7.4 | Safety | 8 | 5.254 | 56,412 | 3,491.6 MB | 12,353.4 |
| `klaw` (128-bit) | Liveness (`WF`) | 1 | 0.285 | 1,041,480 | 44.1 MB | 156.2 |
| `TLC` 1.7.4 | Liveness (`WF`) | 1 | 63.018 | 4,703 | 5,484.6 MB | 19,404.7 |
| `TLC` 1.7.4 | Liveness (`WF`) | 8 | 16.861 | 17,577 | 5,598.1 MB | 19,806.4 |

### Alternating bit (`810,000` distinct states, cyclic, heap-backed channels)

| Tool | Check | Threads | Time (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `klaw` (128-bit) | Safety | 1 | 1.158 | 699,379 | 29.4 MB | 38.1 |
| `klaw` (128-bit) | Safety | 8 | 0.371 | 2,183,459 | 35.8 MB | 46.3 |
| `klaw` (exact `Eq`) | Safety | 1 | 2.456 | 329,844 | 205.1 MB | 265.5 |
| `klaw` (exact `Eq`) | Safety | 8 | 0.835 | 970,519 | 204.1 MB | 264.2 |
| `stateright` 0.31 | Safety | 1 | 2.741 | 295,472 | 64.8 MB | 83.9 |
| `stateright` 0.31 | Safety | 8 | 0.475 | 1,704,043 | 79.2 MB | 102.5 |
| `klaw` (128-bit) | Liveness (`SF`) | 1 | 1.581 | 512,279 | 171.0 MB | 221.4 |

### SendCreditStreams, 4 groups (`10,969,374` distinct states)

| Tool | Check | Threads | Time (s) | States/s | Peak RSS | Bytes/state |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `klaw` (128-bit) | Safety | 1 | 9.629 | 1,139,156 | 408.3 MB | 39.0 |
| `klaw` (128-bit) | Safety | 8 | 3.129 | 3,505,231 | 469.6 MB | 44.9 |
| `klaw` (exact `Eq`) | Safety | 1 | 16.614 | 660,255 | 1,062.2 MB | 101.5 |
| `klaw` (exact `Eq`) | Safety | 8 | 3.443 | 3,186,262 | 1,186.3 MB | 113.4 |
| `stateright` 0.31 | Safety | 1 | 15.822 | 693,289 | 923.7 MB | 88.3 |
| `stateright` 0.31 | Safety | 8 | 2.435 | 4,505,711 | 931.0 MB | 89.0 |
| `klaw` (128-bit) | Liveness (`WF`) | 1 | 13.628 | 804,942 | 1,476.2 MB | 141.1 |

## Reproduce

From the repository root on Linux:

```sh
nix develop --command nix shell nixpkgs#tlaplus --command quest gate python3 bench/compare/run.py --runs 3
```

Pass `--skip-tlc` to run only `klaw` and `stateright`, or `--case <name>` to run a single workload.
