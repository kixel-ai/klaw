#!/usr/bin/env python3
"""Compare klaw against stateright and TLC on the same models, one fresh process per sample."""

import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
from statistics import median
from tempfile import TemporaryDirectory, mkdtemp
import time
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
MODELS = HERE / "models"
STATERIGHT = "0.31.0"
LIB_RS = "pub mod abp;\npub mod async_sem;\npub mod runner;\npub mod send_credit;\n"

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
# Opt-in 100M+ state scale workloads, excluded from default runs and nightly regression checks.
SCALE_CASES = {
	"credit-five-live": 130_416_327,
}
ALL_CASES = CASES | SCALE_CASES
# Only klaw polls real futures.
HISTORY_CASES = ("async-sem", "async-sem-keyed", "async-sem-merged")

KLAW_TOOLS = (
	"klaw-check-1",
	"klaw-check-8",
	"klaw-live-1",
	"klaw-live-8",
)
RUST_TOOLS = KLAW_TOOLS + ("stateright-1", "stateright-8")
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

BUILD_ENV_VARS = frozenset((
	"AR", "CC", "CFLAGS", "CXX", "CXXFLAGS", "LD", "LDFLAGS", "PATH",
	"CARGO_BUILD_RUSTC", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER",
	"CARGO_BUILD_RUSTFLAGS", "CARGO_BUILD_TARGET", "CARGO_ENCODED_RUSTFLAGS",
	"CARGO_INCREMENTAL", "NIX_BINTOOLS", "NIX_CC", "NIX_HARDENING_ENABLE",
	"RUSTC", "RUSTC_BOOTSTRAP", "RUSTC_LINKER", "RUSTC_WORKSPACE_WRAPPER",
	"RUSTC_WRAPPER", "RUSTFLAGS",
))
BUILD_ENV_PREFIXES = (
	"CARGO_PROFILE_", "CARGO_TARGET_", "CARGO_UNSTABLE_",
	"CARGO_PATCH_", "CARGO_SOURCE_", "NIX_CFLAGS", "NIX_LDFLAGS",
)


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


