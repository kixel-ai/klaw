`src/pool.rs` shares connections between async requests. Check the real futures: two `request`s, and one `drive` in the
background, all on one `Pool` and one `Dial`. The network connects once, at any time, by calling `Dial::connect` outside
every task. At most one of the two requests is cancelled, at any time before it completes. `drive` is never cancelled.

Rules:

- `"LostWakeup"`: once the network has connected, the requests are never stuck.
- `"Orphaned"`: before that, a parked task may be waiting for the network, but something must still hold its waker.
- Where a history ends, neither request is left waiting.

Define:

- `pub struct Model;`, a `klaw::History`.
- `pub enum Event { Task(klaw::TaskStep), Connect }`, the history's event.
- `pub fn check() -> Result<klaw::history::Report<Event>, klaw::Error<Vec<Event>>>`: an audited check of every history,
  claiming that each ends within 16 events. It covers these witnesses, both histories that ended:
  - `"both"`: both requests completed.
  - `"survivor"`: one request was cancelled and the other completed.

Also write a `#[test]` that calls `check`.
