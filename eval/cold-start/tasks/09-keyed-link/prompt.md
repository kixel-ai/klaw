`src/link.rs` delivers each message once over a network that loses packets and a sender that repeats them. It holds a
callback, so it cannot be cloned, compared, or hashed. It also runs forever, and its packet numbers wrap around after 8
messages, so a search of every history gives out long before the interesting ones.

Define:

- `pub struct Model`, a `klaw::History` with no fields that starts from a new `Link` and never ends.
- `pub enum Event { Send, Resend, Lose, Deliver }`, the history's event, one for each of the link's methods. Send the payload 0
  every time. An event is not enabled where the link refuses it.
- The rule `"Duplicated"`: the callback never ran more often than messages were sent.
- `pub struct State`, the history's state, and `pub fn key(state: &State) -> Key`, where `Key` is a type of yours that
  holds all that decides how a history goes on, but takes finitely many values however long it gets.
- `pub fn check() -> Result<klaw::Report<Vec<Event>>, klaw::Error<Vec<Event>>>`: a check of every history of up to 24 events,
  searching one history for each key. It audits the merges, and takes seconds in a debug build. It covers this witness:
  - `"wrapping"`: the last number before they wrap around, 7, is on the network.

Also write a `#[test]` that calls `check`, and one that audits `key` in full, over histories short enough to search every
one.
