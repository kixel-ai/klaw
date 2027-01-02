`src/escrow.rs` tracks an available balance and held funds up to `LIMIT` (2) total units. Callers only observe the
available balance, which changes by crediting or debiting one unit at a time. Settling a held unit consumes it and must
never change the available balance, so an existential refinement would let a buggy `settle` masquerade as a credit. Use
`.map_event(...)` to pin each concrete step to the abstract operation it is allowed to take.

Define the concrete account:

- `pub struct Model(pub Escrow)`, a `klaw::Machine` with no other field, and `pub fn init() -> Model`, an empty one.
- `pub enum Event { Deposit, Hold, Cancel, Settle }`. An event is not enabled where `Escrow` refuses it.
- `Model` defines no rules of its own; the mapped refinement check catches any disallowed change to the available balance.

Define the abstract balance, which knows nothing of held funds:

- `pub struct Balance(pub u8)`, a `klaw::Machine` for a balance in `0..=LIMIT`, and `pub fn spec() -> Balance`, starting at 0.
- `pub enum Op { Credit, Debit }`: `Credit` adds 1 while below `LIMIT`, and `Debit` subtracts 1 while above 0.

Define the refinement and check:

- `pub fn project(model: &Model) -> Balance`: the available balance callers observe.
- `pub fn map_event(before: &Model, event: &Event, after: &Model) -> Option<Op>`: maps `Deposit` and `Cancel` to
  `Some(Op::Credit)`, `Hold` to `Some(Op::Debit)`, and `Settle` to `None`.
- `pub type Refined = klaw::Refinement<Model, Balance, fn(&Model) -> Balance, klaw::Mapped<klaw::Existential, fn(&Model, &Event, &Model) -> Option<Op>>>`.
- `pub fn check() -> Result<klaw::Report<klaw::Trace<Refined>>, klaw::Error<klaw::Trace<Refined>>>`: an audited check using
  `.map_event(...)` that `Model` refines `Balance`. It covers this step witness:
  - `"settled"`: a `Settle` step.

Also write a `#[test]` that calls `check`.
