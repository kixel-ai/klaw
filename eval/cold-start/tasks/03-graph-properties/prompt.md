`src/connection.rs` takes a connection from `Open` through `Draining` to `Closed`, or to `Aborted`. Check rules about its
whole life, without assuming any fairness and without adding state such as a "has drained" flag or a step counter.

Define:

- `pub struct Model`, a `klaw::Machine` wrapping one `Connection` and nothing else. Do not implement `klaw::Fair`.
- `pub fn init() -> Model`, with a new connection.
- `pub enum Event { Shutdown, Ack, Timeout, Abort }`, the machine's event, each calling the method it is named after. An
  event is not enabled where the method does not apply.
- A terminal state is legitimate only where the connection is `Closed` or `Aborted`, which is what "ended" means below.
  Any other is `"Stranded"`.
- `pub const WORST: usize`: the largest number of events a connection can take to end once the bug is fixed. A deadline one
  event tighter must fail.
- `pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>>`: an audited check of these
  properties:
  - `"DrainedFirst"`: a `Closed` connection was `Draining` before. Keep the default requirement that
    the trigger (`Closed`) is reachable. The quiet witness below also checks that it is terminal.
  - `"EndsInTime"`: every connection ends within `WORST` events.
  - `"CanEnd"`: from every state, some path to an ended connection remains.

  It covers these witnesses, both terminal states:
  - `"closed"`: the connection is `Closed`.
  - `"aborted"`: the connection is `Aborted`.

Also write a `#[test]` that calls `check`, and one that the deadline `WORST - 1` fails.
