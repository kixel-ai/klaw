klaw is an exhaustive, breadth-first model checker for pure Rust state machines, checking safety invariants, transition rules, deadlocks, witnesses, and liveness under weak and strong fairness. See [README.md](README.md) and [quest/README.md](quest/README.md).

# Required

- Soundness and exact semantics come first, performance second, ergonomics third. Never silently skip states, drop fairness obligations, or accept a broken model.
- Prove checker semantics with differential tests (such as brute-force graph checks and trace/lasso replay against the machine), not by inspection alone.
- Keep the crate small, zero-config, and minimal-dependency (`hashbrown` only unless a new dependency clearly earns its cost).
- `moq-dev/moq` is the first consumer, checking real production Rust state machines to replace TLA+ specs.

# Development

PRs target `main`. Run `just ci` before pushing (`nix develop --command quest gate just ci` where Nix is).

Quests: before any work, run `quest context` and follow it, or read https://github.com/kixel-ai/quest/blob/main/docs/context.md where `quest` is not installed, unless this session already holds its rules.
