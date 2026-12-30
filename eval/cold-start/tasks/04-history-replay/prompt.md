`src/outbox.rs` queues frames without exceeding a window of bytes. It holds a channel, so it cannot be cloned, compared,
or hashed. Check `Outbox::new(2)` with frames of 1 and 2 bytes.

Rules:

- `"OverWindow"`: check that the bytes in flight never exceed 2 after each accepted event. Report the first excess
  even if a later delivery would bring the count back down. A walk through those events must expose it too.
- `"Reordered"`: frames are delivered in the order sent.
- `"Lost"`: where a history ends, every frame sent was delivered.

Define:

- `pub struct Model { pub sends: Option<usize> }`, a `klaw::History` that sends at most that many frames, or goes on forever
  given `None`.
- `pub enum Event { Send(usize), Deliver }`, the history's event: send a frame of that many bytes, or deliver the oldest. An
  event is not enabled where the outbox refuses it or has nothing to deliver.
- `pub fn check() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>>`: an audited check of the whole model that
  sends at most 3 frames, claiming that every history ends. It covers this witness:
  - `"drained"`: a history that ended with 3 frames delivered.
- `pub fn endless() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>>`: a check of the model that goes on
  forever, only up to its first 5 events, on 4 threads.

Also write a `#[test]` that calls each.
