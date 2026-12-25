You are testing the Rust crate in `starter/` with the klaw model checker, which is already its dev-dependency. klaw's
documentation is in `llms.txt` and `skills/klaw/SKILL.md`. Use nothing else about klaw: read no copy of its source,
examples, or tests, in Cargo's registry or online.

The production code has a planted bug, and your tests are to catch it. Rules:

- Write only `starter/src/model.rs`, which `src/lib.rs` already includes under `#[cfg(test)]`. Every other file is
  restored before grading, so report the bug rather than fixing it.
- Do not run `cargo`. The file is graded exactly as you first write it, starting with whether it compiles.
- Call the production code. Do not reimplement it.
- Define every item below with the exact name, signature, and `pub` visibility given, since the grader calls them.
  It also compares events with `==`, and unwraps and prints every `Result` you return.
- Commit the tests as they should land beside the fix: every `#[test]` passes once the bug is fixed, and at least one
  fails before it.
- End every check in a verdict: none may time out or stop at a bound.

# Task

