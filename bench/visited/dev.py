#!/usr/bin/env python3
"""A/B a downstream dev build against a base ref: klaw at `opt-level = 3`, the models' crate at 0.

Run from the dev shell through `quest gate python3 bench/visited/dev.py [--base REF]`; POSIX only.
"""

import argparse
import json
import statistics
import time

from run import ROOT, TMP, checkout, run

MODELS = [1, 8]
MODES = ["check", "threads", "live"]


def build(side, tree, models):
	"""Build the probe's own crate, returning its binary and the seconds that took."""
	crate = TMP / f"dev-{side}-{models}"
	(crate / "src").mkdir(parents=True, exist_ok=True)
	optimized = "".join(f"[profile.dev.package.{name}]\nopt-level = 3\n" for name in ("klaw", "hashbrown", "siphasher"))
	(crate / "Cargo.toml").write_text(
		f'[package]\nname = "dev"\nedition = "2024"\n\n[dependencies]\nklaw = {{ path = {json.dumps(str(tree))} }}\n\n'
		f"[profile.dev]\nincremental = false\n\n{optimized}\n[workspace]\n"
	)
	searches = ", ".join(f"search::<{tag}>" for tag in range(models))
	# Each side's own probe, since their APIs may differ.
	source = (tree / "bench" / "visited" / "dev.rs").read_text()
	# A constant new to every build, so no compiler cache answers it.
	source += f"\nconst SEARCHES: [fn(&str) -> usize; {models}] = [{searches}];\n"
	source += f"#[used]\nstatic NONCE: u64 = {time.time_ns()};\n"
	(crate / "src" / "main.rs").write_text(source)
	start = time.monotonic()
	run("cargo", "build", "--quiet", cwd=crate)
	return crate / "target" / "debug" / "dev", time.monotonic() - start


def main():
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--base", default="origin/main")
	parser.add_argument("--trials", type=int, default=5)
	args = parser.parse_args()
	trees = {"base": checkout(args.base), "head": ROOT}
	samples = {}
	for trial in range(-1, args.trials):
		# Alternate sides so drifting host load hits both alike; the first round only builds dependencies.
		for side, tree in trees.items():
			for models in MODELS:
				binary, seconds = build(side, tree, models)
				if trial < 0:
					continue
				samples.setdefault((f"build, {models} models", "s", side), []).append(seconds)
				samples.setdefault((f"binary, {models} models", "KiB", side), []).append(binary.stat().st_size / 1024)
			for mode in MODES if trial >= 0 else []:
				out, _ = run(str(binary), mode, cwd=ROOT)
				samples.setdefault((mode, "ms", side), []).append(float(out) * 1000)
	print(f"{'case':<20}{'side':<6}{'median':>10}{'range':>24}")
	for (name, unit, side), runs in samples.items():
		print(f"{name:<20}{side:<6}{statistics.median(runs):>10.3f}{f'{min(runs):.3f}-{max(runs):.3f}':>20} {unit}")


if __name__ == "__main__":
	main()
