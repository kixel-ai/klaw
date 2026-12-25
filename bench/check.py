#!/usr/bin/env python3
"""Type-check the benchmarks that need only klaw and test their models, so a change to klaw fails the gate instead of
their next run.

Runs offline, once `cargo fetch --locked` has filled Cargo's cache.
"""

import ast
import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BENCH = ROOT / "bench"
CRATE = ROOT / ".tmp" / "bench-check"
MODELS = BENCH / "compare" / "models"
TARGET = ROOT / ".tmp" / "target-bench-check"

MANIFEST = """[package]
name = "bench-check"
edition = "2024"
publish = false

[dependencies]
klaw = { path = "../.." }

[workspace]
"""
LIB = "pub mod abp;\npub mod async_sem;\npub mod expiry;\npub mod grid;\npub mod legacy;\npub mod send_credit;\n"
# What `visited/dev.py` appends, for one model.
SEARCHES = "\nconst SEARCHES: [fn(&str) -> usize; 1] = [search::<0>];\n"
# The parts of MoQ's `publisher_accounting.rs` that `history-baseline/expiry.py` edits or its edits use, as MoQ
# has them at the commit pinned there, with the model itself stubbed.
MOQ = """	use klaw::{Disabled, History};

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub struct Event;

	#[derive(Clone, Copy, Debug, PartialEq, Eq)]
	pub enum Source {
		Expiring,
	}

	#[derive(Clone, Copy)]
	struct Copies {
		source: Source,
		warm: bool,
	}

	impl Copies {
		fn differing(&self, events: &[Event]) -> Vec<String> {
			vec![format!("{:?} {} {events:?}", self.source, self.warm)]
		}
	}

	impl History for Copies {
		type Event = Event;
		type Observation = Vec<String>;

		fn events(&self, _: &[Event], _: &Self::Observation, out: &mut Vec<Event>) {
			out.push(Event);
		}

		fn replay(&self, events: &[Event]) -> Result<Self::Observation, Disabled> {
			Ok(self.differing(events))
		}

		fn invariant(&self, wrong: &Self::Observation) -> Result<(), &'static str> {
			if wrong.is_empty() { Ok(()) } else { Err("CopiesReadAsTheSource") }
		}
	}

	pub fn explore(source: Source, depth: usize, warm: bool) -> klaw::Stats {
		let model = Copies { source, warm };
		match klaw::history(model, depth).check() {
			Ok(stats) => stats,
			Err(klaw::history::Error::Broken(violation)) => {
				panic!("{violation}: {:#?}", model.differing(&violation.events));
			}
			Err(err) => panic!("{err:?}"),
		}
	}
"""


def expiry():
	"""Return `MOQ` with `history-baseline/expiry.py`'s edits, read without running it."""
	script = BENCH / "history-baseline" / "expiry.py"
	edits = {}
	for node in ast.parse(script.read_text(encoding="utf-8")).body:
		if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
			name = node.targets[0].id
			if name in ("PORT", "CHECK", "TIMED"):
				edits[name] = ast.literal_eval(node.value)
	source = MOQ
	for old, new in (*edits["PORT"], (edits["CHECK"], edits["TIMED"])):
		if source.count(old) != 1:
			sys.exit(f"{script.name} edits this, which bench/check.py's MOQ must hold once:\n{old}")
		source = source.replace(old, new)
	return source


def external(lock):
	"""Return each package `lock` takes from outside this repository, pinned to its version and source."""
	packages = tomllib.loads(lock.read_text(encoding="utf-8"))["package"]
	return {(package["name"], package["version"], package["source"]) for package in packages if "source" in package}


def main():
	# Copies, since mbx caches no compile reading sources outside its crate.
	files = {
		"Cargo.toml": MANIFEST,
		"Cargo.lock": (ROOT / "Cargo.lock").read_text(encoding="utf-8"),
		"src/lib.rs": LIB,
		"src/abp.rs": (BENCH / "state-matching" / "abp.rs").read_text(encoding="utf-8"),
		"src/expiry.rs": expiry(),
		"src/grid.rs": (BENCH / "state-matching" / "grid.rs").read_text(encoding="utf-8"),
		"src/legacy.rs": (BENCH / "legacy.rs").read_text(encoding="utf-8"),
		**{
			f"src/{model.relative_to(MODELS).as_posix()}": model.read_text(encoding="utf-8")
			for model in MODELS.rglob("*.rs")
		},
		"src/bin/dev.rs": (BENCH / "visited" / "dev.rs").read_text(encoding="utf-8") + SEARCHES,
		"src/bin/probe.rs": (BENCH / "visited" / "probe.rs").read_text(encoding="utf-8"),
	}
	if CRATE.exists():
		shutil.rmtree(CRATE)
	for name, text in files.items():
		(CRATE / name).parent.mkdir(parents=True, exist_ok=True)
		(CRATE / name).write_text(text, encoding="utf-8")
	# The models' tests check them against TLC's state counts.
	for step in (("check", "--all-targets"), ("test", "--lib")):
		done = subprocess.run(
			("cargo", *step, "--offline"), cwd=CRATE, env=dict(os.environ, CARGO_TARGET_DIR=str(TARGET))
		)
		if done.returncode:
			sys.exit(f"bench/ no longer passes `cargo {step[0]}` against klaw")
	if strays := external(CRATE / "Cargo.lock") - external(ROOT / "Cargo.lock"):
		sys.exit(f"checked against packages the root Cargo.lock does not pin: {sorted(strays)}")


if __name__ == "__main__":
	main()
