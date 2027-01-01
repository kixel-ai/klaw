# [XS] State the Refinement projection order in the agent docs

## Goal

Say in the agent docs when `Refinement` projects a state, and stop `skills/klaw/SKILL.md` repeating `llms.txt`.

## Plan

- Decided 2027-01-01 (maintainer, `/quest-finish`): ✅ **Leave `Refinement` allocating one `Vec` of abstract events on each step that changes the projection** - reusing one per thread needs `unsafe` in a new file, as an event need not be `'static`, and the version written in 0030749 (`git fetch origin refs/pull/286/head`) cut 16,447 allocations to 67 with no measurable change in time or peak RSS on 1.3M states (rejected: allowing that `unsafe`; this replaces the earlier plan to remove the allocation).
- The bugs this quest also listed are fixed by [#286](https://github.com/kixel-ai/klaw/pull/286).
- In `llms.txt`'s Refinement section, say that `project` runs before the concrete invariant and that `RefinementStep` is reported before it.
- Cut from `skills/klaw/SKILL.md` the property signatures and results text that repeat `llms.txt`, and link to it.
