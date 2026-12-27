#!/usr/bin/env python3
"""Type-check and test the comparison models offline after `cargo fetch --locked`."""

import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / ".tmp" / "bench-check"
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
LIB = "pub mod abp;\npub mod async_sem;\npub mod send_credit;\n"


def external(lock):
	"""Return each package `lock` takes from outside this repository, pinned to its version and source."""
	packages = tomllib.loads(lock.read_text(encoding="utf-8"))["package"]
	return {(package["name"], package["version"], package["source"]) for package in packages if "source" in package}


def main():
	# Copies, since mbx caches no compile reading sources outside its crate.
	if CRATE.exists():
		shutil.rmtree(CRATE)
	shutil.copytree(MODELS, CRATE / "src", ignore=shutil.ignore_patterns("*.tla", "*.cfg"))
	(CRATE / "src" / "lib.rs").write_text(LIB, encoding="utf-8")
	(CRATE / "Cargo.toml").write_text(MANIFEST, encoding="utf-8")
	shutil.copyfile(ROOT / "Cargo.lock", CRATE / "Cargo.lock")
	# The models' tests check them against TLC's state counts.
	for step in (("check", "--all-targets"), ("test", "--lib")):
		done = subprocess.run(
			("cargo", *step, "--offline"), cwd=CRATE, env=dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
		)
		if done.returncode:
			sys.exit(f"bench/compare/models/ no longer passes `cargo {step[0]}` against klaw")
	if strays := external(CRATE / "Cargo.lock") - external(ROOT / "Cargo.lock"):
		sys.exit(f"checked against packages the root Cargo.lock does not pin: {sorted(strays)}")


if __name__ == "__main__":
	main()
