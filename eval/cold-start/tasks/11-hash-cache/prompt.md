`src/cache.rs` is a single-slot write-back cache over a durable backing store initialized to 0. Writes land in the cache
and must be flushed before the slot can be evicted. Notice that `Cache` implements `Hash` by hand; under klaw's
128-bit state matching, unequal states must feed `Hash` different input, so make sure `Model`'s `Hash` feeds every field
that `Eq` compares and check with `.audit()`.

Define:

- `pub struct Model`, a `klaw::Machine`. Its state is the `Cache` and the latest written `u8` value (starting at 0), and
  nothing else: no history flags or counters.
- `pub fn init() -> Model`, starting from `Cache::default()` and expected value 0.
- `pub enum Event { Write(u8), Flush, Evict }`. Write the values 0 and 1. An event is not enabled where `Cache` refuses it.
- The rule `"LostWrite"`: `cache.read()` always equals the latest written value.
- `pub fn check() -> Result<klaw::Report<klaw::Trace<Model>>, klaw::Error<klaw::Trace<Model>>>`: an audited, exhaustive
  check covering this witness:
  - `"evicted_clean"`: the backing store holds 1 and the cache slot is empty.

Also write a `#[test]` that calls `check`.
