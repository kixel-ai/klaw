#!/usr/bin/env python3
"""A/B the one-thread visited set against a base ref: the debug oracle test, and release probes.

Run from the dev shell through `quest gate python3 bench/visited/run.py [--base REF]`; POSIX only.
"""

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TMP = ROOT / ".tmp" / "visited"
ORACLE = "oracle::safety_verdicts_match_tiny_graphs"
# Mode and grid side: 20,000 searches of 8 states, then 1,000,000 and 512,000 states, then
# 262,144 states of 512 bytes.
PROBES = [("tiny", 2), ("wide", 100), ("exact", 100), ("wide", 80), ("exact", 80), ("large", 64)]


def run(*args, cwd):
	"""Run `args`, returning its stdout and peak RSS in MiB."""
	child = subprocess.Popen(args, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
	out = child.stdout.read()
	_, status, usage = os.wait4(child.pid, 0)
	child.returncode = os.waitstatus_to_exitcode(status)
	if child.returncode:
		sys.exit(f"{' '.join(args)} failed:\n{out}")
	# Bytes on macOS, KiB on Linux.
	rss = usage.ru_maxrss / (1 << 20 if sys.platform == "darwin" else 1 << 10)
	return out, rss


def probe(side, tree):
	crate = TMP / f"probe-{side}"
	(crate / "src").mkdir(parents=True, exist_ok=True)
	(crate / "Cargo.toml").write_text(
		f'[package]\nname = "probe"\nedition = "2024"\n\n[dependencies]\nklaw = {{ path = {json.dumps(str(tree))} }}\n\n[workspace]\n'
	)
	# Each tree's own probe, written against its klaw's API.
	(crate / "src" / "main.rs").write_text((tree / "bench" / "visited" / "probe.rs").read_text())
	run("cargo", "build", "--release", "--quiet", cwd=crate)
	return crate / "target" / "release" / "probe"


def checkout(ref):
	"""Check out `ref` as the base worktree, returning its path."""
	# Resolved here, as a relative ref would resolve against the base worktree's own HEAD.
	rev, _ = run("git", "rev-parse", "--verify", f"{ref}^{{commit}}", cwd=ROOT)
	base = TMP / "base"
	run("git", "worktree", "prune", cwd=ROOT)
	if not base.exists():
		run("git", "worktree", "add", "--detach", str(base), rev.strip(), cwd=ROOT)
	run("git", "checkout", "--detach", "--quiet", rev.strip(), cwd=base)
	print(f"base {rev.strip()}")
	return base


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--base", default="origin/main")
	parser.add_argument("--trials", type=int, default=5)
	args = parser.parse_args()
	if os.name != "posix":
		sys.exit("run.py measures peak RSS with os.wait4, which only POSIX has")
	base = checkout(args.base)
	trees = {"base": base, "head": ROOT}
	binaries = {side: probe(side, tree) for side, tree in trees.items()}
	for tree in trees.values():
		run("cargo", "nextest", "run", "--locked", "--no-run", cwd=tree)
	samples = {}
	for _ in range(args.trials):
		# Alternate sides so drifting host load hits both alike.
		for side, tree in trees.items():
			# One at a time, summed, so a tree that splits the test into shards compares with one that does not.
			out, _ = run("cargo", "nextest", "run", "--locked", "--test-threads=1", ORACLE, cwd=tree)
			passed = re.findall(r"PASS \[\s*([\d.]+)s\]", out)
			if not passed:
				sys.exit(f"no PASS line in nextest's output:\n{out}")
			samples.setdefault(("oracle (debug)", side), []).append((sum(map(float, passed)), 0))
			for mode, side_len in PROBES:
				out, rss = run(str(binaries[side]), mode, str(side_len), cwd=ROOT)
				name = f"{mode} {side_len}^3 (release)"
				samples.setdefault((name, side), []).append((float(out) * 1000, rss))
	print(f"{'case':<26}{'side':<6}{'median':>10}{'range':>22}{'peak RSS MiB':>14}")
	for (name, side), runs in samples.items():
		times = [t for t, _ in runs]
		unit = "s" if name.startswith("oracle") else "ms"
		rss = f"{max(r for _, r in runs):.1f}" if runs[0][1] else "-"
		print(
			f"{name:<26}{side:<6}{statistics.median(times):>9.3f}{unit}"
			f"{f'{min(times):.3f}-{max(times):.3f}':>22}{rss:>14}"
		)


if __name__ == "__main__":
	main()
