# [XS] Verify the klaw 0.8.0 release and redeploy its docs

## Goal

`klaw 0.8.0` is on crates.io, tagged and attested, and `klaw.kixel.me` serves the `0.8.0` docs.

## Plan

The release PR bumped the version, and landing it on `main` starts `.github/workflows/release.yml`.

1. Check that `release.yml` completed: the crates.io publish, the SLSA provenance attestation, the `v0.8.0` tag, and the GitHub Release. Where `attest` or `github-release` fails, use **Re-run failed jobs** on that run.
2. Run `just deploy-site` from `main`, so `https://klaw.kixel.me/llms.txt`, `/SKILL.md`, `/llms-full.txt`, and the WASM playground serve `0.8.0` rather than `0.7`.
3. Scope no new `m2` feature quests until `moq-dev/moq` adoption, `eval/cold-start` agent runs, or external Rust codebases show concrete friction.

## Related

- [/quest/m1/try-site.md](/quest/m1/try-site.md) - cross-browser trial and sharing of `klaw.kixel.me`
