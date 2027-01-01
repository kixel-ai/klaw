"""Check the nightly verdict and retained evidence without measuring wall time."""

from contextlib import redirect_stdout
import csv
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import tomllib
import unittest
from unittest.mock import patch

import run


BINARIES = {
	"release": {"base": "base", "head": "head"},
	"dev": {"base": "dev-base", "head": "dev-head"},
}


class Regression(unittest.TestCase):
	def test_regression_runner_uses_only_klaw_pins(self):
		with TemporaryDirectory() as directory:
			runner = run.prepare_rust(Path(directory))
			manifest = tomllib.loads((runner / "Cargo.toml").read_text())
			self.assertEqual(list(manifest["dependencies"]), ["klaw"])
			self.assertEqual(manifest["profile"]["dev"], {"package": {"klaw": {"opt-level": 3}}})
			self.assertEqual(run.external(runner / "Cargo.lock"), run.external(run.ROOT / "Cargo.lock"))
			run.command("cargo", "check", "--locked", "--offline", cwd=runner)

	def test_lock_pins_stateright(self):
		pins = [version for name, version, _ in run.external(run.HERE / "Cargo.lock") if name == "stateright"]
		self.assertEqual(pins, [run.STATERIGHT])

	def test_every_case_is_gated(self):
		release = run.REGRESSIONS["release"]
		self.assertEqual({case for case, _ in release}, set(run.CASES))
		for case in run.HISTORY_CASES:
			self.assertEqual(tuple(tool for name, tool in release if name == case), run.HISTORY_TOOLS)

	def test_crash_preserves_finished_samples(self):
		calls = iter(range(4))
		with TemporaryDirectory() as directory:
			path = Path(directory) / "samples.csv"

			def sample(rev, case, tool):
				done = next(calls)
				# On disk before the next sample starts, as a job killed at its time limit flushes nothing.
				self.assertEqual(len(path.read_text().splitlines()), done + 1)
				if done == 3:
					raise RuntimeError("crashed")
				return run.CASES[case], 1, 1, 100, 100

			with patch.object(run, "measure_rust", sample), self.assertRaisesRegex(RuntimeError, "crashed"):
				run.measure_pairs(BINARIES, path.parent)
			self.assertFalse((path.parent / "summary.json").exists())

	def test_sustained(self):
		base = (100, 100)
		boundary = (base, (100, 115))
		regression = (base, (80, 116))
		self.assertEqual(run.compare([boundary] * 3 + [regression] * 2)["failures"], [])
		self.assertEqual(run.compare([boundary] * 2 + [regression] * 3)["failures"], ["peak RSS"])
		self.assertEqual(run.compare([regression] * 5)["failures"], ["peak RSS", "throughput"])
		reversal = (base, (110, 95))
		self.assertEqual(run.compare([reversal] + [regression] * 4)["failures"], ["peak RSS"])
		self.assertEqual(run.compare([reversal] * 2 + [regression] * 3)["failures"], [])
		with self.assertRaises(ValueError):
			run.compare([boundary] * 4)

	def test_credit_four_liveness_plus_twelve_percent_rss_fails(self):
		limit = run.REGRESSIONS["release"]["credit-four", "klaw-live-8"]
		base = ((1, 100), (1, 112))
		self.assertEqual(run.compare([base] * run.RUNS, limit)["failures"], ["peak RSS"])

	def test_credit_four_safety_self_comparison_and_regression(self):
		limit = run.REGRESSIONS["release"]["credit-four", "klaw-check-8"]
		# First five alternating pairs of the pin against itself on Linux arm64, in MiB.
		peaks = [(527, 524), (539, 523), (520, 522), (508, 511), (528, 500)]
		pairs = [((1, a), (1, b)) for a, b in peaks]
		self.assertEqual(run.compare(pairs, limit)["failures"], [])
		larger = [((1, a), (1, b * 1.20)) for a, b in peaks]
		self.assertEqual(run.compare(larger, limit)["failures"], ["peak RSS"])

	def test_diagnostic_rss_still_gates_throughput(self):
		def sample(binary, case, tool):
			if (binary, case, tool) == ("head", "credit-streams", "klaw-check-8"):
				return run.CASES[case], 1, 1, 200, next(peaks)
			if binary == "dev-head":
				return run.CASES[case], 1, 1.25, 200, 200
			return run.CASES[case], 1, 1, 100, 100

		# The old gate would reject this spread (four increases, median 1.25).
		peaks = iter([69, 116, 125, 130, 146])
		with TemporaryDirectory() as directory, patch.object(run, "measure_rust", sample):
			out = Path(directory)
			with redirect_stdout(None), self.assertRaisesRegex(SystemExit, "benchmark regression"):
				run.measure_pairs(BINARIES, out)
			results = json.loads((out / "summary.json").read_text())["results"]
			streams = results["credit-streams/klaw-check-8"]
			self.assertEqual(streams["rss_range"], [0.69, 1.46])
			self.assertEqual(streams["rss_ratio"], 1.25)
			self.assertIsNone(streams["max_rss_ratio"])
			dev = results["dev/credit-live/klaw-check-1"]
			self.assertEqual(dev["rss_ratio"], 2)
			self.assertIsNone(dev["max_rss_ratio"])
			self.assertEqual([r for r in results.values() if r["failures"]], [dev])
			self.assertEqual(dev["failures"], ["throughput"])
			with (out / "samples.csv").open() as samples:
				rows = [row for row in csv.DictReader(samples) if row["profile"] == "dev"]
			self.assertEqual(len(rows), 2 * run.RUNS)
			self.assertEqual({(row["case"], row["tool"]) for row in rows}, {("credit-live", "klaw-check-1")})

	def test_failure_preserves_both_revisions(self):
		def sample(rev, case, tool):
			slow = (rev, case, tool) == ("head", "credit-streams", "klaw-check-8")
			return run.CASES[case], 1, 2 if slow else 1, 120, 120 if rev.endswith("head") else 100

		with TemporaryDirectory() as directory, patch.object(run, "measure_rust", sample):
			out = Path(directory)
			with redirect_stdout(None), self.assertRaisesRegex(SystemExit, "benchmark regression"):
				run.measure_pairs(BINARIES, out)
			results = json.loads((out / "summary.json").read_text())["results"]
			self.assertEqual(results["abp/klaw-live-8"]["failures"], ["peak RSS"])
			self.assertEqual(results["credit-streams/klaw-live-8"]["failures"], ["peak RSS"])
			self.assertEqual(results["credit-four/klaw-check-8"]["failures"], ["peak RSS"])
			self.assertEqual(results["credit-streams/klaw-check-8"]["failures"], ["throughput"])
			self.assertEqual(results["dev/credit-live/klaw-check-1"]["failures"], [])
			with (out / "samples.csv").open() as samples:
				revs = [row["revision"] for row in csv.DictReader(samples)]
			order = ["base", "head", "head", "base"] * 2 + ["base", "head"]
			self.assertEqual(revs, order * len(results))


if __name__ == "__main__":
	unittest.main()
