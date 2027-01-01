#!/usr/bin/env python3
"""Compare klaw against stateright and TLC on the same models, one fresh process per sample."""

import argparse
import csv
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from statistics import median
import time
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MODELS = HERE / "models"
STATERIGHT = "0.31.0"

CASES = {
	"credit-live": 41_622,
	"credit-streams": 296_373,
	"credit-four": 10_969_374,
	"abp": 810_000,
	# Histories, not states: 985, checked 1,000 times over, as one check takes half a millisecond.
	"async-sem": 985_000,
	# The same histories, each under a key of its own.
	"async-sem-keyed": 985_000,
	# Five tasks' histories, merged by a key into 13,096, checked 30 times over.
	"async-sem-merged": 392_880,
}
# Only klaw polls real futures.
HISTORY_CASES = ("async-sem", "async-sem-keyed", "async-sem-merged")

RUST_TOOLS = (
	"klaw-check-1",
	"klaw-check-8",
	"klaw-live-1",
	"klaw-live-8",
	"stateright-1",
	"stateright-8",
)
HISTORY_TOOLS = ("klaw-history-1",)

TLC_CASES = {
	"credit-live": "SendCreditLive.cfg",
	"credit-streams": "SendCreditStreams.cfg",
}

TLC_TOOLS = (
	"tlc-safety-1",
	"tlc-safety-8",
	"tlc-live-1",
	"tlc-live-8",
)


# What `runner.rs` starts each search with.
CHECKER = "klaw::checker(model)"


def command(*args, cwd, **kwargs):
	return subprocess.run(args, cwd=cwd, check=True, **kwargs)


def external(lock):
	"""Return each package `lock` takes from outside this repository, pinned to its version and source."""
	packages = tomllib.loads(lock.read_text(encoding="utf-8"))["package"]
	return {(package["name"], package["version"], package["source"]) for package in packages if "source" in package}


def merge_pins(lock, klaw, stateright):
	"""Seed a cross-checker's lock with both dependency trees."""
	shared = {package[:2] for package in external(stateright)}
	# Each entry whole, since a checksum left out fails a locked build.
	entries = [
		entry for entry in klaw.read_text(encoding="utf-8").split("[[package]]")[1:]
		if (package := tomllib.loads(entry)).get("source") and (package["name"], package["version"]) not in shared
	]
	lock.write_text("\n[[package]]".join((stateright.read_text(encoding="utf-8"), *entries)), encoding="utf-8")


def prepare_rust(work, root=ROOT, checker=CHECKER, *, stateright=False):
	runner = work / "runner"
	# Afresh, so no source an earlier checkout left here is built.
	shutil.rmtree(runner / "src", ignore_errors=True)
	shutil.copytree(MODELS, runner / "src", ignore=shutil.ignore_patterns("*.tla", "*.cfg"))
	shutil.copyfile(HERE / ("main.rs" if stateright else "klaw_only.rs"), runner / "src" / "main.rs")
	source = runner / "src" / "runner.rs"
	text = source.read_text(encoding="utf-8")
	if text.count(CHECKER) != 2:
		raise ValueError(f"{source}: expected {CHECKER} twice")
	source.write_text(text.replace(CHECKER, checker), encoding="utf-8")
	rival = f'stateright = "={STATERIGHT}"\n' if stateright else ""
	(runner / "Cargo.toml").write_text(
		'[package]\nname = "klaw-compare"\nversion = "0.0.0"\n'
		'edition = "2024"\npublish = false\n\n[dependencies]\n'
		f'klaw = {{ path = {json.dumps(str(root))} }}\n{rival}\n[workspace]\n'
		'\n[profile.dev.package.klaw]\nopt-level = 3\n',
		encoding="utf-8",
	)
	lock = runner / "Cargo.lock"
	klaw = root / "Cargo.lock"
	pins = external(klaw)
	if stateright:
		merge_pins(lock, klaw, HERE / "Cargo.lock")
		pins |= external(HERE / "Cargo.lock")
	else:
		shutil.copyfile(klaw, lock)
	# Add the local packages, refusing any external dependency the selected locks don't pin.
	command("cargo", "update", "--workspace", cwd=runner)
	if strays := external(lock) - pins:
		raise ValueError(f"unlocked runner dependencies: {sorted(strays)}")
	return runner


