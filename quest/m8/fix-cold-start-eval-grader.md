# [S] Fix cold-start eval grader scoring and sandbox isolation bugs

## Goal

Fix the verified scoring, parsing, and Cargo-isolation bugs in `eval/cold-start/run.py` and cover every fix with unit tests in `eval/cold-start/test_run.py`.

## Plan

- **Fix scoring & parsing bugs (`eval/cold-start/run.py:135, 142-160`):**
  - Set `scores["first_try_compile"]` only after *both* `"buggy"` and `"fixed"` crates compile (currently line 147 sets it `True` as soon as `"buggy"` compiles, even if `"fixed"` fails).
  - Fix `re.findall(r"#\[test\]\s+fn (\w+)", ...)` (`line 158`) so attributes/doc comments between `#[test]` and `fn` (such as `#[should_panic]`) are not missed, and stop stripping module prefixes (`name.rsplit("::", 1)[1]`) when verifying expected `grade::buggy::*` and `grade::fixed::*` test sets so a missing buggy test cannot be masked by a same-named fixed test.
  - Fix comment stripping (`line 135`) so multi-line `/* ... */` comments are stripped (`re.DOTALL`) without corrupting `//` or `/*` inside Rust string literals (a small lexer/scanner over strings and comments).
- **Fix sandbox & isolation bugs (`eval/cold-start/run.py:255, 284, 322, 346`):**
  - Copy `config.toml` (in addition to `config`) when seeding per-task `CARGO_HOME` (`line 322`).
  - Expand the dependency leak check (`line 255`) beyond `**/registry/*/*/klaw-*` to also catch `**/git/checkouts/klaw-*` and `**/git/db/klaw-*`.
  - Only read `/etc/resolv.conf` (`line 284`) when `--sandbox` is actually enabled.
  - Make `ran_cargo` detection (`line 346`) resilient when an agent sets `CARGO_TARGET_DIR` outside the starter directory (or document/constrain `CARGO_TARGET_DIR` in the harness).
- **Verification:** Add targeted unit tests in `eval/cold-start/test_run.py` for every bug above and run `nix develop --command quest gate just ci` (including `eval-check` and `lint`).
