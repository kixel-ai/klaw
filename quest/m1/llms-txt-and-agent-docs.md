# [S] Ship CI-verified llms.txt, raw SKILL.md, and close cold-start agent pitfalls

## Goal

Eliminate cold-start coding-agent API hallucinations by publishing machine-readable plain-text docs (`/llms.txt`, `/SKILL.md`, auto-generated `/llms-full.txt`) on `klaw.kixel.me`, closing every audited API/invariant pitfall in `skills/klaw/SKILL.md`, and gating every fenced Rust snippet in `README.md`, `SKILL.md`, and `llms.txt` through `cargo test --doc` so docs can never silently drift from the crate again.

Non-goals: running the 5-task agent eval harness (owned by `/quest/m2/cold-start-agent-eval.md`); modifying `klaw`'s public Rust API.

## Plan

Settled design choices:

- **Compile-checking agent docs via `#[cfg(doctest)]`**: ✅ Embed `#[doc = include_str!("../README.md")]`, `#[doc = include_str!("../skills/klaw/SKILL.md")]`, and `#[doc = include_str!("../llms.txt")]` in a private `#[cfg(doctest)]` module inside `src/lib.rs`, and include `"/llms.txt"` in `Cargo.toml`'s `include` (rejected: a custom Python snippet-extraction script, which duplicates rustdoc and adds maintenance overhead). Using rustdoc's native doctest runner adds zero runtime or build cost outside `cargo test --doc`, compiles every Rust example in agent docs on every `just ci` run, and ensures version-matched `llms.txt` and `SKILL.md` ship in every crates.io tarball.
- **Raw plain-text docs on both GitHub and `klaw.kixel.me`**: ✅ Point the copy-paste agent prompt in `README.md` and `site/index.html` at `https://raw.githubusercontent.com/kixel-ai/klaw/main/skills/klaw/SKILL.md` so agents fetch raw plain-text markdown (zero GitHub HTML chrome) that updates immediately on every merge to `main` without waiting on a manual `just deploy-site`, AND also stage `/llms.txt`, `/SKILL.md`, and auto-generated `/llms-full.txt` via `site/build.py` (with `<link rel="describedby" href="/llms.txt">`) so agents visiting `klaw.kixel.me` directly get machine-readable discovery cleanly (rejected: keeping the HTML `github.com/.../blob/...` URL, or pointing the README prompt exclusively at a manually deployed `klaw.kixel.me/SKILL.md` URL that could 404 or lag `main`).

### Implementation

1. **Create `llms.txt` at repo root and include in `Cargo.toml`**:
   - Structure `llms.txt` per the llms.txt convention as a compact router and one-shot reference for coding agents:
     - Install line (`cargo add --dev klaw`), explicit **zero feature flags** note, and MSRV `1.88` / Edition `2024`.
     - Mode decision matrix (`Machine` + `checker`, `History` + `history`, `History` + `Tasks`, `Walk` + `walk`).
     - Complete method-compatibility & builder-ordering table (what compiles, what fails with `E0599`, and what panics at runtime).
     - Exact minimal trait signatures (`Machine`, `Fair` with `0.7.0` sink `fairness`, `History`) and links to `https://klaw.kixel.me/SKILL.md`, `https://klaw.kixel.me/llms-full.txt`, and `https://docs.rs/klaw/`.
   - Add `"/llms.txt"` to `Cargo.toml`'s `include` list.
