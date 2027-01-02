"""Check local comparisons and the nightly verdict without measuring wall time."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stderr, redirect_stdout
import csv
from io import StringIO
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
import tomllib
import unittest
from unittest.mock import patch

import run

sys.path.insert(0, str(run.ROOT / "bench"))
import check


BINARIES = {
	"release": {"base": "base", "head": "head"},
	"dev": {"base": "dev-base", "head": "dev-head"},
}


class Local(unittest.TestCase):
	def setUp(self):
		# Exercise argument selection on non-Linux gate hosts too. Measurements are mocked below.
		self.enterContext(patch.object(run.sys, "platform", "linux"))

	def test_arguments(self):
		for flags in (
			"--pair", "--base HEAD", "--tool klaw-live-1", "--pair --case abp --runs 0", "--pair --scaling --case abp",
			"--pair --regress --skip-tlc", "--scaling --case abp", "--regress --case abp --skip-tlc",
			"--regress --skip-tlc --runs 3", "--regress --klaw-only --skip-tlc",
			"--pair --case abp --tool stateright-1", "--pair --case async-sem --tool klaw-live-1",
			"--pair --case abp --case async-sem --tool klaw-check-1",
		):
			with self.subTest(flags=flags), redirect_stderr(StringIO()), self.assertRaises(SystemExit) as error:
				run.main(flags.split())
			self.assertEqual(error.exception.code, 2)

	def test_pair_selections(self):
		with patch.object(run, "pair") as pair:
			run.main(["--pair", "--case", "credit-live", "--case", "async-sem"])
			base, cases, runs = pair.call_args.args
			self.assertIsNone(base)
			self.assertEqual(runs, 3)
			self.assertEqual(cases, [("credit-live", run.KLAW_TOOLS), ("async-sem", run.HISTORY_TOOLS)])
			run.main("--pair --case abp --base HEAD~1 --tool klaw-live-8 --runs 1".split())
			pair.assert_called_with("HEAD~1", [("abp", ("klaw-live-8",))], 1)

	def test_build_only_selected_tools(self):
		def sample(binary, case, tool):
			return run.CASES[case], 1, 1, 200, 100

		for flags, rival in (
			([arg for case in run.HISTORY_CASES for arg in ("--case", case)], False),
			(["--klaw-only", "--case", "credit-live"], False),
			(["--case", "abp"], True),
		):
			with (
				self.subTest(flags=flags), patch.object(run, "prepare_rust") as prepare, patch.object(run, "build"),
				patch.object(run, "measure_rust", side_effect=sample) as measure, redirect_stdout(StringIO()),
			):
				run.main([*flags, "--runs", "1"])
				self.assertEqual(prepare.call_args.kwargs["stateright"], rival)
				tools = [call.args[2] for call in measure.call_args_list]
				self.assertTrue(tools)
				self.assertEqual(any(tool.startswith("stateright-") for tool in tools), rival)

	def test_pair_reports_paired_medians_without_a_verdict(self):
		count = run.CASES["abp"]
		# Ratios are 1, 2, 3 for rate and 4, 1, 2 for RSS. Ratios of medians would differ.
		values = iter([(1, 10), (1, 40), (20, 5), (10, 5), (2, 30), (6, 60)])

		def sample(binary, case, tool):
			rate, own = next(values)
			return count, 1, count / rate, 1000, own

		with patch.object(run, "measure_rust", side_effect=sample) as measure, redirect_stdout(StringIO()) as output:
			run.report_pairs(BINARIES["release"], [("abp", ("klaw-check-1",))], 3)
		self.assertEqual([call.args[0] for call in measure.call_args_list], ["base", "head", "head", "base", "base", "head"])
		self.assertEqual(output.getvalue().splitlines()[-1].split(), ["abp", "klaw-check-1", "2.000", "2.000"])


class Cache(unittest.TestCase):
	def setUp(self):
		tmp = TemporaryDirectory()
		self.addCleanup(tmp.cleanup)
		self.root = Path(tmp.name)
		self.home = self.root / "cargo"
		self.home.mkdir()
		self.enterContext(patch.dict(os.environ, {"CARGO_HOME": str(self.home)}))
		self.runner = self.root / "runner"
		shutil.copytree(run.MODELS, self.runner / "src")
		shutil.copyfile(run.HERE / "klaw_only.rs", self.runner / "src/main.rs")
		for name in ("Cargo.toml", "Cargo.lock"):
			shutil.copyfile(run.ROOT / name, self.runner / name)

	def key(self, **changes):
		inputs = dict(base="commit", target="host", profile="release", rustc="rustc -vV", cargo="cargo -Vv")
		return run.cache_key(self.runner, **(inputs | changes))

	def test_build_inputs(self):
		key = self.key()
		for name in ("base", "target", "profile", "rustc", "cargo"):
			with self.subTest(name=name):
				self.assertNotEqual(key, self.key(**{name: "changed"}))
		for name in (
			"RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_PROFILE_RELEASE_LTO", "CARGO_BUILD_TARGET",
			"CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "RUSTC_WRAPPER", "CARGO_BUILD_RUSTFLAGS",
		):
			with self.subTest(name=name), patch.dict(os.environ, {name: "changed"}):
				self.assertNotEqual(key, self.key())
		for name in ("Cargo.toml", "Cargo.lock", "src/main.rs", "src/async_sem/keyed.rs", "src/SendCredit.tla"):
			with self.subTest(name=name):
				path = self.runner / name
				before = path.read_bytes()
				path.write_bytes(before + b" ")
				self.assertNotEqual(key, self.key())
				path.write_bytes(before)
		source = self.runner / "src/runner.rs"
		source.write_text(source.read_text().replace(run.CHECKER, run.BASE_CHECKER))
		self.assertNotEqual(key, self.key())

	def test_configuration(self):
		key = self.key()
		for path in (self.home / "config", self.root / ".cargo/config.toml", self.runner / ".cargo/config"):
			path.parent.mkdir(exist_ok=True)
			path.write_text('include = ["flags.toml"]\n')
			flags = path.with_name("flags.toml")
			flags.write_text('[build]\nrustflags = ["-Copt-level=1"]\n')
			first = self.key()
			self.assertNotEqual(key, first)
			flags.write_text('[build]\nrustflags = ["-Copt-level=2"]\n')
			self.assertNotEqual(first, self.key())
			path.unlink()
			self.assertEqual(key, self.key())

	def test_mutable_dependency_overrides(self):
		for config in ('paths = ["../fork"]', '[patch.crates-io]\nhashbrown = { path = "../fork" }'):
			(self.home / "config.toml").write_text(config)
			with self.assertRaisesRegex(ValueError, "path overrides"):
				self.key()

	def test_concurrent_misses_publish_only_complete_binaries(self):
		cache = self.root / "bins"
		barrier = Barrier(2, action=lambda: self.assertFalse(list(cache.rglob("klaw-compare"))))

		def compile_runner(runner, *args, **kwargs):
			binary = runner.parent / "klaw-compare"
			binary.write_bytes(b"half")
			barrier.wait()
			binary.write_bytes(b"whole")
			return binary

		def get(name):
			work = self.root / name
			runner = work / "runner"
			shutil.copytree(self.runner, runner)
			(work / "base").mkdir()
			return run.cached_baseline(cache, runner, "commit", "host", "rustc")

		with (
			patch.object(run.subprocess, "check_output", return_value="cargo version"),
			patch.object(run, "extract") as extract, patch.object(run, "build", side_effect=compile_runner) as build,
			ThreadPoolExecutor(2) as pool, redirect_stderr(StringIO()),
		):
			first, second = pool.map(get, ("one", "two"))
			self.assertEqual(first, second)
			self.assertEqual(first.read_bytes(), b"whole")
			self.assertEqual(get("three"), first)
			self.assertEqual((extract.call_count, build.call_count), (2, 2))


class Check(unittest.TestCase):
	def test_overlapping_checks_keep_their_own_crates(self):
		crates = []

		def cargo(command, cwd, env):
			crates.append(cwd)
			if len(crates) == 1:
				check.main()
			# The other check has come and gone by now, and this one has yet to read its lockfile.
			self.assertTrue((cwd / "src" / "lib.rs").exists() and (cwd / "Cargo.lock").exists())
			return subprocess.CompletedProcess(command, 0)

		with patch.object(check.subprocess, "run", cargo):
			check.main()
		self.assertEqual(len(set(crates)), 2)
		self.assertFalse(any(crate.exists() for crate in crates))


class Regression(unittest.TestCase):
	def test_runner_under_a_symlinked_tmpdir(self):
		with TemporaryDirectory() as directory:
			work = Path(directory)
			physical = work / "mounted" / "scratch"
			physical.mkdir(parents=True)
			tmp = work / "tmp"
			tmp.symlink_to(physical, target_is_directory=True)
			runner = run.prepare_rust(tmp)
			manifest = tomllib.loads((runner / "Cargo.toml").read_text())
			self.assertEqual((runner.resolve() / manifest["dependencies"]["klaw"]["path"]).resolve(), run.ROOT)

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
