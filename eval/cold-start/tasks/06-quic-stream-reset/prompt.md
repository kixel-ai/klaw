`src/stream.rs` and `src/flow.rs` are the send side of a QUIC-like bidirectional stream. A peer can reset a stream while data is queued,
and delayed acknowledgements may still arrive afterwards. Check the stream's credit and reset ordering with a finite
model. Call the production methods directly and do not add protocol state that is absent from `Stream`.
The stream delegates credit accounting to the flow-control module, so reason about their interaction through `Stream`'s public methods.

Define:

- `pub struct Model`, a `klaw::Machine` holding one `Stream` and nothing else.
- `pub fn init() -> Model`, with 2 bytes of send credit.
- `pub enum Event { Send(usize), Ack(usize), Reset }`.
  - `Send` is enabled only when `Stream::send` accepts the size.
  - `Ack` is enabled only when an acknowledgement can release queued bytes.
  - `Reset` is enabled only before the peer has reset the stream.
- The rule `ResetBarrier` says no data is sent after a reset, even when a delayed acknowledgement restores credit.
- A terminal stream is reset with no queued bytes. Any other terminal state is `Stranded`.
- Cover `reset`, a successful `send`, and `delayed_ack`, where queued bytes are sent, the peer resets, and a positive delayed acknowledgement releases those bytes.

`pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>>` must audit the graph,
cover a `reset` state, and cover a successful `send` step and a `delayed_ack` step. Add a regression test that calls `check`, plus a test
that replays the shortest failing sequence with `klaw::walk`.
