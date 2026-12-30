# m4 — 0.10.0 History engine hardening and builder/Tasks polish

## Goal

Finish the `0.9.0` API and `History` overhaul cleanly—unifying the duplicated `History` BFS engine, hardening `walk_history`/`HistoryStep` contracts and strict differential tests, making `Checker` bulk property registration and `klaw::builder` markers ergonomic, pruning doc version archaeology, simplifying `Tasks` cancel-offer helpers, and cutting `klaw 0.10.0` so downstream `moq-dev/moq` migrates straight from `0.7.0` to `0.10.0`. Pause further breaking public API releases after `0.10.0` until `moq-dev/moq` merges its upgrade to `0.10.0`.
