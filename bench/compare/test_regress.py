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
	"release": {
		"base": {"time": "base", "heap": "base-heap"},
		"head": {"time": "head", "heap": "head-heap"},
	},
	"dev": {
		"base": {"time": "dev-base", "heap": "dev-base-heap"},
		"head": {"time": "dev-head", "heap": "dev-head-heap"},
	},
}


class Local(unittest.TestCase):
	def setUp(self):
		# Exercise argument selection on non-Linux gate hosts too. Measurements are mocked below.
		self.enterContext(patch.object(run.sys, "platform", "linux"))

	def test_arguments(self):
		for flags in (
			"--pair", "--base HEAD", "--tool klaw-live-1", "--profile dev",
			"--pair --case abp --profile invalid", "--pair --case abp --runs 0",
			"--pair --scaling --case abp", "--pair --regress --skip-tlc", "--scaling --case abp",
			"--scale --case credit-five-live", "--scale --pair", "--scale --regress", "--scale --base HEAD",
			"--regress --case abp --skip-tlc", "--regress --skip-tlc --runs 3", "--regress --runs 3",
			"--regress --klaw-only --skip-tlc", "--regress --profile dev",
			"--pair --case abp --tool stateright-1", "--pair --case async-sem --tool klaw-live-1",
			"--pair --case abp --case async-sem --tool klaw-check-1",
		):
			with self.subTest(flags=flags), redirect_stderr(StringIO()), self.assertRaises(SystemExit) as error:
				run.main(flags.split())
			self.assertEqual(error.exception.code, 2)

	def test_regress_accepts_with_and_without_skip_tlc(self):
		for flags in (["--regress"], ["--regress", "--skip-tlc"]):
			with self.subTest(flags=flags), patch.object(run, "regress") as regress:
				run.main(flags)
				regress.assert_called_once_with()

	def test_pair_selections(self):
		with patch.object(run, "pair") as pair:
			run.main(["--pair", "--case", "credit-live", "--case", "async-sem"])
			pair.assert_called_with(
				None, [("credit-live", run.KLAW_TOOLS), ("async-sem", run.HISTORY_TOOLS)], 3, profile="release"
			)
			run.main("--pair --case abp --base HEAD~1 --tool klaw-live-8 --runs 1 --profile dev".split())
			pair.assert_called_with("HEAD~1", [("abp", ("klaw-live-8",))], 1, profile="dev")
			run.main("--pair --case credit-five-live --tool klaw-check-8 --runs 1".split())
			pair.assert_called_with(None, [("credit-five-live", ("klaw-check-8",))], 1, profile="release")

	def test_scale_cases_are_opt_in_klaw_only_and_vmhwm(self):
		for case in run.SCALE_CASES:
			self.assertNotIn(case, run.CASES)
			self.assertNotIn(case, {name for name, _ in run.REGRESSIONS["release"]})
			for tool in run.KLAW_TOOLS:
				self.assertEqual(run.memory_metric(case, tool), "vmhwm")

		def sample(binary, case, tool, *, expect_metric="vmhwm"):
			self.assertEqual(expect_metric, "vmhwm")
			return run.ALL_CASES[case], 1, 1, 200, "vmhwm"

		with (
			patch.object(run, "prepare_rust") as prepare,
			patch.object(run, "build"),
			patch.object(run, "measure_rust", side_effect=sample) as measure,
			redirect_stdout(StringIO()),
		):
			run.main(["--scale", "--tool", "klaw-check-8"])
			self.assertFalse(prepare.call_args.kwargs["stateright"])
			self.assertEqual([(c.args[1], c.args[2]) for c in measure.call_args_list], [("credit-five-live", "klaw-check-8")])

	def test_build_only_selected_tools(self):
		def sample(binary, case, tool, *, expect_metric="vmhwm"):
			self.assertEqual(expect_metric, "vmhwm")
			return run.CASES[case], 1, 1, 200, "vmhwm"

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

	def test_pair_reports_paired_medians_for_heap_and_vmhwm_cases(self):
		# Heap case (abp/klaw-check-1): throughput ratios 1, 2, 3; VmHWM ratios 3, 1, 5; heap ratios 4, 1, 2.
		rates = iter([1, 1, 20, 10, 2, 6, 1, 1, 2, 1, 3, 3])
		rss_vals = iter([100, 300, 50, 50, 20, 100, 200, 220, 100, 100, 50, 60])
		heaps = iter([10, 40, 5, 5, 30, 60])

		def sample(binary, case, tool, *, expect_metric="vmhwm"):
			count = run.CASES[case]
			if expect_metric == "vmhwm":
				return count, 1, count / next(rates), next(rss_vals), "vmhwm"
			self.assertEqual(expect_metric, "heap")
			self.assertEqual((case, tool), ("abp", "klaw-check-1"))
			return count, 1, 1, next(heaps), "heap"

		with patch.object(run, "measure_rust", side_effect=sample) as measure, redirect_stdout(StringIO()) as output:
			run.report_pairs(BINARIES["release"], [("abp", ("klaw-check-1",)), ("credit-four", ("klaw-check-8",))], 3)
		self.assertEqual(
			[call.args[0] for call in measure.call_args_list],
			[
				# abp/klaw-check-1 uses both time (VmHWM) and heap binaries.
				"base", "head", "base-heap", "head-heap",
				"head", "base", "head-heap", "base-heap",
				"base", "head", "base-heap", "head-heap",
				# credit-four/klaw-check-8 uses only the uninstrumented VmHWM binary.
				"base", "head", "head", "base", "base", "head",
			],
		)
		lines = output.getvalue().splitlines()
		self.assertEqual(lines[-2].split(), ["abp", "klaw-check-1", "2.000", "3.000", "2.000"])
		self.assertEqual(lines[-1].split(), ["credit-four", "klaw-check-8", "1.000", "1.100", "-"])

	def test_measure_rust_rejects_peak_metric_mismatch(self):
		binary = Path("/tmp/fake-bin")
		for stdout, expect in (
			("pass,100,0.01,1024,vmhwm\n", "heap"),
			("pass,100,0.01,1024,heap\n", "vmhwm"),
			("pass,100,0.01,1024,legacy\n", "heap"),
			("pass,100,0.01,1024\n", "heap"),
		):
			completed = subprocess.CompletedProcess([binary], 0, stdout=stdout)
			with self.subTest(stdout=stdout, expect=expect), patch.object(run, "command", return_value=completed):
				with self.assertRaises(ValueError):
					run.measure_rust(binary, "credit-live", "klaw-check-1", expect_metric=expect)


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
		(self.runner / "src/lib.rs").write_text(run.LIB_RS, encoding="utf-8")
		shutil.copyfile(run.HERE / "klaw_only.rs", self.runner / "src/main.rs")
		shutil.copyfile(run.HERE / "klaw_heap.rs", self.runner / "src/klaw_heap.rs")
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
		for name in ("Cargo.toml", "Cargo.lock", "src/main.rs", "src/klaw_heap.rs", "src/runner.rs", "src/async_sem/keyed.rs", "src/SendCredit.tla"):
			with self.subTest(name=name):
				path = self.runner / name
				before = path.read_bytes()
				path.write_bytes(before + b" ")
				self.assertNotEqual(key, self.key())
				path.write_bytes(before)

	def test_non_build_env_vars_do_not_bust_cache(self):
		key = self.key()
		for name, value in (
			("CARGO_TARGET_DIR", "/tmp/other-target"),
			("CARGO_BUILD_JOBS", "16"),
			("CARGO_TERM_COLOR", "always"),
			("RUST_BACKTRACE", "full"),
			("RUST_LOG", "debug"),
			("RUST_TEST_THREADS", "2"),
		):
			with self.subTest(name=name), patch.dict(os.environ, {name: value}):
				self.assertEqual(key, self.key())
		# `build()` forces `CARGO_PROFILE_DEV_DEBUG=0` for `dev`, so varying it in the env keeps the same key.
		dev_key = self.key(profile="dev")
		with patch.dict(os.environ, {"CARGO_PROFILE_DEV_DEBUG": "2"}):
			self.assertEqual(dev_key, self.key(profile="dev"))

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
		for config in (
			'paths = ["../fork"]',
			'[patch.crates-io]\nhashbrown = { path = "../fork" }',
			'[source.vendored-sources]\ndirectory = "../vendor"',
			'[source.local-reg]\nlocal-registry = "../registry"',
		):
			with self.subTest(config=config):
				(self.home / "config.toml").write_text(config)
				with self.assertRaisesRegex(ValueError, "path overrides"):
					self.key()
		(self.home / "config.toml").unlink()
		for env_name in (
			"CARGO_PATCH_CRATES_IO_HASHBROWN_PATH",
			"CARGO_SOURCE_VENDORED_DIRECTORY",
			"CARGO_SOURCE_LOCAL_LOCAL_REGISTRY",
		):
			with self.subTest(env_name=env_name), patch.dict(os.environ, {env_name: "../fork"}):
				with self.assertRaisesRegex(ValueError, "path overrides"):
					self.key()

	def test_concurrent_misses_publish_only_complete_binaries(self):
		cache = self.root / "bins"
		expected_published = 0
		barrier = Barrier(2, action=lambda: self.assertEqual(len(list(cache.rglob("klaw-compare*"))), expected_published))

		def compile_runner(runner, profile="release", **kwargs):
			self.assertTrue(kwargs.get("heap"))
			time_bin = runner.parent / "klaw-compare"
			heap_bin = runner.parent / "klaw-compare-heap"
			time_bin.write_bytes(b"half")
			heap_bin.write_bytes(b"half")
			barrier.wait()
			time_bin.write_bytes(f"whole-time-{profile}".encode())
			heap_bin.write_bytes(f"whole-heap-{profile}".encode())
			return {"time": time_bin, "heap": heap_bin}

		def get(name, profile="release"):
			work = self.root / f"{name}-{profile}"
			runner = work / "runner"
			shutil.copytree(self.runner, runner)
			(work / "base").mkdir()
			return run.cached_baseline(cache, runner, "commit", "host", "rustc", profile=profile)

		with (
			patch.object(run.subprocess, "check_output", return_value="cargo version"),
			patch.object(run, "extract") as extract, patch.object(run, "build", side_effect=compile_runner) as build,
			ThreadPoolExecutor(2) as pool, redirect_stderr(StringIO()),
		):
			first, second = pool.map(get, ("one", "two"))
			self.assertEqual(first, second)
			self.assertEqual(first["time"].read_bytes(), b"whole-time-release")
			self.assertEqual(first["heap"].read_bytes(), b"whole-heap-release")
			self.assertEqual(get("three"), first)
			self.assertEqual((extract.call_count, build.call_count), (2, 2))
			# `dev` profile caches under its own key independently of `release`.
			expected_published = 2
			dev_first, dev_second = pool.map(lambda n: get(n, "dev"), ("dev1", "dev2"))
			self.assertEqual(dev_first, dev_second)
			self.assertNotEqual(dev_first, first)
			self.assertEqual(dev_first["time"].read_bytes(), b"whole-time-dev")
			self.assertEqual(dev_first["heap"].read_bytes(), b"whole-heap-dev")