def build(runner, profile="release"):
	target = runner.parent / "target"
	env = dict(os.environ, CARGO_PROFILE_DEV_DEBUG="0") if profile == "dev" else None
	command("cargo", "build", "--locked", "--profile", profile, "--target-dir", target, cwd=runner, env=env)
	return target / ("debug" if profile == "dev" else profile) / "klaw-compare"


def prepare_tla(work):
	tla_dir = work / "tla"
	tla_dir.mkdir(parents=True, exist_ok=True)
	for name in ("SendCredit.tla", "SendCreditQuiets.tla", *TLC_CASES.values()):
		shutil.copyfile(MODELS / name, tla_dir / name)
	for name in TLC_CASES.values():
		# The spec's configs check the rules klaw's `check` does. klaw's `live` checks `Quiets` too.
		live = (MODELS / name).read_text(encoding="utf-8")
		for old, new in (("SPECIFICATION Spec\n", "SPECIFICATION LiveSpec\n"), ("PROPERTIES\n", "PROPERTIES\n    Quiets\n")):
			if live.count(old) != 1:
				raise ValueError(f"{name}: expected one {old.strip()!r}")
			live = live.replace(old, new)
		(tla_dir / name.replace(".cfg", ".quiets.cfg")).write_text(live, encoding="utf-8")
	return tla_dir


def measure_rust(binary, case, tool):
	start = time.perf_counter()
	result = command(binary, case, tool, cwd=binary.parent, stdout=subprocess.PIPE, text=True)
	wall = time.perf_counter() - start
	verdict, states, seconds, peak_bytes, own_bytes = result.stdout.strip().split(",")
	states, peak_bytes, own_bytes = int(states), int(peak_bytes), int(own_bytes)
	seconds = float(seconds)
	if verdict != "pass" or states <= 0 or not math.isfinite(seconds) or seconds <= 0 or min(peak_bytes, own_bytes) <= 0:
		raise ValueError(f"invalid measurement for {case}/{tool}")
	return states, wall, seconds, peak_bytes, own_bytes


