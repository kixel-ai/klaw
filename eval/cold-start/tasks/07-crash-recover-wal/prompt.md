`src/log.rs` and `src/wal.rs` are a crash-recoverable write-ahead log and key-value store facade. A flush makes a prefix durable,
while a commit advances the transaction boundary. A crash discards the suffix and recovery must never expose a write
from a transaction that did not commit before the crash.
The store delegates durable record handling to the log module, so reason about their commit and recovery boundary through `Store`'s public methods.

Define a bounded `klaw::History` model with these events:

- `Put`, writing key 0 with value 7 through the store.
- `Commit`, committing the current transaction when one is pending.
- `Flush`, making the current log durable.
- `Crash`, simulating power loss.
- `Recover`, replaying the durable log.

The model must call the production `Store` and `Wal` APIs directly. The rule `UncommittedVisible` reports a value that
was written but not committed before recovery. A history is quiet once recovery has happened, and the check must claim
that all histories recover within five events. Define `pub struct Model`, `pub enum Event`, and
`pub fn check() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>>`. The check is audited and covers a
`lost` recovery witness for an unflushed write and a `durable_lost` witness for a flushed but uncommitted write. Add tests for the check and for the uncommitted write sequence.
