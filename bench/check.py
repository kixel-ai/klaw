#!/usr/bin/env python3
"""Type-check the comparison runner, less its Stateright adapter, and test its models offline after `cargo fetch --locked`."""

import os
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "bench" / "compare"))

from run import external

SCRATCH = ROOT / ".tmp"
MODELS = ROOT / "bench" / "compare" / "models"
TARGET = ROOT / ".tmp" / "target-bench-check"

MANIFEST = """[package]
name = "bench-check"
edition = "2024"
publish = false

[dependencies]
klaw = { path = "../.." }

[workspace]
"""
LIB = "pub mod abp;\npub mod async_sem;\npub mod runner;\npub mod send_credit;\n"


def check(crate):
	# Copies, since mbx caches no compile reading sources outside its crate.
	shutil.copytree(MODELS, crate / "src", ignore=shutil.ignore_patterns("*.tla", "*.cfg"))
	(crate / "src" / "lib.rs").write_text(LIB, encoding="utf-8")
	(crate / "Cargo.toml").write_text(MANIFEST, encoding="utf-8")
	shutil.copyfile(ROOT / "Cargo.lock", crate / "Cargo.lock")
	# The models' tests check them against TLC's state counts.
	done = subprocess.run(
		("cargo", "test", "--lib", "--offline"), cwd=crate, env=dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
	)
	if done.returncode:
		sys.exit("bench/compare/models/ no longer passes `cargo test` against klaw")
	if strays := external(crate / "Cargo.lock") - external(ROOT / "Cargo.lock"):
		sys.exit(f"checked against packages the root Cargo.lock does not pin: {sorted(strays)}")


def main():
	# Gates in one checkout can overlap, so none may replace another's crate. The manifest
	# reaches klaw by a relative path, so keep each directly under `.tmp/`.
	SCRATCH.mkdir(exist_ok=True)
	with TemporaryDirectory(prefix="bench-check-", dir=SCRATCH) as crate:
		check(Path(crate))


if __name__ == "__main__":
	main()
