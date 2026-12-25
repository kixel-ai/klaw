# Replay costs on MoQ's history models

moq-net checks two models whose state is the history of calls a track accepted:
[group spans](https://github.com/moq-dev/moq/blob/b73c6234dff349a078f9e9335f558624023250a1/rs/moq-net/src/model/spans_model.rs#L118-L230)
and [proven gaps](https://github.com/moq-dev/moq/blob/b73c6234dff349a078f9e9335f558624023250a1/rs/moq-net/src/model/gaps_model.rs#L229-L339).
Each `step` replays the history plus one call through the real producers to see whether they
accept it, and each `invariant` replays the history again to check the rules. This benchmark
separates the cost of that second replay from the cost of storing and matching histories in
klaw's graph search, records what every search must find, and measures klaw's
[history search](/src/history.rs) against both. It matches nothing and replays each candidate
once here because neither model has terminal histories below the depth bound.

## Workloads

Both models run at MoQ revision `b73c6234`, with their real producers, their own depth-based
quiet rules, and the depths and options their MoQ tests check:

| Tree | Model | Histories | Searches |
| --- | --- | ---: | --- |
| `spans` | group spans, four calls, frame rules only | 10,327 | `check` passes |
| `gaps` | proven gaps, three deliveries over two keys | 1,954 | `check` passes |
| `overlap` | group spans, three calls, with the span rules today's producers break | 948 | `find` each span rule's witness; `check` stops at the first broken rule |

Each search runs in three variants, in the same event order. klaw's graph checker runs the first
two, each with its default 128-bit fingerprints and with `.exact()` matching:

- **original**: the model as MoQ wrote it, replaying in both `step` and `invariant`.
- **retained**: the same model keeping the rule verdict from the replay in `step` beside the
  history, so `invariant` replays nothing. The root's verdict comes from one replay as it is
  built. The full accepted history alone is its identity (`Eq` and `Hash`), since the verdict
  follows from it.
- **history**: [`klaw::history`](/src/history.rs) to the same depth, over a `History` model whose
  `replay` takes the last call as `step` does and whose `invariant` checks the rules on that
  replay's observation. It keeps each history it will extend as a parent and a call, so there is
  no matching to choose.

[run.py](run.py) builds every variant into a scratch copy of MoQ in `.tmp/klaw-history-baseline`
against this checkout's klaw, so MoQ stays out of klaw's dependency tree and ordinary test runs. It
splits each model's `step` and `invariant` around the replay's observation, which the rules read
by reference, and counts step attempts, accepted steps, and replays. The retained and history
variants are [retained.rs](retained.rs) and [history.rs](history.rs), appended to each model's
module.

## What every search must find

Outside timing, [compare.rs](src/bin/compare.rs) enumerates each tree depth first with no
checker, then checks every klaw run against that enumeration:

- Each passing `check`, in every variant and matching, accepts exactly the enumerated
  histories, refuses exactly the enumerated extensions, reaches the same `invariant` and
  `quiet` verdicts, and checks each history once. It compares sets, not counts: counts alone
  miss a substitution. These models use the default `History::quiet`, which reports a deadlock
  if no accepted call extends a history below the depth bound.
- A passing history `check` replays exactly what the retained one does: each offered call
  once, and the root.
- The retained variant's own enumeration agrees with the original's.
- Each `find` and the failing `check` return the same calls in every variant and matching,
  and a fresh replay of those calls breaks the rule they name. A witness is as short as the
  shortest history the enumeration breaks its rule in. A failing `check` is as short as the
  shortest that breaks any rule, counting `quiet` rules.
- Two local mutations of the retained span model must fail the comparison. Withholding the
  enabled `Frame(2, 3)` after `[Append(1), Append(2), Append(3)]` loses that one history.
  Withholding it and also offering `Append(4)` after `[Append(1), Append(2), Finish(0, 3)]`
  keeps every count equal, and the comparison still names the missing and the extra history.

It writes those agreements as listings, whose line counts and SHA-256 digests
[expected.csv](expected.csv) records and every run checks:

- `<tree>.histories.txt`: each accepted history, its `invariant` verdict, and its `quiet`
  verdict where no call is enabled.
- `<tree>.disabled.txt`: each history and a call it refuses.
- `witnesses.txt`: the calls each `find` and the failing `check` return. Both span overlaps
  are three calls: `[Append(1), Append(2), Finish(0, 3)]` breaks `StartOutsideSpans`, and
  `[Append(1), Append(2), Frame(0, 2)]` breaks `FramesBeforeSuccessor`, which `check` reports
  first.
- `counts.txt` and `phases.txt`: the work each search does, below.

## Results

Medians of five [swole](https://github.com/kixel-ai/swole) runs, each timing every benchmark
in its own process by wall clock, on an Apple M5 Pro under macOS 27.2.1 with Rust 1.100.1 and
klaw at `6b1c143`, the history search merged onto
[check-quiet-early](https://github.com/kixel-ai/klaw/pull/14). Every run checked the listings
above. See the individual runs in
[results.csv](results.csv). Step attempts, accepted steps, and replays are the same in every
run, and match `counts.txt`.

| Search | Variant | Attempts | Accepted | Replays | ms, 128-bit / exact | Peak heap KiB, 128-bit / exact |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `spans` check | original | 20,472 | 10,326 | 30,799 | 144.1 / 141.1 | 2,454 / 3,779 |
| `spans` check | retained | 20,472 | 10,326 | 20,473 | 96.2 / 93.6 | 2,711 / 4,290 |
| `spans` check | history | 20,472 | 10,326 | 20,473 | 93.6 | 66 |
| `spans` replays alone | | | | 20,473 | 90.1 | |
| `gaps` check | original | 2,880 | 1,953 | 4,531 | 46.2 / 46.1 | 450 / 676 |
| `gaps` check | retained | 2,880 | 1,953 | 2,578 | 25.8 / 25.7 | 481 / 770 |
| `gaps` check | history | 2,880 | 1,953 | 2,578 | 25.9 | 63 |
| `gaps` replays alone | | | | 2,578 | 24.9 | |
| `overlap` find `StartOutsideSpans` | original | 1,695 | 950 | 1,841 | 7.7 / 7.6 | 277 / 404 |
| `overlap` find `StartOutsideSpans` | retained | 1,695 | 950 | 1,696 | 7.3 / 7.0 | 292 / 457 |
| `overlap` find `StartOutsideSpans` | history | 214 | 145 | 215 | 0.8 | 36 |
| `overlap` find `FramesBeforeSuccessor` | original | 1,695 | 950 | 1,833 | 7.7 / 7.5 | 277 / 404 |
| `overlap` find `FramesBeforeSuccessor` | retained | 1,695 | 950 | 1,696 | 7.1 / 7.0 | 292 / 457 |
| `overlap` find `FramesBeforeSuccessor` | history | 206 | 137 | 207 | 0.8 | 36 |
| `overlap` check, failing | original | 929 | 439 | 1,205 | 4.9 / 4.8 | 124 / 143 |
| `overlap` check, failing | retained | 929 | 439 | 930 | 3.8 / 3.7 | 127 / 155 |
| `overlap` check, failing | history | 462 | 217 | 463 | 1.9 | 37 |

"Replays alone" replays each history the retained check replays, in the same order, once and
without klaw. Peak heap is the most bytes allocated at once during a search; the whole process
peaked at 5.1 to 10.4 MiB resident, most of it the process itself.

The history search against each graph variant with fingerprints, in replays, time, and peak
heap:

| Search | vs original | vs retained |
| --- | --- | --- |
| `spans` check | −34%, −35%, −97% | 0%, −3%, −98% |
| `gaps` check | −43%, −44%, −86% | 0%, 0%, −87% |
| `overlap` find `StartOutsideSpans` | −88%, −89%, −87% | −87%, −89%, −88% |
| `overlap` find `FramesBeforeSuccessor` | −89%, −90%, −87% | −88%, −89%, −88% |
| `overlap` check, failing | −62%, −61%, −70% | −50%, −50%, −71% |

## Where the work went

**Replaying through MoQ's producers is the whole cost.** The span check's 20,473 replays alone
take 90.1 ms of its 96.2 ms, and the gap check's 2,578 take 24.9 of 25.8 ms. klaw's own work,
hashing, matching, queueing and storing about 10,000 histories, is a few percent, about the
spread of runs. Each replay costs about 4.4 µs for spans and 9.6 µs for gaps, which also subscribes and drains
two readers, and allocates about 120 and 265 times.

**Dropping the second replay saves a third to almost half.** The original variant replays once
per attempt in `step` and once per new history in `invariant`. Keeping `step`'s verdict leaves
one replay per attempt, plus the root's: 33% fewer replays and 33% less time on spans, 43%
fewer and 44% less on gaps, where 303 of the 2,880 attempts are refused before any replay. Half
of the span check's attempts are refusals, 10,146 of them, each a full replay: a history checker
still pays for those.

**Matching changes memory, not time.** Exact matching keeps a clone of each history, 54% more
heap on spans, at the same speed. Keeping a verdict beside each history costs 7 to 10% more
heap with fingerprints and 14% with exact matching. A tree
representation that stores a parent and an event per history needs neither the clones nor the
fingerprints, but it cannot make the replays cheaper.

**The history search keeps the replays and drops the rest.** Its passing checks replay exactly
what the retained variant does, in the same time within the spread of runs, and peak at 66 and
63 KiB of heap rather than 2,711 and 481 KiB: 98% and 87% less. It keeps one parent index and
one call for each history it will extend, and nothing of the histories at the depth, the
largest level. The [earlier spans run](../state-matching/README.md)
found the same 10,327 histories from 10,326 steps at an older MoQ revision.

**A witness search checks few rules.** `find` evaluates its goal only on the histories it takes
from the queue up to the witness, 146 and 138 of them, so retaining the verdict saves 8% of its
replays and 5 to 7% of its time. The history search asks its goal right after each replay
rather than when it takes a history from the queue, so it stops on the replay that reaches the
witness, the 145th and 137th call accepted, without first offering every call of the shorter
histories: 87 to 88% fewer replays and 89% less time than the retained variant.
Since [#49](https://github.com/kixel-ai/klaw/pull/49), a goal may require a terminal history,
so `find` first settles whether every shorter history is terminal: past these witnesses at the
depth it replays one accepted call of each remaining two-call history, 471 and 463 replays in
all. The figures here predate that change.

**A failing check searches twice.** `check` finds `FramesBeforeSuccessor`
on the 44th three-call history it admits, then searches again from the root keeping each
history's way in, and replays the three calls of the trace. The retained variant's one other
replay builds its root, before either search:

| Variant | Phase | Attempts | Accepted | Replays |
| --- | --- | ---: | ---: | ---: |
| original | first search, to the broken rule | 206 | 137 | 344 |
| original | first search, after it | 257 | 81 | 257 |
| original | second search | 463 | 218 | 601 |
| original | trace | 3 | 3 | 3 |
| retained | first search, to the broken rule | 206 | 137 | 206 |
| retained | first search, after it | 257 | 81 | 257 |
| retained | second search | 463 | 218 | 463 |
| retained | trace | 3 | 3 | 3 |
| history | search, to the broken rule | 206 | 137 | 207 |
| history | search, after it | 256 | 80 | 256 |

Each search checks the rules of only 138 histories. After the broken rule, it expands the rest
of that two-call level only to learn whether any of its histories is quiet, which would be a
shorter trace, so it stops offering a history's calls at the first one accepted: 257 calls a
search, where offering all of them took 1,486, then 88% of the failing check's 3,387 attempts.
The verdict, trace, and history, refusal and witness listings are unchanged.

| Variant | Attempts | Replays | ms, 128-bit / exact | Peak heap KiB, 128-bit / exact |
| --- | ---: | ---: | ---: | ---: |
| original, offering every call | 3,387 | 3,663 | 15.6 / 15.6 | 126 / 145 |
| original, stopping at the first | 929 | 1,205 | 4.9 / 4.8 | 124 / 143 |
| retained, offering every call | 3,387 | 3,388 | 14.6 / 14.4 | 128 / 156 |
| retained, stopping at the first | 929 | 930 | 3.8 / 3.7 | 127 / 155 |

The "offering every call" rows are the medians of five runs at `46be4fe` on the same host, in
results.csv's history. Attempts fall 73%, replays 67% and 73%, and time 69% and 74%: the time follows the
replays, at about 4 µs each. Peak heap barely moves, since neither way admits a history past
the broken rule's level, so the dropped calls only ever allocated a replay's short-lived
producers.

The history search stops the same way, offering 256 calls after the broken rule. It returns the
calls it replayed, so it neither searches again nor replays a trace: 463 replays in all, half
the retained variant's 930.

## On several threads

[`Histories::threads`](/src/history/threads.rs) runs a history `check` on several threads. It
landed for [seconds-long checks](#a-seconds-long-check), not the ones here. An earlier attempt, [kixel-ai/klaw#17](https://github.com/kixel-ai/klaw/pull/17)
built a threaded search, `Histories::threads`, and measured it here. It extended each level's
histories on several threads, each replaying on its own, and combined their verdicts in the
order one thread reaches them, so it returned the same verdict and history. It did not land:
MoQ runs these checks inside `cargo test`, which already keeps the cores busy, so trading
about 3.7 times the CPU for half the wall time of a 100 ms check is likely a net loss there.

The implementation, its differential tests, and this harness's threaded cases are preserved at
`b71d0c0`, an ancestor of that PR's final head (`refs/pull/17/head`), which reruns everything below (see [Reproduce](#reproduce)). Each
search ran on 1, 2, 4 and 8 threads, `-t2` to `-t8`, beside two measures without klaw:
`replay_spans_threads` and `replay_gaps_threads` replay the histories a passing check replays,
split over that many threads claiming 16 at a time, and `spawn` starts and joins that many idle
threads, as the search did once a level. Its compare.rs checked every threaded passing check
against the enumeration, each threaded `find` and failing `check` returned the same calls, and
no threaded search replayed a history twice.

Each case ran five times with klaw at `7105b99`, the same search as `b71d0c0`, whose later
commits only moved thread spawning into a shared helper and edited docs. [threads.csv](threads.csv)
and [mimalloc.csv](mimalloc.csv) hold every run. Other agents' builds loaded the host, up to 50
runnable processes on its 15 cores, slowing some runs up to six-fold. Load only adds time, so
the tables take the fastest of five. The one-thread runs match [Results](#results) within 10%.

| Search | Threads | ms | CPU ms | Peak heap KiB | Replays |
| --- | ---: | ---: | ---: | ---: | ---: |
| `spans` check | 1 | 99.9 | 101 | 70 | 20,473 |
| `spans` check | 2 | 106.3 | 210 | 115 | 20,473 |
| `spans` check | 4 | 68.6 | 268 | 166 | 20,473 |
| `spans` check | 8 | 48.0 | 371 | 252 | 20,473 |
| `spans` replays alone | 1 | 99.0 | 99 | 33 | 20,473 |
| `spans` replays alone | 2 | 105.2 | 210 | 67 | 20,473 |
| `spans` replays alone | 4 | 63.6 | 248 | 451 | 20,473 |
| `spans` replays alone | 8 | 46.1 | 365 | 288 | 20,473 |
| `gaps` check | 1 | 26.4 | 27 | 61 | 2,578 |
| `gaps` check | 2 | 31.8 | 63 | 111 | 2,578 |
| `gaps` check | 4 | 19.8 | 77 | 196 | 2,578 |
| `gaps` check | 8 | 13.9 | 96 | 335 | 2,578 |
| `gaps` replays alone | 1 | 27.3 | 27 | 54 | 2,578 |
| `gaps` replays alone | 2 | 26.9 | 53 | 101 | 2,578 |
| `gaps` replays alone | 4 | 16.7 | 66 | 181 | 2,578 |
| `gaps` replays alone | 8 | 13.0 | 103 | 314 | 2,578 |
| `overlap` find `StartOutsideSpans` | 1 | 0.87 | 0.9 | 35 | 215 |
| `overlap` find `StartOutsideSpans` | 2 | 1.45 | 2.7 | 66 | 215 |
| `overlap` find `StartOutsideSpans` | 4 | 1.52 | 3.8 | 113 | 253 |
| `overlap` find `StartOutsideSpans` | 8 | 1.93 | 8.6 | 179 | 253 to 361 |
| `overlap` find `FramesBeforeSuccessor` | 1 | 0.87 | 0.9 | 35 | 207 |
| `overlap` find `FramesBeforeSuccessor` | 2 | 1.35 | 2.4 | 65 | 207 |
| `overlap` find `FramesBeforeSuccessor` | 4 | 1.25 | 2.8 | 111 | 207 to 218 |
| `overlap` find `FramesBeforeSuccessor` | 8 | 1.45 | 5.2 | 174 | 218 to 250 |
| `overlap` check, failing | 1 | 1.93 | 2.0 | 36 | 463 |
| `overlap` check, failing | 2 | 2.86 | 5.5 | 70 | 463 |
| `overlap` check, failing | 4 | 2.32 | 7.9 | 111 | 463 to 481 |
| `overlap` check, failing | 8 | 2.46 | 11.6 | 186 | 463 to 498 |

CPU is user time on every thread. Replays give the range over the five runs. Spawning and joining
2, 4 and 8 threads took 0.02, 0.03 and 0.05 ms.

**Eight threads halve the passing checks for nearly four times the CPU.** The span check takes
48.0 ms on eight threads rather than 99.9, and the gap check 13.9 rather than 26.4: 2.1 and 1.9
times as fast, for 3.7 and 3.6 times the CPU. Four threads save a quarter to a third of the
time.

**Two threads are slower than one.** The span check takes 106.3 ms on two and the gap check
31.8, though each thread replays half the histories. The replays alone without klaw gain
nothing on two threads either, 105.2 and 26.9 ms, so the loss is in the replays, not klaw's
combining.

**The allocator sets the limit, not klaw.** The threaded checks come within 4 and 7% of the
replays alone on eight threads, and within 1 to 19% on two and four, where klaw also waits for
each level's slowest thread. Each span replay allocates about 120 times. A macOS `sample` of
eight threads replaying spans finds them in libmalloc's shared free lists,
`xzm_xzone_free_to_freelist_chunk` and `xzm_xzone_malloc_tiny`, five to six times as often a
replay as one thread, while their clock reads stay about as often. Built with mimalloc, which
keeps a heap per thread, by `--mimalloc`:

| Search | 1 thread | 2 | 4 | 8 |
| --- | ---: | ---: | ---: | ---: |
| `spans` check, ms | 85.8 | 60.4 | 46.1 | 30.8 |
| `spans` replays alone, ms | 76.8 | 49.1 | 28.9 | 27.3 |
| `gaps` check, ms | 24.7 | 11.7 | 6.2 | 5.8 |
| `gaps` replays alone, ms | 21.3 | 11.7 | 8.0 | 4.4 |
| `overlap` check, failing, ms | 1.44 | 1.09 | 0.87 | 0.88 |

The gap check runs 4.2 times as fast on eight threads, two threads gain rather than lose, and
the failing overlap check gains too. Even one thread's checks are 6 to 25% faster. MoQ's tests use the
system allocator, so the first table is what they would see; the contention is inside MoQ's
producers, which klaw cannot change.

**Short searches lose.** The overlap searches take 1 to 2 ms on one thread and lose 0.4 to
1.1 ms on several: spawning costs at most 0.05 ms for each of their three levels, and the rest
is the same allocator contention, which mimalloc removes. A threaded `find` or failing `check`
also replays past its verdict until every thread notices it, up to 68% more replays for
`StartOutsideSpans` on eight threads, all within the level the verdict ends.

**Memory grows with the replays in flight.** In the fastest runs, peak heap rises from 70 to
252 KiB on the span check and from 61 to 335 KiB on the gap check at eight threads, as the
replays alone rise to 288 and 314 KiB: each thread holds one replay's producers at a time. Under
load, the span check's peak on eight threads reached 17.4 MiB, and the replays alone 5.4 MiB,
while one thread's peak never moved.

## A seconds-long check

MoQ's [expiry sweeps](https://github.com/moq-dev/moq/blob/8844d4db4a/rs/moq-net/tests/integration/publisher_accounting.rs)
replay each history through whole simulated sessions and relays: 420 histories and 526 refusals
to depth 5, at about 6 ms a replay rather than the microseconds above. [expiry.py](expiry.py)
timed the cold and warm sweep at MoQ `8844d4db4a`, in its own test profile with the system
allocator, with `check` on one thread and [`Histories::threads`](/src/history/threads.rs) on
several. The late check is the cold sweep made to break a rule at the last history it accepts.
Every run of each check returned the same result, `Stats` or broken history included, on any
count of threads.

Medians and ranges of five alternating runs with klaw at `cd6859d`, before
[#80](https://github.com/kixel-ai/klaw/pull/80) changed the API, on a 64-core Azure Cobalt 200 under Linux, with
other agents' builds keeping it busy (load average 80 to 94). [expiry.csv](expiry.csv) holds
every run. Each check alone:

| Threads | Cold, s | Cold CPU, s | Warm, s | Warm CPU, s | Late, s |
| --- | ---: | ---: | ---: | ---: | ---: |
| `check` | 6.40 (5.74–6.55) | 6.37 | 4.33 (3.68–4.72) | 4.27 | 6.47 (5.47–7.30) |
| 2 | 3.11 (2.78–3.27) | 5.94 | 2.19 (1.88–2.31) | 4.14 | |
| 4 | 1.58 (1.48–1.69) | 5.59 | 1.10 (0.96–1.31) | 3.95 | |
| 8 | 1.03 (0.91–1.07) | 5.57 | 0.67 (0.61–0.81) | 3.79 | 0.97 (0.92–1.42) |
| 16 | 0.79 (0.67–1.07) | 5.62 | 0.68 (0.42–0.79) | 3.82 | |

Inside the whole 1,113-test integration binary, on every core and confined to 16 with as many test
threads:

| Cores | Threads | Cold, s | Warm, s | Binary, s | Binary CPU, s |
| ---: | --- | ---: | ---: | ---: | ---: |
| 64 | `check` | 6.25 (5.57–7.06) | 4.56 (4.14–5.47) | 17.49 (16.44–19.24) | 213.2 |
| 64 | 8 | 3.25 (2.23–6.23) | 2.45 (1.62–3.53) | 18.37 (17.74–33.92) | 214.0 |
| 16 | `check` | 5.78 (5.63–10.58) | 4.02 (3.80–6.65) | 25.03 (21.73–33.35) | 214.2 |
| 16 | 8 | 2.73 (2.61–3.62) | 2.45 (1.82–4.22) | 23.46 (22.09–37.98) | 208.6 |

**Long replays thread well.** Alone, eight threads run the sweeps 6.2 and 6.5 times as fast
without more CPU, unlike the microsecond replays above. A `perf` profile of the cold sweep puts
99.7% of it inside `replay`, spread over MoQ's unoptimized sessions, drivers and simulated clock
with no function above 2.1%, so neither klaw nor the allocator limits it.

**A failing check gains as much.** Threads replay a level ahead and the search takes their verdicts
in one thread's order, so it never searches again: the late check fails 6.7 times as fast.

**Threads still win under the binary's load, but the binary ends no sooner.** The sweeps run 1.6
to 2.1 times as fast beside the other tests, for about the same CPU. The binary's own time moves
less than its runs vary: under nextest one test, `lite06_publishers_each_serve_their_nearest`,
took 16.4 of the run's 17.9 seconds, and the cold sweep 6.1. Threads shorten a run of the sweeps
alone, or allow a deeper one in the same time.

## Reproduce

From the repository root on Linux or macOS, with Nix for swole's runner:

```sh
quest gate nix develop --command python3 bench/history-baseline/run.py > bench/history-baseline/results.csv
```

The runner downloads MoQ at the pinned revision, builds the scratch crate into
`.tmp/klaw-history-baseline`, runs the comparison, and fails if any listing differs from
[expected.csv](expected.csv). It then runs `swole bench` from swole revision `123c9e7`, the
first with Cargo 1.100's build directory layout, `--runs` times (default five; `0` skips
timing), writing a row per benchmark and run. `--write-expected` records the listings again
after an intended change. `--benchmarks` times only the benchmarks whose names a regex finds, and
`--mimalloc` builds them with mimalloc as the global allocator.

The threaded runs need `b71d0c0` from
[kixel-ai/klaw#17](https://github.com/kixel-ai/klaw/pull/17), an ancestor of its final head,
checked out beside this one:

```sh
git fetch origin pull/17/head
git worktree add --detach .tmp/klaw-threads b71d0c017a65a26d5ba6aa552b55cdf1b3c35c00
cd .tmp/klaw-threads
quest gate nix develop --command python3 bench/history-baseline/run.py --benchmarks '::(replay_|spawn|search\[.*-history)' > bench/history-baseline/threads.csv
quest gate nix develop --command python3 bench/history-baseline/run.py --mimalloc --benchmarks '::(replay_|search\[.*-history)' > bench/history-baseline/mimalloc.csv
```

The seconds-long check takes about ten minutes, on Linux:

```sh
quest gate nix develop --command python3 bench/history-baseline/expiry.py > bench/history-baseline/expiry.csv
```
