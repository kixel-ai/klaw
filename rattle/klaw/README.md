# Model checking in Rattle

This is the canonical home of the [native core imported from Snek](https://github.com/kixel-ai/snek/tree/157cfe5a1630f6bee08a5e1969dc14da9aa0bf0e/rattle/klaw).
It originated in [klaw at c426da04](https://github.com/kixel-ai/klaw/tree/c426da04064d32f3ae99ec5b961a7c1635bfc2ab/rattle/klaw).
The published Rust crate is independent of this library.

Add `"klaw"` to a model's `deps` and implement [`Machine`](src/lib.rt) to enumerate events and step a deterministic machine.
The [breadth-first search](src/search.rt) keeps the first state for each key.
Cloning must preserve behavior, and states with the same key must agree on rules, properties and labelled successors.
Implement [`Fair`](src/liveness.rt) to label transitions with weak or strong fairness.
A liveness counterexample gives a path to a cycle and the cycle to replay.

Run `just rattle-prove` in the Linux dev shell. For individual Snek commands, enter `nix develop .#rattle`.
Rattle proves memory safety and absence of panics, arithmetic errors and out-of-bounds access for the library's 64-bit MIR,
assuming non-panicking model, key and predicate methods. An infinite graph can prevent termination, and allocation failure can abort.
The [safety](src/test.rt) and [liveness](src/liveness/test.rt) tests exercise search verdicts, shortest witnesses and fair cycles.
Those results and the translation by `mir2llvm` are tested only.