def measure_tlc(tla_dir, case, tool):
	workers = "8" if tool.endswith("-8") else "1"
	live = "live" in tool
	cfg = TLC_CASES[case].replace(".cfg", ".quiets.cfg" if live else ".cfg")
	meta = tla_dir / f"states-{case}-{tool}-{os.getpid()}"
	if meta.exists():
		shutil.rmtree(meta)
	cmd = [
		"tlc",
		"-workers",
		workers,
		"-deadlock",
		"-cleanup",
		# Report its own time in milliseconds rather than whole seconds.
		"-tool",
		"-nowarning",
		"-metadir",
		str(meta),
		"-config",
		cfg,
		"SendCreditQuiets.tla" if live else "SendCredit.tla",
	]
	start = time.perf_counter()
	proc = subprocess.Popen(cmd, cwd=tla_dir, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
	output = proc.stdout.read()
	_, status, rusage = os.wait4(proc.pid, 0)
	seconds = time.perf_counter() - start
	if meta.exists():
		shutil.rmtree(meta, ignore_errors=True)
	if not os.WIFEXITED(status) or os.WEXITSTATUS(status) != 0:
		raise RuntimeError(f"tlc failed for {case}/{tool}:\n{output}")
	matches = re.findall(r"([0-9,]+)\s+distinct states found", output)
	if not matches:
		raise ValueError(f"could not parse TLC state count for {case}/{tool}:\n{output}")
	states = int(matches[-1].replace(",", ""))
	# TLC checks an action property such as `Progress` as a rule, building no graph to search for a cycle.
	if ("Checking temporal properties for the complete state space" in output) != live:
		raise ValueError(f"{case}/{tool}: TLC {'checked no' if live else 'checked a'} temporal property:\n{output}")
	own = re.findall(r"^Finished in (\d+)ms at", output, re.MULTILINE)
	if len(own) != 1:
		raise ValueError(f"could not parse TLC's own time for {case}/{tool}:\n{output}")
	# Linux ru_maxrss is in KiB.
	peak_bytes = rusage.ru_maxrss * 1024
	return states, seconds, int(own[0]) / 1000, peak_bytes


def scaling(binary, runs, writer):
	case = "credit-four"
	writer.writerow((
		"case", "checker", "run", "verdict", "states", "steps", "inline_bytes",
		"seconds", "states_per_second", "peak_rss_bytes", "peak_bytes_per_state",
	))
	for run in range(1, runs + 1):
		for threads in (1, 2, 4, 8):
			result = command(binary, "--scaling", str(threads), cwd=binary.parent, stdout=subprocess.PIPE, text=True)
			verdict, states, steps, size, seconds, peak = result.stdout.strip().split(",")
			states, steps, size, peak = map(int, (states, steps, size, peak))
			seconds = float(seconds)
			if (verdict, states, steps) != ("pass", CASES[case], 35_233_128) or min(size, seconds, peak) <= 0:
				raise ValueError(f"invalid scaling measurement for {threads} threads: {result.stdout}")
			writer.writerow((
				case, f"threads-{threads}", run, verdict, states, steps, size,
				seconds, states / seconds, peak, peak / states,
			))
			sys.stdout.flush()


BASE = "0496f9457a9b4fa1eb22375ac6869744c4c4a71b"
# BASE matches states by `Eq` unless told to hash, which takes more time and memory than this checkout could
# regress by. Use CHECKER again once BASE is a revision that always hashes.
BASE_CHECKER = f"{CHECKER}.fingerprint().assume_sound()"
RUNS = 5
# RSS here excludes mapped files, whose resident pages vary between identical binaries.
# Four-group liveness varies by about 1% between pairs, so its tighter bound catches a sustained +12%.
MAX_RSS = 1.15
MAX_RSS_CREDIT_FOUR = 1.10
MIN_RATE = 0.80
# Every entry gates throughput. None keeps RSS in the report only.
REGRESSIONS = {
	"release": {
		("credit-live", "klaw-check-1"): MAX_RSS,
		# On the smaller safety run, worker buffers overlap too variably to gate RSS.
		("credit-streams", "klaw-check-8"): None,
		("credit-streams", "klaw-live-8"): MAX_RSS,
		("credit-four", "klaw-check-8"): MAX_RSS_CREDIT_FOUR,
		("credit-four", "klaw-live-8"): MAX_RSS_CREDIT_FOUR,
		("abp", "klaw-live-8"): MAX_RSS,
		**{(case, tool): MAX_RSS for case in HISTORY_CASES for tool in HISTORY_TOOLS},
	},
	"dev": {("credit-live", "klaw-check-1"): None},
}


def compare(pairs, max_rss=MAX_RSS):
	"""Gate on paired medians, allowing one RSS reversal and no timing reversals."""
	if len(pairs) != RUNS:
		raise ValueError("incomplete benchmark")
	rss = [head[1] / base[1] for base, head in pairs]
	rate = [head[0] / base[0] for base, head in pairs]
	failures = []
	if max_rss is not None and median(rss) > max_rss and sum(ratio > 1 for ratio in rss) >= RUNS - 1:
		failures.append("peak RSS")
	if median(rate) <= MIN_RATE and max(rate) < 1:
		failures.append("throughput")
	return dict(
		max_rss_ratio=max_rss, rss_ratio=median(rss), rss_range=[min(rss), max(rss)],
		throughput_ratio=median(rate), throughput_range=[min(rate), max(rate)],
		failures=failures,
	)


def regress():
	out = ROOT / ".tmp" / "bench-regress"
	out.mkdir(parents=True, exist_ok=True)
	for name in ("samples.csv", "summary.json"):
		(out / name).unlink(missing_ok=True)
	work = ROOT / ".tmp" / "klaw-regress"
	source = work / "base"
	if source.exists():
		shutil.rmtree(source)
	source.mkdir(parents=True)
	archive = subprocess.check_output(["git", "archive", BASE, "Cargo.toml", "Cargo.lock", "src"], cwd=ROOT)
	# A new pin may be older than a cached build. Give its sources fresh mtimes for Cargo.
	subprocess.run(["tar", "-xm", "-C", source], input=archive, check=True)
	runners = {"base": prepare_rust(work / "baseline", source, BASE_CHECKER), "head": prepare_rust(work / "candidate")}
	binaries = {profile: {rev: build(runner, profile) for rev, runner in runners.items()} for profile in REGRESSIONS}
	measure_pairs(binaries, out)


def trials(profile, case, tool, binaries, samples):
	writer = csv.writer(samples)
	for trial in range(1, RUNS + 1):
		pair = {}
		for rev in (("base", "head") if trial % 2 else ("head", "base")):
			count, _, seconds, _, peak = measure_rust(binaries[rev], case, tool)
			if count != CASES[case]:
				raise ValueError(f"{rev} {profile} {case}/{tool}: expected {CASES[case]} states, got {count}")
			pair[rev] = count / seconds, peak
			writer.writerow((case, tool, trial, rev, count, *pair[rev], profile))
			samples.flush()
		yield pair["base"], pair["head"]


def measure_pairs(binaries, out):
	results = {}
	with (out / "samples.csv").open("w", newline="") as samples:
		csv.writer(samples).writerow(("case", "tool", "run", "revision", "states", "states_per_second", "peak_own_rss_bytes", "profile"))
		samples.flush()
		for profile, cases in REGRESSIONS.items():
			for (case, tool), max_rss in cases.items():
				key = f"{case}/{tool}" if profile == "release" else f"{profile}/{case}/{tool}"
				pairs = trials(profile, case, tool, binaries[profile], samples)
				results[key] = compare(list(pairs), max_rss)
				print(key, results[key], flush=True)
	summary = dict(
		baseline=BASE,
		max_rss_ratio=MAX_RSS,
		case_max_rss_ratio={"credit-four": MAX_RSS_CREDIT_FOUR},
		min_rate_ratio=MIN_RATE,
		results=results,
	)
	(out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
	if any(result["failures"] for result in results.values()):
		sys.exit("benchmark regression (head/base ratios above)")


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, default=RUNS)
	mode = parser.add_mutually_exclusive_group()
	mode.add_argument("--case", choices=CASES, action="append")
	mode.add_argument("--regress", action="store_true", help="compare klaw with the pinned nightly baseline")
	mode.add_argument("--scaling", action="store_true", help="emit scaling.csv for credit-four on 1, 2, 4 and 8 threads")
	parser.add_argument("--skip-tlc", action="store_true")
	args = parser.parse_args()
	if args.runs < 1:
		parser.error("--runs must be positive")
	if sys.platform != "linux":
		parser.error("this comparison harness measures Linux VmHWM and wait4 ru_maxrss")
	if args.regress:
		if not args.skip_tlc or args.runs != RUNS:
			parser.error(f"--regress requires --skip-tlc and {RUNS} runs")
		return regress()
	work = ROOT / ".tmp" / "klaw-compare"
	writer = csv.writer(sys.stdout, lineterminator="\n")
	if args.scaling:
		return scaling(build(prepare_rust(work)), args.runs, writer)

	cases = args.case or CASES
	have_tlc = not args.skip_tlc and any(case in TLC_CASES for case in cases)
	if have_tlc and shutil.which("tlc") is None:
		parser.error("tlc is not on PATH; pass --skip-tlc to leave it out")
	tools_by_case = [(case, HISTORY_TOOLS if case in HISTORY_CASES else RUST_TOOLS) for case in cases]
	stateright = any(tool.startswith("stateright-") for _, tools in tools_by_case for tool in tools)
	binary = build(prepare_rust(work, stateright=stateright))
	tla_dir = prepare_tla(work) if have_tlc else None

	writer.writerow(("case", "tool", "run", "states", "wall_seconds", "search_seconds", "states_per_second", "peak_rss_bytes", "peak_bytes_per_state"))
	for case, rust_tools in tools_by_case:
		tools = list(rust_tools)
		if have_tlc and case in TLC_CASES:
			tools.extend(TLC_TOOLS)
		for run in range(args.runs):
			order = tools[run % len(tools) :] + tools[: run % len(tools)]
			for tool in order:
				if tool.startswith("tlc-"):
					states, wall, search, peak_bytes = measure_tlc(tla_dir, case, tool)
				else:
					states, wall, search, peak_bytes, _ = measure_rust(binary, case, tool)
				if states != CASES[case]:
					raise ValueError(f"{case}/{tool}: expected {CASES[case]} states, got {states}")
				writer.writerow((case, tool, run + 1, states, f"{wall:.6f}", f"{search:.6f}", f"{states / search:.1f}", peak_bytes, f"{peak_bytes / states:.1f}"))
				sys.stdout.flush()


if __name__ == "__main__":
	main()
