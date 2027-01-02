#!/usr/bin/env python3
"""Type-check all comparison runner entry points and test its models offline after `cargo fetch --locked`."""

import os
import shutil
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
COMPARE = ROOT / "bench" / "compare"
sys.path.insert(0, str(COMPARE))

from run import LIB_RS, external

SCRATCH = ROOT / ".tmp"
MODELS = COMPARE / "models"
TARGET = ROOT / ".tmp" / "target-bench-check"

MANIFEST = """[package]
name = "klaw-compare"
edition = "2024"
publish = false

[lib]
path = "src/lib.rs"

[[bin]]
name = "klaw-compare"
path = "src/main.rs"

[[bin]]
name = "klaw-compare-heap"
path = "src/klaw_heap.rs"

[dependencies]
klaw = { path = "../.." }

[workspace]
"""

STATERIGHT_CHECK_MANIFEST = """[package]
name = "bench-check-stateright"
edition = "2024"
publish = false

[[bin]]
name = "stateright-check"
path = "src/main.rs"

[dependencies]
klaw-compare = { path = ".." }
stateright = { path = "stateright-stub" }

[workspace]
"""

STATERIGHT_STUB_MANIFEST = """[package]
name = "stateright"
version = "0.0.0"
edition = "2024"
publish = false
"""

STATERIGHT_STUB_LIB = """use std::marker::PhantomData;

pub struct Property<M: ?Sized>(PhantomData<fn(&M)>);

impl<M: Model + ?Sized> Property<M> {
	pub fn always(_name: &'static str, _cond: fn(&M, &M::State) -> bool) -> Self {
		Self(PhantomData)
	}
}

pub trait Checker<M> {
	fn assert_properties(&self);
	fn unique_state_count(&self) -> usize;
}

pub struct CheckerBuilder<M>(PhantomData<M>);
pub struct JoinHandle<M>(PhantomData<M>);
pub struct StubChecker<M>(PhantomData<M>);

impl<M> CheckerBuilder<M> {
	pub fn threads(self, _threads: usize) -> Self {
		self
	}

	pub fn spawn_bfs(self) -> JoinHandle<M> {
		JoinHandle(PhantomData)
	}
}

impl<M> JoinHandle<M> {
	pub fn join(self) -> StubChecker<M> {
		StubChecker(PhantomData)
	}
}

impl<M> Checker<M> for StubChecker<M> {
	fn assert_properties(&self) {}

	fn unique_state_count(&self) -> usize {
		0
	}
}

pub trait Model: Sized {
	type State;
	type Action;

	fn init_states(&self) -> Vec<Self::State>;
	fn actions(&self, state: &Self::State, actions: &mut Vec<Self::Action>);
	fn next_state(&self, last_state: &Self::State, action: Self::Action) -> Option<Self::State>;
	fn properties(&self) -> Vec<Property<Self>>;

	fn checker(self) -> CheckerBuilder<Self> {
		CheckerBuilder(PhantomData)
	}
}
"""


def check(crate):
	# Copies, since mbx caches no compile reading sources outside its crate.
	shutil.copytree(MODELS, crate / "src", ignore=shutil.ignore_patterns("*.tla", "*.cfg"))
	(crate / "src" / "lib.rs").write_text(LIB_RS, encoding="utf-8")
	shutil.copyfile(COMPARE / "klaw_only.rs", crate / "src" / "main.rs")
	shutil.copyfile(COMPARE / "klaw_heap.rs", crate / "src" / "klaw_heap.rs")
	(crate / "Cargo.toml").write_text(MANIFEST, encoding="utf-8")
	shutil.copyfile(ROOT / "Cargo.lock", crate / "Cargo.lock")
	env = dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
	# The models' tests check them against TLC's state counts, and runner tests cover PeakCounter.
	done = subprocess.run(("cargo", "test", "--lib", "--offline"), cwd=crate, env=env)
	if done.returncode:
		sys.exit("bench/compare/models/ no longer passes `cargo test` against klaw")
	done = subprocess.run(("cargo", "check", "--bins", "--offline"), cwd=crate, env=env)
	if done.returncode:
		sys.exit("bench/compare klaw binaries no longer pass `cargo check`")
	if strays := external(crate / "Cargo.lock") - external(ROOT / "Cargo.lock"):
		sys.exit(f"checked against packages the root Cargo.lock does not pin: {sorted(strays)}")
	# Type-check `bench/compare/main.rs` offline against a minimal local `stateright` stub so
	# runner/adapter signature drift fails the gate without fetching Stateright.
	adapter = crate / "stateright-check"
	stub = adapter / "stateright-stub" / "src"
	stub.mkdir(parents=True)
	(adapter / "src").mkdir()
	(adapter / "Cargo.toml").write_text(STATERIGHT_CHECK_MANIFEST, encoding="utf-8")
	(adapter / "stateright-stub" / "Cargo.toml").write_text(STATERIGHT_STUB_MANIFEST, encoding="utf-8")
	(stub / "lib.rs").write_text(STATERIGHT_STUB_LIB, encoding="utf-8")
	shutil.copyfile(COMPARE / "main.rs", adapter / "src" / "main.rs")
	shutil.copyfile(crate / "Cargo.lock", adapter / "Cargo.lock")
	done = subprocess.run(("cargo", "check", "--bins", "--offline"), cwd=adapter, env=env)
	if done.returncode:
		sys.exit("bench/compare/main.rs no longer passes `cargo check` against runner")
	if strays := external(adapter / "Cargo.lock") - external(ROOT / "Cargo.lock"):
		sys.exit(f"stateright stub check used unpinned external packages: {sorted(strays)}")


def main():
	# Gates in one checkout can overlap, so none may replace another's crate. The manifest
	# reaches klaw by a relative path, so keep each directly under `.tmp/`.
	SCRATCH.mkdir(exist_ok=True)
	with TemporaryDirectory(prefix="bench-check-", dir=SCRATCH) as crate:
		check(Path(crate))


if __name__ == "__main__":
	main()