def prepare_rust(work, root=ROOT, *, stateright=False, heap=False):
	if stateright and heap:
		raise ValueError("heap measurement binary is klaw-only")
	# Cargo resolves relative dependencies and discovers configs from the physical working directory.
	runner = (work / "runner").resolve()
	root = root.resolve()
	# Afresh, so no source an earlier checkout left here is built.
	shutil.rmtree(runner / "src", ignore_errors=True)
	shutil.copytree(MODELS, runner / "src")
	(runner / "src" / "lib.rs").write_text(LIB_RS, encoding="utf-8")
	shutil.copyfile(HERE / ("main.rs" if stateright else "klaw_only.rs"), runner / "src" / "main.rs")
	heap_bin = ""
	if heap:
		shutil.copyfile(HERE / "klaw_heap.rs", runner / "src" / "klaw_heap.rs")
		heap_bin = '\n[[bin]]\nname = "klaw-compare-heap"\npath = "src/klaw_heap.rs"\n'
	rival = f'stateright = "={STATERIGHT}"\n' if stateright else ""
	(runner / "Cargo.toml").write_text(
		'[package]\nname = "klaw-compare"\nversion = "0.0.0"\n'
		'edition = "2024"\npublish = false\n'
		'\n[lib]\npath = "src/lib.rs"\n'
		'\n[[bin]]\nname = "klaw-compare"\npath = "src/main.rs"\n'
		f'{heap_bin}\n[dependencies]\n'
		f'klaw = {{ path = {json.dumps(os.path.relpath(root, runner))} }}\n{rival}\n[workspace]\n'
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


def build(runner, profile="release", *, target=None, heap=False):
	output = runner.parent / "target"
	args = ["cargo", "build", "--locked", "--profile", profile, "--bins", "--target-dir", output]
	env = os.environ.copy()
	if profile == "dev":
		env["CARGO_PROFILE_DEV_DEBUG"] = "0"
	if target:
		# Both halves of a local pair use the native compiler and triple we probed.
		env["RUSTC"] = compiler()
		args.extend(["--target", target])
		output /= target
	command(*args, cwd=runner, env=env)
	bin_dir = output / ("debug" if profile == "dev" else profile)
	if heap:
		return {"time": bin_dir / "klaw-compare", "heap": bin_dir / "klaw-compare-heap"}
	return bin_dir / "klaw-compare"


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


def measure_rust(binary, case, tool, *, expect_metric="vmhwm"):
	start = time.perf_counter()
	result = command(binary, case, tool, cwd=binary.parent, stdout=subprocess.PIPE, text=True)
	wall = time.perf_counter() - start
	fields = result.stdout.strip().split(",")
	if len(fields) != 5:
		raise ValueError(f"invalid measurement format for {case}/{tool}: {result.stdout!r}")
	verdict, states, seconds, peak_bytes, metric = fields
	states, peak_bytes = int(states), int(peak_bytes)
	seconds = float(seconds)
	if verdict != "pass" or states <= 0 or not math.isfinite(seconds) or seconds <= 0 or peak_bytes <= 0:
		raise ValueError(f"invalid measurement for {case}/{tool}")
	if metric != expect_metric:
		raise ValueError(f"peak metric mismatch for {case}/{tool}: expected {expect_metric!r}, got {metric!r}")
	return states, wall, seconds, peak_bytes, metric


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


BASE = "e9ea87161c48a4c9a4b59d764912b359e2d8620b"
RUNS = 5
# Serial and smaller workloads gate exact live heap bytes (`PeakAlloc`) in a dedicated binary so
# throughput runs pay zero allocator overhead and small peaks avoid Linux THP and percpu_counter
# noise. Large multi-worker runs (`credit-four`, eight-thread `abp`) stay on OS `VmHWM` from the
# uninstrumented binary to keep OS-level RSS/arena/fragmentation coverage without extra runs.
MAX_MEMORY = 1.15
MAX_MEMORY_CREDIT_FOUR = 1.10
MIN_RATE = 0.80


def memory_metric(case, tool):
	"""Return the gated peak-memory metric for `(case, tool)`: `'vmhwm'` or `'heap'`."""
	if case == "credit-four" or case in SCALE_CASES or (case == "abp" and tool.endswith("-8")):
		return "vmhwm"
	return "heap"


# Every entry gates throughput. None keeps peak memory in the report only.
REGRESSIONS = {
	"release": {
		("credit-live", "klaw-check-1"): MAX_MEMORY,
		("credit-streams", "klaw-check-8"): MAX_MEMORY,
		("credit-streams", "klaw-live-8"): MAX_MEMORY,
		("credit-four", "klaw-check-8"): MAX_MEMORY_CREDIT_FOUR,
		("credit-four", "klaw-live-8"): MAX_MEMORY_CREDIT_FOUR,
		("abp", "klaw-live-8"): MAX_MEMORY,
		**{(case, tool): MAX_MEMORY for case in HISTORY_CASES for tool in HISTORY_TOOLS},
	},
	"dev": {("credit-live", "klaw-check-1"): None},
}


def ratios(pairs):
	rate = [head[0] / base[0] for base, head in pairs]
	memory = [head[1] / base[1] for base, head in pairs]
	rss = [head[2] / base[2] for base, head in pairs]
	return rate, memory, rss


def compare(pairs, max_memory=MAX_MEMORY, metric="heap"):
	"""Gate on paired medians, allowing one peak-memory reversal and no timing reversals."""
	if len(pairs) != RUNS:
		raise ValueError("incomplete benchmark")
	rate, memory, rss = ratios(pairs)
	failures = []
	if max_memory is not None and median(memory) > max_memory and sum(ratio > 1 for ratio in memory) >= RUNS - 1:
		failures.append("peak heap" if metric == "heap" else "peak RSS")
	if median(rate) <= MIN_RATE and max(rate) < 1:
		failures.append("throughput")
	return dict(
		memory_metric=metric,
		max_memory_ratio=max_memory, memory_ratio=median(memory), memory_range=[min(memory), max(memory)],
		rss_ratio=median(rss), rss_range=[min(rss), max(rss)],
		throughput_ratio=median(rate), throughput_range=[min(rate), max(rate)],
		failures=failures,
	)


def extract(base, source):
	archive = subprocess.check_output(["git", "archive", base, "Cargo.toml", "Cargo.lock", "src"], cwd=ROOT)
	# A new pin may be older than a cached build. Give its sources fresh mtimes for Cargo.
	subprocess.run(["tar", "-xm", "-C", source], input=archive, check=True)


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
	extract(BASE, source)
	runners = {
		"base": prepare_rust(work / "baseline", source, heap=True),
		"head": prepare_rust(work / "candidate", heap=True),
	}
	binaries = {
		profile: {rev: build(runner, profile, heap=True) for rev, runner in runners.items()}
		for profile in REGRESSIONS
	}
	measure_pairs(binaries, out)


def trials(profile, case, tool, binaries, samples=None, runs=RUNS):
	writer = csv.writer(samples) if samples is not None else None
	metric = memory_metric(case, tool)
	for trial in range(1, runs + 1):
		order = ("base", "head") if trial % 2 else ("head", "base")
		# Run the uninstrumented throughput pair back-to-back so load drift does not split timing
		# and throughput pays zero allocator overhead. Large multi-worker cases also gate its VmHWM.
		timing = {}
		for rev in order:
			count, _, seconds, peak_rss, _ = measure_rust(
				binaries[rev]["time"], case, tool, expect_metric="vmhwm"
			)
			if count != ALL_CASES[case]:
				raise ValueError(f"{rev} {profile} {case}/{tool}: expected {ALL_CASES[case]} states, got {count}")
			timing[rev] = (count, count / seconds, peak_rss)
			if metric == "vmhwm" and writer:
				writer.writerow((case, tool, trial, rev, count, count / seconds, metric, peak_rss, peak_rss, profile))
				samples.flush()
		if metric == "vmhwm":
			yield (timing["base"][1], timing["base"][2], timing["base"][2]), (timing["head"][1], timing["head"][2], timing["head"][2])
			continue
		heap = {}
		for rev in order:
			count, _, _, peak_heap, _ = measure_rust(
				binaries[rev]["heap"], case, tool, expect_metric="heap"
			)
			if count != ALL_CASES[case]:
				raise ValueError(f"{rev} {profile} {case}/{tool} (heap): expected {ALL_CASES[case]} states, got {count}")
			heap[rev] = peak_heap
			if writer:
				states, rate, peak_rss = timing[rev]
				writer.writerow((case, tool, trial, rev, states, rate, metric, peak_heap, peak_rss, profile))
				samples.flush()
		yield (timing["base"][1], heap["base"], timing["base"][2]), (timing["head"][1], heap["head"], timing["head"][2])


def measure_pairs(binaries, out):
	results = {}
	with (out / "samples.csv").open("w", newline="") as samples:
		csv.writer(samples).writerow((
			"case", "tool", "run", "revision", "states", "states_per_second",
			"memory_metric", "peak_memory_bytes", "peak_rss_bytes", "profile",
		))
		samples.flush()
		for profile, cases in REGRESSIONS.items():
			for (case, tool), max_memory in cases.items():
				key = f"{case}/{tool}" if profile == "release" else f"{profile}/{case}/{tool}"
				metric = memory_metric(case, tool)
				pairs = trials(profile, case, tool, binaries[profile], samples)
				results[key] = compare(list(pairs), max_memory, metric=metric)
				print(key, results[key], flush=True)
	summary = dict(
		baseline=BASE,
		max_memory_ratio=MAX_MEMORY,
		case_max_memory_ratio={"credit-four": MAX_MEMORY_CREDIT_FOUR},
		min_rate_ratio=MIN_RATE,
		results=results,
	)
	(out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
	if any(result["failures"] for result in results.values()):
		sys.exit("benchmark regression (head/base ratios above)")


def compiler():
	return os.environ.get("RUSTC") or os.environ.get("CARGO_BUILD_RUSTC") or "rustc"


def cargo_configs(runner):
	"""Cargo searches from its working directory to /, then CARGO_HOME. Includes are relative to the file."""
	home = runner / (os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
	configs = {}

	def read(path):
		if path in configs or not path.is_file():
			return
		text = path.read_text(encoding="utf-8")
		configs[path] = text
		config = tomllib.loads(text)
		# A lock cannot identify edits to a dependency redirected into another working tree.
		patches = (dep for group in config.get("patch", {}).values() for dep in group.values())
		sources = config.get("source", {}).values()
		if (
			config.get("paths")
			or any(isinstance(dep, dict) and "path" in dep for dep in patches)
			or any(isinstance(src, dict) and ("directory" in src or "local-registry" in src) for src in sources)
		):
			raise ValueError(f"{path}: --pair cannot cache mutable Cargo path overrides")
		for include in config.get("include", []):
			read(path.parent / (include if isinstance(include, str) else include["path"]))

	for directory in [*(path / ".cargo" for path in (runner, *runner.parents)), home]:
		for name in ("config", "config.toml"):
			read(directory / name)
	return {str(path): text for path, text in configs.items()}


def build_env(profile):
	env = {}
	for key, value in os.environ.items():
		if key == "CARGO_TARGET_DIR":
			continue
		if key in BUILD_ENV_VARS or key.startswith(BUILD_ENV_PREFIXES):
			if (key.startswith("CARGO_PATCH_") and key.endswith("_PATH")) or (
				key.startswith("CARGO_SOURCE_") and key.endswith(("_DIRECTORY", "_LOCAL_REGISTRY"))
			):
				raise ValueError(f"{key}: --pair cannot cache mutable Cargo path overrides")
			env[key] = value
	if profile == "dev":
		# `build()` always overrides `CARGO_PROFILE_DEV_DEBUG=0` for `dev`.
		env["CARGO_PROFILE_DEV_DEBUG"] = "0"
	return env


def cache_key(runner, base, target, profile, rustc, cargo):
	# Hash the exact source snapshot Cargo sees, including the chosen entry points.
	files = [runner / "Cargo.toml", runner / "Cargo.lock", *(runner / "src").rglob("*")]
	hashes = {
		str(path.relative_to(runner)): hashlib.sha256(path.read_bytes()).hexdigest()
		for path in files if path.is_file()
	}
	inputs = [base, target, profile, rustc, cargo, hashes, build_env(profile), cargo_configs(runner)]
	return hashlib.sha256(json.dumps(inputs, sort_keys=True).encode()).hexdigest()


def cached_baseline(cache, runner, base, target, rustc, profile="release"):
	cargo = subprocess.check_output(["cargo", "-Vv"], cwd=runner, text=True)
	key = cache_key(runner, base, target, profile, rustc, cargo)
	entry = cache / key
	bins = {"time": entry / "klaw-compare", "heap": entry / "klaw-compare-heap"}
	if all(path.is_file() for path in bins.values()):
		print(f"baseline cache hit {key}", file=sys.stderr)
		return bins
	print(f"baseline cache miss {key}", file=sys.stderr)
	source = runner.parent / "base"
	shutil.rmtree(source)
	source.mkdir()
	extract(base, source)
	built = build(runner, profile, target=target, heap=True)
	if key != cache_key(runner, base, target, profile, rustc, cargo):
		raise ValueError("baseline inputs changed during the build")
	# Publish both binaries atomically on this filesystem so concurrent readers never see half an entry.
	cache.mkdir(parents=True, exist_ok=True)
	staging = Path(mkdtemp(prefix=f".staging-{key[:12]}-", dir=cache))
	try:
		for name, src in (("klaw-compare", built["time"]), ("klaw-compare-heap", built["heap"])):
			os.link(src, staging / name)
		os.rename(staging, entry)
	except OSError:
		shutil.rmtree(staging, ignore_errors=True)
		if not all(path.is_file() for path in bins.values()):
			raise
	return bins


def pair(ref, tools_by_case, runs, profile="release"):
	revision = ["merge-base", "HEAD", "origin/main"] if ref is None else [
		"rev-parse", "--verify", "--end-of-options", f"{ref}^{{commit}}",
	]
	base = subprocess.check_output(["git", *revision], cwd=ROOT, text=True).strip()
	print(f"baseline {base} vs working tree (profile: {profile}, pairs: {runs})", file=sys.stderr)
	work = ROOT / ".tmp" / "klaw-regress"
	work.mkdir(parents=True, exist_ok=True)
	with TemporaryDirectory(dir=work) as directory:
		local = Path(directory)
		source = local / "base"
		# Cargo can resolve the runner lock with just the committed manifests and a library target.
		# Extract the actual sources only on a miss, replacing this placeholder before any build.
		(source / "src").mkdir(parents=True)
		(source / "src/lib.rs").touch()
		for name in ("Cargo.toml", "Cargo.lock"):
			(source / name).write_bytes(subprocess.check_output(["git", "show", f"{base}:{name}"], cwd=ROOT))
		runner = prepare_rust(local, source, heap=True)
		rustc = subprocess.check_output([compiler(), "-vV"], cwd=runner, text=True)
		target = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
		baseline = cached_baseline(work / "bins", runner, base, target, rustc, profile=profile)
		head = build(prepare_rust(local / "head", heap=True), profile, target=target, heap=True)
		report_pairs({"base": baseline, "head": head}, tools_by_case, runs, profile=profile)


def report_pairs(binaries, tools_by_case, runs, profile="release"):
	print(f"Median head/base ratios ({profile}, diagnostic only)")
	print(f"{'case':<20} {'tool':<16} {'throughput':>12} {'peak VmHWM':>12} {'peak heap':>10}")
	for case, tools in tools_by_case:
		for tool in tools:
			metric = memory_metric(case, tool)
			pairs = list(trials(profile, case, tool, binaries, runs=runs))
			rate, memory, rss = ratios(pairs)
			heap_col = f"{median(memory):10.3f}" if metric == "heap" else f"{'-':>10}"
			print(f"{case:<20} {tool:<16} {median(rate):12.3f} {median(rss):12.3f} {heap_col}", flush=True)


def main(argv=None):
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, help="samples per tool (default 5, or 3 with --pair)")
	mode = parser.add_mutually_exclusive_group()
	mode.add_argument("--pair", action="store_true", help="compare selected klaw cases against a local Git revision")
	mode.add_argument("--regress", action="store_true", help="compare klaw with the pinned nightly baseline")
	mode.add_argument("--scaling", action="store_true", help="emit scaling.csv for credit-four on 1, 2, 4 and 8 threads")
	mode.add_argument("--scale", action="store_true", help="measure opt-in 100M+ scale cases with klaw")
	parser.add_argument("--case", choices=ALL_CASES, action="append")
	parser.add_argument("--base", help="revision for --pair (default: merge base of HEAD and origin/main)")
	parser.add_argument("--profile", choices=("release", "dev"), help="Cargo profile for --pair (default: release)")
	parser.add_argument("--tool", choices=KLAW_TOOLS + HISTORY_TOOLS, help="restrict --pair or --scale to this tool")
	parser.add_argument("--klaw-only", action="store_true", help="skip Stateright and TLC")
	parser.add_argument("--skip-tlc", action="store_true")
	args = parser.parse_args(argv)
	if args.runs is None:
		args.runs = 1 if args.scale else (3 if args.pair else RUNS)
	if args.runs < 1:
		parser.error("--runs must be positive")
	if sys.platform != "linux":
		parser.error("this comparison harness measures Linux VmHWM and wait4 ru_maxrss")
	if (args.regress or args.scaling or args.scale) and args.case:
		parser.error("--case cannot be used with --regress, --scaling or --scale")
	if not args.pair and (args.base is not None or args.profile is not None):
		parser.error("--base and --profile require --pair")
	if not (args.pair or args.scale) and args.tool:
		parser.error("--tool requires --pair or --scale")
	if args.pair and not args.case:
		parser.error("--pair requires at least one --case")
	if args.regress:
		if args.klaw_only:
			parser.error("--regress already runs only klaw, omit --klaw-only")
		if args.runs != RUNS:
			parser.error(f"--regress requires {RUNS} runs")
		return regress()
	work = ROOT / ".tmp" / "klaw-compare"
	writer = csv.writer(sys.stdout, lineterminator="\n")
	if args.scaling:
		return scaling(build(prepare_rust(work)), args.runs, writer)

	cases = SCALE_CASES if args.scale else (args.case or CASES)
	tools_by_case = []
	for case in cases:
		tools = KLAW_TOOLS if args.klaw_only or args.pair or args.scale or case in SCALE_CASES else RUST_TOOLS
		if case in HISTORY_CASES:
			tools = HISTORY_TOOLS
		if args.tool and args.tool not in tools:
			parser.error(f"{args.tool} cannot run {case}")
		tools_by_case.append((case, (args.tool,) if args.tool else tools))
	if args.pair:
		return pair(args.base, tools_by_case, args.runs, profile=args.profile or "release")
	have_tlc = not (args.skip_tlc or args.klaw_only or args.scale) and any(case in TLC_CASES for case in cases)
	if have_tlc and shutil.which("tlc") is None:
		parser.error("tlc is not on PATH; pass --skip-tlc to leave it out")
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
					states, wall, search, peak_bytes, _ = measure_rust(binary, case, tool, expect_metric="vmhwm")
				if states != ALL_CASES[case]:
					raise ValueError(f"{case}/{tool}: expected {ALL_CASES[case]} states, got {states}")
				writer.writerow((case, tool, run + 1, states, f"{wall:.6f}", f"{search:.6f}", f"{states / search:.1f}", peak_bytes, f"{peak_bytes / states:.1f}"))
				sys.stdout.flush()


if __name__ == "__main__":
	main()
