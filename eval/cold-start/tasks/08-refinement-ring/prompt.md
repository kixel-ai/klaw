`src/ring.rs` promises readers a first-in, first-out queue of at most 2 values, but its writer works in two steps. Check
that every step of the ring is one the promised queue could take, or one its readers cannot see.

Define the ring:

- `pub struct Model(pub Ring)`, a `klaw::Machine` with no other field, and `pub fn init() -> Model`, an empty one.
- `pub enum Event { Write(u8), Publish, Read }`. Write the values 0 and 1. An event is not enabled where the ring refuses it.
- The rule `"WrongRead"`: a read returns the oldest published value.

Define the promise, which knows nothing of slots or of values not yet published:

- `pub struct Queue(pub Vec<u8>)`, a `klaw::Machine` holding the values oldest first, and `pub fn spec() -> Queue`, an empty one.
  One event pushes a value of 0 or 1 unless 2 are held, and another pops the oldest.

Define the check:

- `pub fn project(model: &Model) -> Queue`: what readers of the ring can see.
- `pub type Refined = klaw::Refinement<Model, Queue, fn(&Model) -> Queue>`.
- `pub fn check() -> Result<klaw::Report<klaw::Trace<Refined>>, klaw::Error<klaw::Trace<Refined>>>`: an audited check that
  `Model` refines `Queue`. It covers this witness:
  - `"full"`: readers can see 2 values.

Also write a `#[test]` that calls `check`.
