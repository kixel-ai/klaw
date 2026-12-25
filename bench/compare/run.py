#!/usr/bin/env python3
"""Compare klaw against stateright and TLC on the same models, one fresh process per sample."""

import argparse
import csv
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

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
}

RUST_TOOLS = (
	"klaw-exact-1",
	"klaw-exact-8",
	"klaw-check-1",
	"klaw-check-8",
	"klaw-exact-live-1",
	"klaw-exact-live-8",
	"klaw-live-1",
	"klaw-live-8",
	"stateright-1",
	"stateright-8",
)
# Only klaw polls real futures.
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


def command(*args, cwd, **kwargs):
	return subprocess.run(args, cwd=cwd, check=True, **kwargs)


def prepare_rust(work):
	runner = work / "runner"
	# Afresh, so no source an earlier checkout left here is built.
	shutil.rmtree(runner / "src", ignore_errors=True)
	shutil.copytree(MODELS, runner / "src", ignore=shutil.ignore_patterns("*.tla", "*.cfg"))
	shutil.copyfile(HERE / "main.rs", runner / "src" / "main.rs")
	shutil.copyfile(ROOT / "bench" / "state-matching" / "abp.rs", runner / "src" / "abp.rs")
	(runner / "Cargo.toml").write_text(
		'[package]\nname = "klaw-compare"\nversion = "0.0.0"\n'
		'edition = "2024"\npublish = false\n\n[dependencies]\n'
		f'klaw = {{ path = {json.dumps(str(ROOT))} }}\n'
		f'stateright = "={STATERIGHT}"\n'
		"\n[workspace]\n",
		encoding="utf-8",
	)
	return runner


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
	verdict, states, seconds, peak_bytes = result.stdout.strip().split(",")
	states, peak_bytes = int(states), int(peak_bytes)
	seconds = float(seconds)
	if verdict != "pass" or states <= 0 or seconds <= 0 or peak_bytes <= 0:
		raise ValueError(f"invalid measurement for {case}/{tool}")
	return states, wall, seconds, peak_bytes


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


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--runs", type=int, default=3)
	parser.add_argument("--case", choices=CASES, action="append")
	parser.add_argument("--skip-tlc", action="store_true")
	args = parser.parse_args()
	if sys.platform != "linux":
		parser.error("this comparison harness measures Linux VmHWM and wait4 ru_maxrss")
	work = ROOT / ".tmp" / "klaw-compare"
	runner = prepare_rust(work)
	command("cargo", "build", "--release", "--target-dir", work / "target", cwd=runner)
	binary = work / "target" / "release" / "klaw-compare"
	have_tlc = not args.skip_tlc
	if have_tlc and shutil.which("tlc") is None:
		parser.error("tlc is not on PATH; pass --skip-tlc to leave it out")
	tla_dir = prepare_tla(work) if have_tlc else None

	writer = csv.writer(sys.stdout, lineterminator="\n")
	writer.writerow(("case", "tool", "run", "states", "wall_seconds", "search_seconds", "states_per_second", "peak_rss_bytes", "peak_bytes_per_state"))
	for case in args.case or CASES:
		tools = list(HISTORY_TOOLS if case == "async-sem" else RUST_TOOLS)
		if have_tlc and case in TLC_CASES:
			tools.extend(TLC_TOOLS)
		for run in range(args.runs):
			order = tools[run % len(tools) :] + tools[: run % len(tools)]
			for tool in order:
				if tool.startswith("tlc-"):
					states, wall, search, peak_bytes = measure_tlc(tla_dir, case, tool)
				else:
					states, wall, search, peak_bytes = measure_rust(binary, case, tool)
				if states != CASES[case]:
					raise ValueError(f"{case}/{tool}: expected {CASES[case]} states, got {states}")
				writer.writerow((case, tool, run + 1, states, f"{wall:.6f}", f"{search:.6f}", f"{states / search:.1f}", peak_bytes, f"{peak_bytes / states:.1f}"))
				sys.stdout.flush()


if __name__ == "__main__":
	main()
