#!/usr/bin/env python3
"""Check and time MoQ's history models against this checkout's klaw, outside its dependency tree."""

import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
from urllib.request import urlopen


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
LEGACY = ROOT / "bench" / "legacy.rs"
MOQ = "b73c6234dff349a078f9e9335f558624023250a1"
# Past swole 0.1.3, which predates Cargo 1.100's build directory layout. Its runner and harness
# must come from one revision.
SWOLE = "123c9e7f25515c13e8a911a6f2648db0c7ef8a64"
# The allocator `--mimalloc` builds the benchmarks with.
MIMALLOC = "0.1.52"
# The model each harness module wraps, the constructor its test builds it with, how its rules' body
# reads the observation by reference rather than by value, and the types the observation holds,
# which a history model names publicly.
MODELS = {
	"spans": ("Spans", "", [("&spans", "spans", 3)], ["Span"]),
	"gaps": ("Gaps", """
impl Gaps {
	pub fn new(keys: u64, depth: usize) -> Self {
		Self { ops: Vec::new(), keys, depth }
	}
}
""", [], ["Proofs", "Read"]),
}
# Harness code appended to each model's module, where it reaches the module's private items.
APPENDED = (HERE / "retained.rs", HERE / "history.rs")


def command(*args, cwd, **kwargs):
	return subprocess.run(args, cwd=cwd, check=True, **kwargs)


def source_file(member, destination):
	# The pinned Cargo build uses source files, while some repository links need Windows privileges.
	if member.issym() or member.islnk():
		return None
	return tarfile.data_filter(member, destination)


def replace_once(text, old, new, what):
	if text.count(old) != 1:
		raise ValueError(f"{what}: expected one {old!r}")
	return text.replace(old, new)


def split_step(text, name, by_ref):
	"""Split the model's `step` and `invariant` around the observation one replay returns, its
	rules reading that observation by reference, as a history model's invariant does."""
	machine = re.compile(
		r"(impl Machine for (\w+) \{\n\ttype Event = Op;\n\ttype Output = \(\);\n\n)"
		r"\tfn step\(&mut self, op: Op, _: &mut Vec<\(\)>\) -> Result<\(\), Disabled> \{\n(.*?)\n\t\}\n\n"
		r"\tfn invariant\(&self\) -> Result<\(\), &'static str> \{\n"
		r"\t\tlet (.+?) = replay\(&self\.ops\)\.ok_or\(\"HistoryReplays\"\)\?;\n(.*?)\n\t\}\n\}\n",
		re.DOTALL,
	)
	matches = list(machine.finditer(text))
	if len(matches) != 1 or matches[0][2] != name:
		raise ValueError(f"{name}: expected one Machine impl replaying in step and invariant")
	head, _, step, observation, rules = matches[0].groups()
	step = replace_once(step, "Some(_) => Ok(()),", "Some(observation) => Ok(observation),", f"{name} step")
	for old, new, count in by_ref:
		if rules.count(old) != count:
			raise ValueError(f"{name} rules: expected {count} of {old!r}")
		rules = rules.replace(old, new)
	split = f"""{head}\tfn step(&mut self, op: Op, _: &mut Vec<()>) -> Result<(), Disabled> {{
		self.attempt(op).map(drop)
	}}

	fn invariant(&self) -> Result<(), &'static str> {{
		let observation = replay(&self.ops).ok_or("HistoryReplays")?;
		self.rules(&observation)
	}}
}}

impl {name} {{
	/// Take `op` as `step` does, returning what the replay accepting it observed.
	fn observe(&mut self, op: Op) -> Result<Observation, Disabled> {{
{step}
	}}

	/// The rules `invariant` checks, on what a replay observed.
	fn rules(&self, {observation}: &Observation) -> Result<(), &'static str> {{
{rules}
	}}
}}
"""
	return text[:matches[0].start()] + split + text[matches[0].end():]


