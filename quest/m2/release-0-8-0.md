# [S] Release klaw 0.8.0 and pause for real-world validation

## Goal

Cut and publish `klaw 0.8.0` after the `m1` pruning and hardening quests land, redeploy `klaw.kixel.me` so its hosted `llms.txt` and `SKILL.md` match `0.8.0`, and pause new feature quests until real-world Rust validation identifies concrete friction.

Non-goals: adding new checker features, running paid external agent evals inside CI, or cross-browser manual testing / public sharing of `klaw.kixel.me` (tracked in [/quest/m1/try-site.md](/quest/m1/try-site.md)).

## Plan

Decided 2026-12-27 (maintainer): ✅ prune speculative surfaces, fix the parallel `on_progress` panic trap, keep `src/hash/aes.rs`, ship `0.8.0`, and validate on real Rust crates (`moq-dev/moq` and external repos) before adding new features (rejected: dropping `src/hash/aes.rs`, shipping `0.8.0` without pruning first, or brainstorming new features immediately).

### Concrete steps

Follow the `Releases` checklist in `CONTRIBUTING.md`:

1. **Bump versions and docs**
   - Bump `Cargo.toml` version from `0.7.0` to `0.8.0` (breaking post-0.7 changes: `Sync` coverage goals, `Histories<'a, H, D, S>` replacing `history::Threaded`, `Cow<'static, str>` names, `Reached` dropping `Copy`).
   - Date and polish `CHANGELOG.md`: rename `## [Unreleased]` to `## [0.8.0] - YYYY-MM-DD`, ensure no deleted features (`rattle`, `klaw-trace`, `klaw-cli`) remain listed, and add a concise migration note from `0.7.0`.
   - Update `llms.txt` header ("This file is for klaw 0.8") and remove any stale `0.7.0` pre-`audit_merges` caveats.
   - Bump `eval/cold-start/tasks/*/starter/Cargo.toml` to `klaw = "0.8"`.
   - Run `cargo update --manifest-path site/wasm/Cargo.toml --workspace` so `site/wasm/Cargo.lock` matches `0.8.0`.
2. **Verify locally before merging**
   - Run `just ci`, `just site-check`, and `just eval-check`.
   - Inspect `cargo package --list` to verify the published `.crate` contains only the clean Rust library, examples, `llms.txt`, `skills/klaw/SKILL.md`, and tests.
3. **Publish and redeploy live docs**
   - Merging to `main` triggers `.github/workflows/release.yml` (`cargo-semver-checks`, crates.io publish, SLSA provenance attestation, `v0.8.0` tag, and GitHub Release). Verify the release workflow completes cleanly.
   - Run `just deploy-site` after `0.8.0` lands on `main` so `https://klaw.kixel.me/llms.txt`, `/SKILL.md`, `/llms-full.txt`, and the WASM playground serve `0.8.0` rather than stale `0.7` docs.
4. **Post-release discipline**
   - Do not scope new `m2` feature quests until real-world feedback from `moq-dev/moq` adoption, `eval/cold-start` agent runs, or external Rust codebases identifies concrete friction.

## Required

- [/quest/m1/remove-rattle-port.md](/quest/m1/remove-rattle-port.md) - drop the Rattle port before tagging 0.8.0
- [/quest/m1/remove-trace-and-cli-crates.md](/quest/m1/remove-trace-and-cli-crates.md) - remove unpublished trace/CLI crates before tagging 0.8.0
- [/quest/m1/prune-benches-and-decouple-site-ci.md](/quest/m1/prune-benches-and-decouple-site-ci.md) - clean up obsolete benches and site CI gate before 0.8.0
- [/quest/m1/support-parallel-on-progress.md](/quest/m1/support-parallel-on-progress.md) - remove the on_progress + parallel panic trap before 0.8.0

## Related

- [/quest/m1/try-site.md](/quest/m1/try-site.md) - cross-browser trial and sharing of `klaw.kixel.me`
