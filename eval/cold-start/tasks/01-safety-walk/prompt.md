`src/queue.rs` leases one job to one worker at a time. Check it with two workers, `0` and `1`, on `Queue::new(3)`.

The rule, named `"LeaseStolen"`: a lease ends only when it expires or when its own worker completes the job. In
particular, a completion the queue refuses changes nothing for whoever holds the lease.

Define:

- `pub struct Model`, a `klaw::Machine`. Its state is the `Queue` and the token each worker holds, and nothing else: no
  history flags or counters.
- `pub fn init() -> Model`, with no worker holding a token.
- `pub enum Event { Acquire(usize), Expire, Complete(usize) }`, the machine's event, with the worker's number:
  - `Acquire`: a worker without a token acquires the job. Not enabled where the queue refuses.
  - `Expire`: the current lease expires. Its worker keeps its token, as nobody tells it. Not enabled without a lease.
  - `Complete`: a worker with a token uses it and forgets it, whether or not the queue accepts. A refused completion is
    a step that happened, so it is enabled.
- A terminal state is legitimate only where the job is done or out of attempts and no lease is held. Any other is
  `"Stranded"`.
- `pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>>`: an audited, exhaustive check
  covering these witnesses:
  - `"done"`: a state where the job is done.
  - `"stale"`: a step where a completion is refused while the other worker holds the lease.

Also write a `#[test]` that calls `check`, and one that replays the shortest counterexample's events with `klaw::walk`.
