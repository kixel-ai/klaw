#!/usr/bin/env python3
"""Build the workloads against this checkout's klaw and measure one search per process."""

import argparse
import csv
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
from urllib.request import urlopen


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
KIO = "83330d603dbf330eee226e95672456e012776d57"
MOQ = "6287d5a4e501103ea420583381a78dd3e3da0389"
CASES = {
	"spans": None, "abp": 810_000, "abp-settles": 810_000, "grid": 1_000_000,
	"credit-live": 41_622, "credit-streams": 296_373, "credit-four": None,
}
STRATEGIES = ("128", "exact")
CHECKERS = ("check", "live")


def command(*args, cwd, **kwargs):
	return subprocess.run(args, cwd=cwd, check=True, **kwargs)


def source_file(member, destination):
	# The pinned Cargo build uses source files, while some repository links need Windows privileges.
	if member.issym() or member.islnk():
		return None
	return tarfile.data_filter(member, destination)


def add_spans(work, runner):
	with urlopen(f"https://codeload.github.com/moq-dev/moq/tar.gz/{MOQ}") as response:
		with tarfile.open(fileobj=response, mode="r|gz") as tar:
			tar.extractall(work, filter=source_file)
	snapshot = work / f"moq-{MOQ}"
	if not (runner / "Cargo.lock").exists():
		shutil.copyfile(snapshot / "Cargo.lock", runner / "Cargo.lock")
	moq = snapshot / "rs" / "moq-net"
	model = moq / "src" / "model"
	spans = (model / "spans_model.rs").read_text(encoding="utf-8")
	spans, _ = spans.split("/// Every history of four calls", 1)
	spans = spans.replace("use kio::model::{self, Disabled, Explore, Machine};", "use klaw::{Disabled, Explore, Machine};")
	spans = spans.replace("struct Spans {", "pub struct Spans {")
	# A bounded history stops once full, which klaw otherwise reports as a deadlock.
	explore = "impl Explore for Spans {\n"
	if spans.count(explore) != 1:
		raise ValueError("spans_model.rs: expected one Explore impl to accept quiet states")
	spans = spans.replace(explore, explore + "\tfn quiet(&self) -> Result<(), &'static str> {\n\t\tOk(())\n\t}\n\n")
	spans = spans.replace("\tfn new(depth:", "\tpub fn new(depth:")
	spans = spans.replace("enum Op {", "pub enum Op {")
	spans = spans.replace(
		"track::Info::timed()", "track::Info::default().with_timescale(crate::Timescale::MILLI).with_max_age(None)",
	)
	(model / "matching_spans.rs").write_text(spans + """
impl klaw::Fair for Spans {
	type Class = ();

	fn fairness(&self, _: &Self::Event) -> Option<()> {
		None
	}

	fn strong((): &()) -> bool {
		false
	}
}
""", encoding="utf-8")
	with (moq / "src" / "lib.rs").open("a", encoding="utf-8") as lib:
		lib.write('\n#[doc(hidden)]\n#[path = "model/matching_spans.rs"]\npub mod matching_spans;\n')
	# Build the fixture's existing test helper into the scratch crate without a test harness.
	track = model / "track.rs"
	track.write_text(track.read_text(encoding="utf-8").replace(
		'#[cfg(all(test, feature = "async"))]\n\tpub(crate) fn create_group(',
		'#[cfg(feature = "async")]\n\tpub(crate) fn create_group(',
	), encoding="utf-8")
	manifest = moq / "Cargo.toml"
	# The snapshot sits inside klaw's workspace. Inherit rust-version and dependencies from MoQ.
	text = manifest.read_text(encoding="utf-8").replace("[package]\n", '[package]\nworkspace = "../.."\n', 1)
	manifest.write_text(text.replace(
		"[dependencies]\n", f'[dependencies]\nklaw = {{ path = {json.dumps(str(ROOT))} }}\n', 1,
	), encoding="utf-8")