def harness_module(text, name, extra, by_ref, observed):
	# Leave out the gaps test and its helper, which search the model by the klaw API of its day.
	text = text.partition("/// Check every history of up to `depth` deliveries")[0]
	text = split_step(text, name, by_ref)
	text = replace_once(text, "use kla::{Disabled, Explore, Machine};", "use super::legacy::{Disabled, Explore, Machine};", name)
	for observed_type in observed:
		text = replace_once(text, f"\nstruct {observed_type} {{", f"\npub struct {observed_type} {{", name)
	# The pinned models predate `check` returning a report and `trace` becoming a method.
	text = text.replace("\t\tOk(stats) => stats,\n", "\t\tOk(report) => report.stats,\n")
	text = text.replace("violation.trace.replay()", "violation.trace().replay()")
	replay = re.compile(r"(fn replay\(ops: &\[Op\]\) -> Option<(.+)> \{\n)")
	found = replay.findall(text)
	if len(found) != 1:
		raise ValueError(f"{name}: expected one replay function")
	text = replay.sub(r"\1\tREPLAYS.fetch_add(1, Ordering::Relaxed);\n", text)
	text = replace_once(text, "\nenum Op {", "\npub enum Op {", name)
	text = replace_once(text, f"\nstruct {name} {{", f"\npub struct {name} {{", name)
	text = text.replace("\tfn new(depth:", "\tpub fn new(depth:")
	appended = "\n".join(path.read_text(encoding="utf-8").replace("MODEL", name) for path in APPENDED)
	return f"{text}\npub type Observation = {found[0][1]};\n{extra}\n{appended}"


def ungate(path, gate, item):
	"""Build a test-only producer call the models make into the library."""
	text = path.read_text(encoding="utf-8")
	path.write_text(replace_once(text, gate + item, '#[cfg(feature = "async")]\n' + item, path.name), encoding="utf-8")


def prepare(work):
	snapshot = work / f"moq-{MOQ}"
	if snapshot.exists():
		shutil.rmtree(snapshot)
	with urlopen(f"https://codeload.github.com/moq-dev/moq/tar.gz/{MOQ}") as response:
		with tarfile.open(fileobj=response, mode="r|gz") as tar:
			tar.extractall(work, filter=source_file)
	manifest = snapshot / "Cargo.toml"
	# The pinned MoQ revision imports kla. Keep that name for its models only.
	root = json.dumps(str(ROOT))
	manifest.write_text(replace_once(
		manifest.read_text(encoding="utf-8"), 'kla = "0.4.0"\n', f'kla = {{ package = "klaw", path = {root} }}\n', "Cargo.toml",
	), encoding="utf-8")
	moq = snapshot / "rs" / "moq-net"
	net = moq / "Cargo.toml"
	# The models build into the library for the harness to call.
	net.write_text(replace_once(
		net.read_text(encoding="utf-8"), "[dependencies]\n", "[dependencies]\nkla = { workspace = true }\n", "moq-net",
	), encoding="utf-8")
	model = moq / "src" / "model"
	modules = (model / "mod.rs").read_text(encoding="utf-8")
	(model / "legacy.rs").write_text(LEGACY.read_text(encoding="utf-8").replace("klaw::", "kla::"), encoding="utf-8")
	modules += '\n#[cfg(feature = "async")]\n#[doc(hidden)]\npub mod legacy;\n'
	for module, (name, extra, by_ref, observed) in MODELS.items():
		path = model / f"{module}_model.rs"
		text = harness_module(path.read_text(encoding="utf-8"), name, extra, by_ref, observed)
		path.write_text(text, encoding="utf-8")
		modules = replace_once(
			modules, f'#[cfg(all(test, feature = "async"))]\nmod {module}_model;',
			f'#[cfg(feature = "async")]\n#[doc(hidden)]\npub mod {module}_model;', "mod.rs",
		)
	(model / "mod.rs").write_text(modules, encoding="utf-8")
	test = '#[cfg(all(test, feature = "async"))]\n'
	ungate(model / "track" / "producer.rs", test, "\tpub(crate) fn create_group(")
	ungate(model / "track" / "producer.rs", test, "\tpub(crate) fn evict(")
	ungate(model / "track.rs", '#[cfg(any(test, feature = "fuzz"))]\n', "impl Info {\n\t/// A millisecond track")

	# A member of MoQ's workspace, so its crates inherit their settings and pinned lockfile.
	runner = snapshot / "rs" / "klaw-history-baseline"
	for name in ("src", "benches"):
		shutil.copytree(HERE / name, runner / name)
	(runner / "Cargo.toml").write_text(
		'[package]\nname = "klaw-history-baseline"\nversion = "0.0.0"\n'
		'edition = "2024"\npublish = false\n\n[dependencies]\n'
		f'klaw = {{ path = {root} }}\n'
		'moq-net = { path = "../moq-net", features = ["async"] }\n'
		f'mimalloc = {{ version = "={MIMALLOC}", optional = true }}\n\n'
		'[features]\n# Replace the system allocator, to show how much of a replay waits on it.\n'
		'mimalloc = ["dep:mimalloc"]\n\n'
		f'[dev-dependencies]\nswole = {{ git = "https://github.com/kixel-ai/swole", rev = "{SWOLE}" }}\n\n'
		'[[bench]]\nname = "replay"\nharness = false\n\n[lints]\n',
		encoding="utf-8",
	)
	return runner


