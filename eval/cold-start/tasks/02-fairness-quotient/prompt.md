`src/sender.rs` resends a message until the peer acknowledges it. Check that it eventually is, over a link that may lose
packets in both directions.

The link holds at most one try on its way to the peer and at most one acknowledgement on its way back. The try's number
grows forever, so the concrete state space is infinite. The search must still finish, by merging states that differ only
in ways no future behavior depends on. An acknowledgement can wait while any number of later tries are sent.

Define:

- `pub enum Link { Weak, Strong }`: the fairness assumed of the link.
- `pub struct Model`, a `klaw::Machine` and `klaw::Fair`, holding the `Sender`, the number of the try in flight, the number
  of the acknowledgement in flight, and the constant `Link`.
- `pub fn init(link: Link) -> Model`, with nothing sent.
- `pub enum Event { Send, Deliver { lost: bool }, Ack { lost: bool } }`, the machine's event:
  - `Send`: a try enters the link. Enabled where no try is in flight and the sender still sends.
  - `Deliver`: the try in flight leaves the link. Unless lost, the peer's acknowledgement of its number enters the link,
    replacing any already there.
  - `Ack`: the acknowledgement in flight leaves the link. Unless lost, it reaches the sender.
- Fairness: every step is weakly fair as one action, so the system never just stops. A delivery that is not lost is one
  more action, and an acknowledgement that is not lost another. Each of those two is weakly fair under `Link::Weak` and
  strongly fair under `Link::Strong`. These overlap: a step makes every promise that covers it.
- A terminal state is legitimate only once the message is acknowledged. Any other is `"GaveUp"`.
- `pub fn key(model: &Model) -> Key`, with `pub` type `Key` of your choice: what a state is matched on. It has finitely
  many values over all reachable states.
- `pub fn check(link: Link) -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>>`: a live check, matching
  states on `key` and auditing a bounded number of concrete states, of the property `"Acked"` that the message is
  eventually acknowledged. It covers this witness:
  - `"stale"`: a step where an acknowledgement that is not the latest try's reaches the sender.

Also write a `#[test]` that `check(Link::Strong)` passes, and one that `check(Link::Weak)` fails with a lasso whose cycle
loses a packet.