def prepare(work):
	runner = work / "runner"
	runner.mkdir(parents=True, exist_ok=True)
	add_spans(work, runner)

	# Use only the model and its environment from kio's lab.
	source = f"https://raw.githubusercontent.com/kixel-ai/kio/{KIO}/lab/pure-machine/src"
	for name in ("send_credit.rs", "send_credit/world.rs"):
		path = runner / "src" / name
		path.parent.mkdir(parents=True, exist_ok=True)
		with urlopen(f"{source}/{name}") as response:
			source_text = response.read().replace(b"kio::model", b"klaw")
		if name == "send_credit/world.rs":
			# The pinned model predates the step rule's event and outputs.
			old = b"fn transition(&self, next: &Self)"
			if source_text.count(old) != 1:
				raise ValueError("world.rs: expected one transition rule to update")
			source_text = source_text.replace(old, b"fn transition(&self, _: &Self::Event, next: &Self, _: &[Self::Output])")
		path.write_bytes(source_text)
	for name in ("main.rs", "abp.rs", "grid.rs"):
		shutil.copyfile(HERE / name, runner / "src" / name)
	(runner / "Cargo.toml").write_text(
		'[package]\nname = "klaw-state-matching"\nversion = "0.0.0"\n'
		'edition = "2024"\npublish = false\n\n[dependencies]\n'
		f'klaw = {{ path = {json.dumps(str(ROOT))} }}\n'
		f'moq-net = {{ path = "../moq-{MOQ}/rs/moq-net", features = ["async"] }}\n\n'
		"[target.'cfg(windows)'.dependencies]\n"
		'windows-sys = { version = "=0.61.2", features = ["Win32_System_ProcessStatus", "Win32_System_Threading"] }\n'
		'\n[workspace]\n',
		encoding="utf-8",
	)
	return runner


def measure(binary, case, checker, strategy):
	result = command(binary, case, checker, strategy, cwd=binary.parent, stdout=subprocess.PIPE, text=True)
	verdict, states, steps, inline_bytes, seconds, peak_bytes = result.stdout.strip().split(",")
	states, steps, inline_bytes, peak_bytes = map(int, (states, steps, inline_bytes, peak_bytes))
	seconds = float(seconds)
	if verdict != "pass" or states <= 0 or seconds <= 0 or peak_bytes <= 0:
		raise ValueError(f"invalid measurement for {case}/{checker}/{strategy}")
	if case == "spans" and steps != states - 1:
		raise ValueError("spans: each nonempty history should have one predecessor")
	return verdict, states, steps, inline_bytes, seconds, states / seconds, peak_bytes, peak_bytes / states


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, default=3)
	parser.add_argument("--case", choices=CASES, action="append")
	parser.add_argument("--checker", action="append", help="check, live, or threads-N (default: check and live)")
	args = parser.parse_args()
	if args.runs < 1:
		parser.error("--runs must be positive")
	checkers = args.checker or CHECKERS
	for checker in checkers:
		if checker not in CHECKERS and not re.fullmatch(r"threads-[1-9][0-9]*", checker):
			parser.error(f"unknown checker {checker}")
	if sys.platform not in ("linux", "win32"):
		parser.error("peak RSS measurement is supported on Linux and Windows")
	work = ROOT / ".tmp" / "klaw-state-matching"
	runner = prepare(work)
	command("cargo", "build", "--release", "--target-dir", work / "target", cwd=runner)
	name = "klaw-state-matching.exe" if os.name == "nt" else "klaw-state-matching"
	binary = work / "target" / "release" / name
	writer = csv.writer(sys.stdout, lineterminator="\n")
	writer.writerow((
		"case", "checker", "matching", "run", "verdict", "states", "steps", "inline_bytes",
		"seconds", "states_per_second", "peak_rss_bytes", "peak_bytes_per_state",
	))
	for case in args.case or CASES:
		expected = None
		for run in range(args.runs):
			# Rotate which strategy goes first, with one process running at a time.
			order = STRATEGIES[run % len(STRATEGIES):] + STRATEGIES[:run % len(STRATEGIES)]
			for checker in checkers:
				for strategy in order:
					row = measure(binary, case, checker, strategy)
					counts = row[:3]
					if expected is None:
						expected = counts
					if counts != expected or (CASES[case] is not None and row[1] != CASES[case]):
						raise ValueError(f"{case}/{checker}/{strategy}: unexpected verdict or counts {counts}")
					writer.writerow((case, checker, strategy, run + 1, *row))
					sys.stdout.flush()


if __name__ == "__main__":
	main()
