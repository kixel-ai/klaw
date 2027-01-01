"""Tests of run.py's grader that build nothing."""

import argparse
import contextlib
import io
import json
import os
import random
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import run

# Cargo prints a late warning to stderr between a test's name and its result, which libtest writes separately.
CARGO = """#!/bin/sh
printf 'test grade::fixed::endless ... '
printf 'warning: unused variable\\n' >&2
printf 'ok\\ntest grade::fixed::audit ... FAILED\\n'
exit 1
"""

# Builds the crate unless it is $FAIL_TREE's, and reports the tests in $LISTED and $RAN.
GRADING_CARGO = """#!/bin/sh
case "$*" in
*--no-run*) [ "${PWD##*/}" != "$FAIL_TREE" ] ;;
*--list*) printf '%s: test\\n' $LISTED ;;
*grade::*) printf 'test %s ... ok\\n' $RAN ;;
esac
"""
GRADES = ("grade::buggy::catches", "grade::buggy::same", "grade::fixed::audit", "grade::fixed::witnesses", "grade::fixed::same")
TASK = run.TASKS / "01-safety-walk"


@contextlib.contextmanager
def fake_cargo(script, **env):
	"""Put `script` on PATH as Cargo, yielding a scratch directory."""
	with tempfile.TemporaryDirectory() as temp:
		temp = Path(temp)
		cargo = temp / "cargo"
		cargo.write_text(script, encoding="utf-8")
		cargo.chmod(0o755)
		with mock.patch.dict(os.environ, PATH=f"{temp}{os.pathsep}{os.environ['PATH']}", **env):
			yield temp


