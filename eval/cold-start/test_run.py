"""Tests of run.py's grader that build nothing."""

import os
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


class Tests(unittest.TestCase):
	def test_stderr_hides_no_result(self):
		with tempfile.TemporaryDirectory() as temp:
			temp = Path(temp)
			cargo = temp / "cargo"
			cargo.write_text(CARGO, encoding="utf-8")
			cargo.chmod(0o755)
			log = []
			with mock.patch.dict(os.environ, PATH=f"{temp}{os.pathsep}{os.environ['PATH']}"):
				passed, tests = run.Grader(temp, local=False).tests(temp, "grade::", log)
		self.assertFalse(passed)
		self.assertEqual(tests, {"grade::fixed::endless": True, "grade::fixed::audit": False})
		self.assertIn("warning: unused variable", log[0])


if __name__ == "__main__":
	unittest.main()