2. **Close all audited cold-start pitfalls in `skills/klaw/SKILL.md`**:
   - Explicitly document every verified trap from the cold-start audit:
     - Builder ordering & runtime panics: call `.parallel()` / `.threads(NonZeroUsize::new(n).unwrap())` **before** `.cover*()` (reversing compiles and panics); never combine `.cover*()` with `.find*()` or `Histories::threads()`/`.parallel()`; never pass an empty slice `&[]` to `.live()` or `.properties()`.
     - Derive `Debug` alongside `Clone, PartialEq, Eq, Hash` on `Machine` states (explaining why `.unwrap()` / `Display` / `std::error::Error` on `Error<Trace<M>>` fail without `Debug`), and derive `Eq` on `History::Event` (plus `PartialEq` for `klaw::walk`).
     - Impure refusal panics unconditionally even without `.audit()`: never call `cx.mutate()`, `cx.replace()`, `cx.require(false, ...)`, `cx.rule(Err(...))`, or `cx.emit(...)` before returning `Err(Disabled)` (same for `History::replay` + `ReplayCx`).
     - No-op `Ok(())` vs TLA+ stutter semantics: returning `Ok(())` without mutating counts as enabled (suppresses `quiet()`, triggers `transition()` and `cover_step()`), while `.live()` and `.properties()` strip `next == state` self-loops as stutters (invisible to fairness, step deadlines, and `steps_settle`), whereas `.quotient()` records `next != state` steps within the same key as non-stutters.
     - `Property` closures require `+ Sync`; polymorphic graph properties (`recoverable`, `eventually_within`, `once`, etc.) convert into `Liveness` via `.into()` when pre-bound as `Property<_, Graph>`.
     - `klaw::Report<'a, M>` (`!Send`, lazy witness replay returning `Option<&Trace<M>>`) vs `klaw::history::Report<E>` (module-scoped, `Clone + Eq`, eager `Option<&[E]>`).
     - Error precedence (`Violation > Exceeded > Uncovered`; `Step::require` before `transition` before `next.invariant()`; `find*` checks zero rules; `cover*` sees only rule-passing states).
     - `Tasks` constraints: uniform output type `T`, `poll`/`cancel` panic on unspawned `TaskId`, `offer_with_cancels` only when `Event = TaskStep` vs `tasks.apply()` for wrapper enums, `orphaned()` self-retained waker caveat, and constantly-ready `spawn_background` caveat.
     - Fixed-schedule regression tests via `klaw::walk` and overlapping/next-state fairness via `Fair::fairness`.
     - Zero feature flags and MSRV `1.88`.
3. **Stage plain-text endpoints & metadata in `site/` (`site/build.py`, `site/index.html`, `README.md`)**:
   - Have `site/build.py` copy `llms.txt` to `/llms.txt`, copy `skills/klaw/SKILL.md` to `/SKILL.md`, and generate `/llms-full.txt` by concatenating `llms.txt`, `skills/klaw/SKILL.md`, crate-root docs, and all `examples/*.rs` files (keeping it strictly derived from compiled files so it never drifts).
   - Add `<link rel="describedby" href="/llms.txt">` in `site/index.html`, plus static `robots.txt` and `sitemap.xml` staged by `site/build.py`.
   - Update the copy-paste agent prompt in `README.md` and `site/index.html` to reference `https://raw.githubusercontent.com/kixel-ai/klaw/main/skills/klaw/SKILL.md` (and link `https://klaw.kixel.me/llms.txt` in the `For agents` section).
4. **Add `#[cfg(doctest)]` documentation-sync gate (`src/lib.rs`, `quest.toml`)**:
   - Add the private `#[cfg(doctest)]` module including `README.md`, `skills/klaw/SKILL.md`, and `llms.txt` in `src/lib.rs` (converting any non-runnable prose snippets in those files to `text` or `rust,ignore`/`rust,no_run` only where appropriate, and keeping real API snippets compiling and running).
   - Add `"README.md"`, `"skills/klaw/SKILL.md"`, and `"llms.txt"` to `[tests.test]` and `[tests.site]` `paths` in `quest.toml`.

### Verification

- Run `just ci` (`cargo test --locked --doc` compiles and passes all snippets in `README.md`, `skills/klaw/SKILL.md`, and `llms.txt`; `just site` produces `.tmp/klaw-site/llms.txt`, `SKILL.md`, `llms-full.txt`, `robots.txt`, and `sitemap.xml`).
- Run `cargo package --locked --list` and confirm `llms.txt` and `skills/klaw/SKILL.md` are packaged.
- Verify `just deploy-site` (or note site deployment follow-up if credentials are unavailable) stages all new endpoints cleanly.

Public API: none. Wire: none.

## Required

- [Document, polish, and release klaw 0.7.0](/quest/m1/v0.7/README.md) - finalizes `0.7.0` APIs and avoids merge conflicts on `SKILL.md`, `README.md`, and `site/index.html`
- [Clean up examples and cover full 0.7.0 API surface](/quest/m1/examples-full-api.md) - `/llms-full.txt` bundles the cleaned full-API examples