class Tests(unittest.TestCase):
	def test_stderr_hides_no_result(self):
		log = []
		with fake_cargo(CARGO) as temp:
			passed, tests = run.Grader(temp, local=False).tests(temp, "grade::", log)
		self.assertFalse(passed)
		self.assertEqual(tests, {"grade::fixed::endless": True, "grade::fixed::audit": False})
		self.assertIn("warning: unused variable", log[0])

	def grade(self, *, fail_tree="", listed=GRADES, ran=GRADES):
		with fake_cargo(GRADING_CARGO, FAIL_TREE=fail_tree, LISTED=" ".join(listed), RAN=" ".join(ran)) as temp:
			return run.Grader(temp, local=False).grade(TASK, "")[0]

	def test_first_try_must_compile_in_both_trees(self):
		self.assertTrue(self.grade()["first_try_compile"])
		for tree in ("buggy", "fixed"):
			with self.subTest(tree):
				self.assertFalse(self.grade(fail_tree=tree)["first_try_compile"])

	def test_contract_needs_every_test_by_full_name(self):
		self.assertTrue(self.grade()["contract"])
		for missing in ("grade::buggy::same", "grade::fixed::same"):
			with self.subTest(missing):
				self.assertFalse(self.grade(ran=[name for name in GRADES if name != missing])["contract"])
		self.assertFalse(self.grade(listed=(), ran=())["contract"])

	def test_strip_comments(self):
		for code, want in (
			("a /* .audit(\n.walk( */ b", "a   b"),
			("a /* x /* y */ .audit( */ b", "a   b"),
			("a // .audit(\nb", "a \nb"),
			("a /* never closed", "a "),
			('"// /*" + b // c', '"// /*" + b '),
			(r'''"\"//" + b''', r'''"\"//" + b'''),
			('r#"" // "# + b', 'r#"" // "# + b'),
			(r"""'"' // '"'""", """'"' """),
			(r"""'\'' // x""", r"""'\'' """),
			("fn f<'a, 'b>() {} // 'a'", "fn f<'a, 'b>() {} "),
		):
			with self.subTest(code):
				self.assertEqual(run.strip_comments(code), want)

	def test_strip_comments_from_any_mix(self):
		code = ("x.audit()", "&'a T", "'\"'", r"'\''", r"'\\'", '"/*"', '"*/ //"', r'"\\"', r'"\"/*"', 'r"\\"', 'br##"/* "# "##', "a / b * c")
		comments = ("// \" ' /*", "//", "/* \" */", "/* ' // */", "/*\n/* \" */ r#\" */", "/**/")
		rng = random.Random(0)
		for _ in range(2000):
			parts = [(rng.choice(code), True) if rng.random() < 0.5 else (rng.choice(comments), False) for _ in range(8)]
			source = "\n".join(part for part, _ in parts)
			want = "\n".join(part if kept else "" if part.startswith("//") else " " for part, kept in parts)
			self.assertEqual(run.strip_comments(source), want, source)

	def evaluate(self, runner, *, local=True, sandbox="", home=(), env=None):
		"""Run `runner` as the agent, with `home`'s files in the Cargo home, returning its result and its log."""
		with tempfile.TemporaryDirectory() as temp:
			temp = Path(temp)
			for name in home:
				(temp / "home" / name).parent.mkdir(parents=True, exist_ok=True)
				(temp / "home" / name).write_text(name, encoding="utf-8")
			args = argparse.Namespace(
				runner=runner, sandbox=sandbox, local=local, cargo_home=temp / "home", out=temp / "out",
				mode="one-shot", timeout=60, min_pass_rate=0,
			)
			graded = dict.fromkeys(run.SCORES, True), {}, ""
			with (
				mock.patch.object(run, "preflight"),
				mock.patch.object(run.Grader, "grade", return_value=graded),
				mock.patch.dict(os.environ, env or {}),
				contextlib.redirect_stdout(io.StringIO()),
			):
				run.evaluate([TASK], args)
			result = json.loads((temp / "out" / "results.json").read_text(encoding="utf-8"))["tasks"][0]
			return result, (temp / "out" / TASK.name / "runner.log").read_text(encoding="utf-8")

	def test_cargo_home_seeds_either_config(self):
		for name in ("config", "config.toml"):
			with self.subTest(name):
				self.assertEqual(self.evaluate(f'cat "$CARGO_HOME/{name}"', home=[name])[1], name)

	def test_cargo_home_with_klaw_is_refused(self):
		for source in ("registry/src/index/klaw-0.10.0", "git/db/klaw-0123", "git/checkouts/klaw-0123/abc"):
			for prefix in ("", "01-safety-walk/"):
				with self.subTest(prefix + source), self.assertRaisesRegex(SystemExit, "holds klaw's source"):
					self.evaluate("true", home=[f"{prefix}{source}/lib.rs"])

	def test_resolver_is_read_only_for_a_sandbox(self):
		read_bytes = Path.read_bytes

		def resolv_conf(path):
			if path != Path("/etc/resolv.conf"):
				return read_bytes(path)
			if not sandbox:
				raise FileNotFoundError(path)
			return b"nameserver"

		with mock.patch.object(Path, "read_bytes", resolv_conf):
			sandbox = ""
			self.assertEqual(self.evaluate("true")[0]["runner_exit"], 0)
			sandbox = "env RESOLVER={resolver}"
			self.assertEqual(self.evaluate('cat "$RESOLVER"', sandbox=sandbox)[1], "nameserver")

	def test_ran_cargo_wherever_it_builds(self):
		edit = "echo '// mine' >> starter/src/model.rs"
		for local in (True, False):
			for runner, ran in (
				(edit, False),
				(f"{edit}; echo '[[package]]' >> starter/Cargo.lock", True),
				(f"{edit}; mkdir starter/target", True),
			):
				with self.subTest(runner, local=local):
					result, _ = self.evaluate(runner, local=local)
					self.assertEqual(result["ran_cargo"], ran)
					self.assertEqual(result["first_try_compile"], not ran)

	def test_agent_inherits_no_target_dir(self):
		env = dict.fromkeys(run.TARGET_DIRS, "/elsewhere")
		self.assertNotIn("/elsewhere", self.evaluate("env", env=env)[1])


if __name__ == "__main__":
	unittest.main()