class Check(unittest.TestCase):
	def test_overlapping_checks_keep_their_own_crates(self):
		roots = []
		nested = False

		def cargo(command, cwd, env):
			nonlocal nested
			root = cwd.parent if cwd.name == "stateright-check" else cwd
			roots.append(root)
			if not nested:
				nested = True
				check.main()
			# The other check has come and gone by now, and this one has yet to read its lockfile.
			self.assertTrue((root / "src" / "lib.rs").exists() and (root / "Cargo.lock").exists())
			return subprocess.CompletedProcess(command, 0)

		with patch.object(check.subprocess, "run", cargo):
			check.main()
		self.assertEqual(len(set(roots)), 2)
		self.assertFalse(any(crate.exists() for crate in roots))


class Regression(unittest.TestCase):
	def test_runner_under_a_symlinked_tmpdir(self):
		with TemporaryDirectory() as directory:
			work = Path(directory)
			physical = work / "mounted" / "scratch"
			physical.mkdir(parents=True)
			tmp = work / "tmp"
			tmp.symlink_to(physical, target_is_directory=True)
			runner = run.prepare_rust(tmp, heap=True)
			manifest = tomllib.loads((runner / "Cargo.toml").read_text())
			self.assertEqual((runner.resolve() / manifest["dependencies"]["klaw"]["path"]).resolve(), run.ROOT)

	def test_regression_runner_uses_only_klaw_pins(self):
		with TemporaryDirectory() as directory:
			runner = run.prepare_rust(Path(directory), heap=True)
			manifest = tomllib.loads((runner / "Cargo.toml").read_text())
			self.assertEqual(list(manifest["dependencies"]), ["klaw"])
			self.assertEqual([b["name"] for b in manifest["bin"]], ["klaw-compare", "klaw-compare-heap"])
			self.assertEqual(manifest["profile"]["dev"], {"package": {"klaw": {"opt-level": 3}}})
			self.assertEqual(run.external(runner / "Cargo.lock"), run.external(run.ROOT / "Cargo.lock"))
			env = dict(os.environ, CARGO_TARGET_DIR=str(check.TARGET))
			run.command("cargo", "check", "--locked", "--offline", "--bins", cwd=runner, env=env)

	def test_base_and_head_share_current_runner_and_metric_definition(self):
		with TemporaryDirectory() as directory:
			work = Path(directory)
			base_src = work / "base"
			base_src.mkdir()
			# Use HEAD rather than historical BASE so shallow/blobless CI checkouts always have its blobs.
			run.extract("HEAD", base_src)
			# `extract()` only unpacks klaw's library crate; it never unpacks `bench/`.
			self.assertFalse((base_src / "bench").exists())
			# Even if a baseline tree contained an older runner.rs, `prepare_rust` ignores it.
			decoy = base_src / "bench" / "compare" / "models" / "runner.rs"
			decoy.parent.mkdir(parents=True)
			decoy.write_text("// stale runner from base\n", encoding="utf-8")
			base_runner = run.prepare_rust(work / "baseline", base_src, heap=True)
			head_runner = run.prepare_rust(work / "candidate", heap=True)
			base_files = sorted(p.relative_to(base_runner / "src") for p in (base_runner / "src").rglob("*") if p.is_file())
			head_files = sorted(p.relative_to(head_runner / "src") for p in (head_runner / "src").rglob("*") if p.is_file())
			self.assertEqual(base_files, head_files)
			for rel in base_files:
				self.assertEqual((base_runner / "src" / rel).read_bytes(), (head_runner / "src" / rel).read_bytes())

	def test_lock_pins_stateright(self):
		pins = [version for name, version, _ in run.external(run.HERE / "Cargo.lock") if name == "stateright"]
		self.assertEqual(pins, [run.STATERIGHT])

	def test_every_case_is_gated_with_expected_metric(self):
		release = run.REGRESSIONS["release"]
		self.assertEqual({case for case, _ in release}, set(run.CASES))
		for case in run.HISTORY_CASES:
			self.assertEqual(tuple(tool for name, tool in release if name == case), run.HISTORY_TOOLS)
		# Every release case now gates peak memory as well as throughput (including credit-streams/klaw-check-8).
		for key, limit in release.items():
			self.assertIsNotNone(limit, f"{key} should gate peak memory")
		# Large multi-worker runs stay on OS VmHWM; serial and smaller runs use PeakAlloc.
		for case, tool in (("credit-four", "klaw-check-8"), ("credit-four", "klaw-live-8"), ("abp", "klaw-live-8")):
			self.assertEqual(run.memory_metric(case, tool), "vmhwm")
		for case, tool in (
			("credit-live", "klaw-check-1"),
			("credit-streams", "klaw-check-8"),
			("credit-streams", "klaw-live-8"),
			("async-sem", "klaw-history-1"),
			("async-sem-keyed", "klaw-history-1"),
			("async-sem-merged", "klaw-history-1"),
		):
			self.assertEqual(run.memory_metric(case, tool), "heap")

	def test_crash_preserves_finished_samples(self):
		heap_calls = 0
		with TemporaryDirectory() as directory:
			path = Path(directory) / "samples.csv"

			def sample(binary, case, tool, *, expect_metric="vmhwm"):
				nonlocal heap_calls
				if expect_metric == "vmhwm":
					return run.CASES[case], 1, 1, 200, "vmhwm"
				# Each prior completed revision is on disk before the next heap sample starts.
				self.assertEqual(len(path.read_text().splitlines()), heap_calls + 1)
				if heap_calls == 3:
					raise RuntimeError("crashed")
				heap_calls += 1
				return run.CASES[case], 1, 1, 100, "heap"

			with patch.object(run, "measure_rust", sample), self.assertRaisesRegex(RuntimeError, "crashed"):
				run.measure_pairs(BINARIES, path.parent)
			self.assertFalse((path.parent / "summary.json").exists())

	def test_sustained(self):
		base = (100, 100, 100)
		boundary = (base, (100, 115, 115))
		regression = (base, (80, 116, 116))
		self.assertEqual(run.compare([boundary] * 3 + [regression] * 2)["failures"], [])
		self.assertEqual(run.compare([boundary] * 2 + [regression] * 3)["failures"], ["peak heap"])
		self.assertEqual(run.compare([boundary] * 2 + [regression] * 3, metric="vmhwm")["failures"], ["peak RSS"])
		self.assertEqual(run.compare([regression] * 5)["failures"], ["peak heap", "throughput"])
		reversal = (base, (110, 95, 95))
		self.assertEqual(run.compare([reversal] + [regression] * 4)["failures"], ["peak heap"])
		self.assertEqual(run.compare([reversal] * 2 + [regression] * 3)["failures"], [])
		with self.assertRaises(ValueError):
			run.compare([boundary] * 4)

	def test_credit_four_liveness_plus_twelve_percent_rss_fails(self):
		limit = run.REGRESSIONS["release"]["credit-four", "klaw-live-8"]
		base = ((1, 100, 100), (1, 112, 112))
		self.assertEqual(run.compare([base] * run.RUNS, limit, metric="vmhwm")["failures"], ["peak RSS"])

	def test_credit_four_safety_self_comparison_and_regression(self):
		limit = run.REGRESSIONS["release"]["credit-four", "klaw-check-8"]
		# First five alternating pairs of the pin against itself on Linux arm64, in MiB.
		peaks = [(527, 524), (539, 523), (520, 522), (508, 511), (528, 500)]
		pairs = [((1, a, a), (1, b, b)) for a, b in peaks]
		self.assertEqual(run.compare(pairs, limit, metric="vmhwm")["failures"], [])
		larger = [((1, a, a), (1, b * 1.20, b * 1.20)) for a, b in peaks]
		self.assertEqual(run.compare(larger, limit, metric="vmhwm")["failures"], ["peak RSS"])

	def test_credit_streams_safety_self_comparison_and_regression(self):
		limit = run.REGRESSIONS["release"]["credit-streams", "klaw-check-8"]
		self.assertEqual(limit, run.MAX_MEMORY)
		# Representative PeakAlloc samples on loaded Linux arm64 (bytes).
		peaks = [(20_326_382, 20_298_000), (19_986_664, 20_002_000), (20_527_008, 20_537_000), (19_630_776, 20_153_000), (20_100_000, 20_215_000)]
		pairs = [((1, a, a), (1, b, b)) for a, b in peaks]
		self.assertEqual(run.compare(pairs, limit, metric="heap")["failures"], [])
		larger = [((1, a, a), (1, b * 1.20, b * 1.20)) for a, b in peaks]
		self.assertEqual(run.compare(larger, limit, metric="heap")["failures"], ["peak heap"])

	def test_diagnostic_dev_memory_still_gates_throughput(self):
		def sample(binary, case, tool, *, expect_metric="vmhwm"):
			if binary == "dev-head":
				return run.CASES[case], 1, 1.25, 200, "vmhwm"
			if binary == "dev-head-heap":
				return run.CASES[case], 1, 1, 200, "heap"
			return run.CASES[case], 1, 1, 100, expect_metric

		with TemporaryDirectory() as directory, patch.object(run, "measure_rust", sample):
			out = Path(directory)
			with redirect_stdout(None), self.assertRaisesRegex(SystemExit, "benchmark regression"):
				run.measure_pairs(BINARIES, out)
			summary = json.loads((out / "summary.json").read_text())
			results = summary["results"]
			dev = results["dev/credit-live/klaw-check-1"]
			self.assertEqual(dev["memory_metric"], "heap")
			self.assertEqual(dev["memory_ratio"], 2)
			self.assertIsNone(dev["max_memory_ratio"])
			self.assertEqual([r for r in results.values() if r["failures"]], [dev])
			self.assertEqual(dev["failures"], ["throughput"])
			with (out / "samples.csv").open() as samples:
				rows = [row for row in csv.DictReader(samples) if row["profile"] == "dev"]
			self.assertEqual(len(rows), 2 * run.RUNS)
			self.assertEqual({(row["case"], row["tool"]) for row in rows}, {("credit-live", "klaw-check-1")})

	def test_failure_preserves_both_revisions_and_large_cases_skip_heap_binary(self):
		heap_cases = set()

		def sample(binary, case, tool, *, expect_metric="vmhwm"):
			if expect_metric == "heap":
				heap_cases.add((case, tool))
			slow = (binary, case, tool) == ("head", "credit-streams", "klaw-check-8")
			# Head increases both VmHWM (for vmhwm-gated cases) and PeakAlloc (for heap-gated cases) by +20%.
			peak = 120 if binary in ("head", "head-heap") else 100
			return run.CASES[case], 1, 2 if slow else 1, peak, expect_metric

		with TemporaryDirectory() as directory, patch.object(run, "measure_rust", sample):
			out = Path(directory)
			with redirect_stdout(None), self.assertRaisesRegex(SystemExit, "benchmark regression"):
				run.measure_pairs(BINARIES, out)
			self.assertNotIn(("credit-four", "klaw-check-8"), heap_cases)
			self.assertNotIn(("credit-four", "klaw-live-8"), heap_cases)
			self.assertNotIn(("abp", "klaw-live-8"), heap_cases)
			self.assertIn(("credit-streams", "klaw-check-8"), heap_cases)
			results = json.loads((out / "summary.json").read_text())["results"]
			self.assertEqual(results["abp/klaw-live-8"]["failures"], ["peak RSS"])
			self.assertEqual(results["abp/klaw-live-8"]["memory_metric"], "vmhwm")
			self.assertEqual(results["credit-four/klaw-check-8"]["failures"], ["peak RSS"])
			self.assertEqual(results["credit-four/klaw-check-8"]["memory_metric"], "vmhwm")
			self.assertEqual(results["credit-streams/klaw-live-8"]["failures"], ["peak heap"])
			self.assertEqual(results["credit-streams/klaw-live-8"]["memory_metric"], "heap")
			self.assertEqual(results["credit-streams/klaw-check-8"]["failures"], ["peak heap", "throughput"])
			self.assertEqual(results["dev/credit-live/klaw-check-1"]["failures"], [])
			with (out / "samples.csv").open() as samples:
				revs = [row["revision"] for row in csv.DictReader(samples)]
			order = ["base", "head", "head", "base"] * 2 + ["base", "head"]
			self.assertEqual(revs, order * len(results))


if __name__ == "__main__":
	unittest.main()