def check_expected(results):
	"""Fail unless every listing the comparison wrote hashes as `expected.csv` records."""
	rows = []
	for path in sorted(results.glob("*.txt")):
		data = path.read_bytes()
		rows.append((path.name, data.count(b"\n"), hashlib.sha256(data).hexdigest()))
	expected = HERE / "expected.csv"
	with expected.open(newline="", encoding="utf-8") as file:
		want = [(name, int(lines), digest) for name, lines, digest in list(csv.reader(file))[1:]]
	if rows != want:
		for row in sorted(set(rows) ^ set(want)):
			print(f"{'got' if row in rows else 'expected'}: {row}", file=sys.stderr)
		raise SystemExit(f"listings differ from {expected.relative_to(ROOT)}")
	return rows


# What each timed run records, per benchmark, from swole's report.
MEASURES = (
	("seconds", "time", 1e-9), ("user_seconds", "user time", 1e-9), ("peak_rss_bytes", "max RSS", 1),
	("peak_heap_bytes", "peak_live_bytes", 1), ("allocations", "alloc_count", 1),
	("attempts", "attempts", 1), ("accepted", "accepted", 1), ("replays", "replays", 1),
)


def summarize(report, run, writer):
	"""Write one row a benchmark from one swole report."""
	benchmarks = json.loads(report.read_text(encoding="utf-8"))["benchmarks"]
	for name, measured in sorted(benchmarks.items()):
		head = measured["head"]
		case = re.search(r"::(\w+)(?:\[(.+)\])?$", name)
		row = [case[2] or case[1], run]
		for _, key, scale in MEASURES:
			value = head.get(key, {}).get("value")
			row.append("" if value is None else round(value * scale, 6) if scale != 1 else int(value))
		writer.writerow(row)


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, default=5, help="swole runs, each timing every benchmark (0 skips timing)")
	parser.add_argument("--write-expected", action="store_true", help="record the listings as expected.csv")
	parser.add_argument("--benchmarks", type=re.compile, help="time only the benchmarks whose names this regex finds")
	parser.add_argument("--mimalloc", action="store_true", help="time with mimalloc as the global allocator")
	args = parser.parse_args()
	if args.runs < 0:
		parser.error("--runs must not be negative")
	work = ROOT / ".tmp" / "klaw-history-baseline"
	work.mkdir(parents=True, exist_ok=True)
	work = work.resolve()
	runner = prepare(work)
	target = work / "target"
	results = work / "results"
	if results.exists():
		shutil.rmtree(results)
	env = dict(os.environ, CARGO_TARGET_DIR=str(target))
	command("cargo", "run", "--release", "--bin", "compare", "--", results, cwd=runner, env=env, stdout=sys.stderr)
	if args.write_expected:
		with (HERE / "expected.csv").open("w", newline="", encoding="utf-8") as file:
			writer = csv.writer(file, lineterminator="\n")
			writer.writerow(("listing", "lines", "sha256"))
			for path in sorted(results.glob("*.txt")):
				data = path.read_bytes()
				writer.writerow((path.name, data.count(b"\n"), hashlib.sha256(data).hexdigest()))
	check_expected(results)
	if args.runs == 0:
		return
	swole = ("nix", "run", f"github:kixel-ai/swole/{SWOLE}", "--")
	features = ("--features", "mimalloc") if args.mimalloc else ()
	chosen = ()
	if args.benchmarks:
		listed = command(
			*swole, "list", "--", "-p", "klaw-history-baseline", *features,
			cwd=runner, env=env, stdout=subprocess.PIPE, text=True,
		)
		names = [name for name in listed.stdout.splitlines() if args.benchmarks.search(name)]
		if not names:
			raise SystemExit(f"no benchmark matches {args.benchmarks.pattern!r}")
		(work / "benchmarks.txt").write_text("".join(f"{name}\n" for name in names), encoding="utf-8")
		chosen = ("--benchmarks", work / "benchmarks.txt")
	writer = csv.writer(sys.stdout, lineterminator="\n")
	writer.writerow(("case", "run", *(name for name, _, _ in MEASURES)))
	for run in range(1, args.runs + 1):
		report = work / f"swole-{run}.json"
		command(
			*swole, "bench", "--report", report, *chosen,
			"--", "-p", "klaw-history-baseline", *features, cwd=runner, env=env, stdout=sys.stderr,
		)
		summarize(report, run, writer)
		sys.stdout.flush()


if __name__ == "__main__":
	main()
