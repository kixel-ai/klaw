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


class Regression(unittest.TestCase):
	def test_regression_runner_uses_only_klaw_pins(self):
		with TemporaryDirectory() as directory:
			runner = run.prepare_rust(Path(directory))
			manifest = tomllib.loads((runner / "Cargo.toml").read_text())
			self.assertEqual(list(manifest["dependencies"]), ["klaw"])
			self.assertEqual(run.external(runner / "Cargo.lock"), run.external(run.ROOT / "Cargo.lock"))
			run.command("cargo", "check", "--locked", "--offline", cwd=runner)

	def test_lock_pins_stateright(self):
		pins = [version for name, version, _ in run.external(run.HERE / "Cargo.lock") if name == "stateright"]
		self.assertEqual(pins, [run.STATERIGHT])

	def test_every_case_is_gated(self):
		self.assertEqual(set(run.CASES_TO_RUN), set(run.CASES))
		for case in run.HISTORY_CASES:
			self.assertEqual(run.CASES_TO_RUN[case], run.HISTORY_TOOLS)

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
				run.measure_pairs({"head": "head", "base": "base"}, path.parent)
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
		self.assertIn("klaw-live-8", run.CASES_TO_RUN["credit-four"])
		base = ((1, 100), (1, 112))
		self.assertEqual(run.compare([base] * run.RUNS, run.MAX_RSS_CREDIT_FOUR)["failures"], ["peak RSS"])

	def test_failure_preserves_both_revisions(self):
		def sample(rev, case, tool):
			return run.CASES[case], 1, 1, 100, 120 if rev == "head" else 100

		with TemporaryDirectory() as directory, patch.object(run, "measure_rust", sample):
			out = Path(directory)
			with redirect_stdout(None), self.assertRaisesRegex(SystemExit, "benchmark regression"):
				run.measure_pairs({"head": "head", "base": "base"}, out)
			results = json.loads((out / "summary.json").read_text())["results"]
			self.assertEqual(results["abp/klaw-live-8"]["failures"], ["peak RSS"])
			with (out / "samples.csv").open() as samples:
				revs = [row["revision"] for row in csv.DictReader(samples)]
			order = ["base", "head", "head", "base"] * 2 + ["base", "head"]
			self.assertEqual(revs, order * len(results))


if __name__ == "__main__":
	unittest.main()
