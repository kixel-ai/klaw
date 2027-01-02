"""Exercise release admission with synthetic Actions responses and real Git objects. Never dispatch a workflow."""

import contextlib
import io
import json
import os
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest.mock import patch

import release_check as gate

GREEN = {"status": "completed", "conclusion": "success"}
SHA = "a" * 40
REPO = {"full_name": "kixel-ai/klaw"}
FAST = {"advisories", "eval-check", "fuzz-smoke", "tlc-oracle"}
NIGHTLY = gate.workflow(".github/workflows/nightly.yml")["jobs"]["nightly"]
MATRIX = NIGHTLY["strategy"]["matrix"]["suite"]


class Workflow(unittest.TestCase):
	def test_release_path(self):
		release = gate.workflow(".github/workflows/release.yml")
		skip = release["on"]["workflow_dispatch"]["inputs"]["skip_async_checks"]
		self.assertEqual(skip["type"], "boolean")
		self.assertIs(skip["default"], False)
		package = release["jobs"]["package"]
		self.assertEqual(package["permissions"], {"contents": "read", "actions": "read"})
		steps = {s["run"]: s for s in package["steps"] if "run" in s}
		for command in ("python3 .github/scripts/release_check.py", "nix develop --command just eval-check tlc-oracle fuzz-smoke"):
			self.assertNotIn("if", steps[command])
			self.assertFalse(steps[command].get("continue-on-error"))
		self.assertIn("package", release["jobs"]["publish"]["needs"])

	def test_task_coverage(self):
		run = next(step for step in NIGHTLY["steps"] if step.get("id") == "run")
		args = subprocess.check_output(
			["bash", "-ec", 'nix() { printf "%s\\n" "$@"; }\n' + run["run"]],
			env=os.environ | {"SUITE": "rust", "RUNNER_TEMP": "/tmp"}, text=True,
		).splitlines()
		self.assertIn("--tier", args)
		self.assertEqual(args[args.index("--tier") + 1], "nightly")
		skips = [args[i + 1] for i, arg in enumerate(args) if arg == "--skip"]
		self.assertCountEqual(skips, (set(MATRIX) - {"fast", "rust"}) | FAST | {"lint", "actionlint", "quest-check"})
		self.assertFalse(NIGHTLY["strategy"]["fail-fast"])
		self.assertEqual(NIGHTLY["name"], "nightly (${{ matrix.suite }})")
		self.assertEqual(run["name"], "Run ${{ matrix.suite }}")
		gate.expected_jobs()

	def test_independent_failures_and_reports(self):
		directory = self.enterContext(tempfile.TemporaryDirectory())
		output = Path(directory, "output")
		env = os.environ | {"RUNNER_TEMP": directory, "GITHUB_OUTPUT": str(output)}
		steps = {}
		for step in NIGHTLY["steps"]:
			suite = step.get("env", {}).get("FAST_SUITE")
			if not suite:
				continue
			self.assertEqual(step["name"], f"Run {suite}")
			self.assertEqual(step["id"], suite)
			self.assertIn("!cancelled()", step["if"])
			self.assertFalse(step.get("continue-on-error"))
			output.write_text("")
			Path(directory, suite).mkdir()
			fail = suite in {"advisories", "fuzz-smoke"}
			stub = f'nix() {{ echo "$@"; return {int(fail)}; }}\nexport -f nix\n'
			result = subprocess.run(["bash", "-ec", stub + step["run"]], env=env | step["env"], capture_output=True, text=True)
			self.assertEqual(result.returncode, int(fail))
			self.assertIn(f"--only {suite} --report {directory}/{suite}", result.stdout)
			outputs = dict(line.split("=", 1) for line in output.read_text().splitlines())
			steps[suite] = dict(outputs=outputs, outcome="failure" if fail else "success")
		self.assertEqual(set(steps), FAST)
		post = next(s for s in NIGHTLY["steps"] if "STEPS" in s.get("env", {}))
		self.assertIn("always()", post["if"])
		log = subprocess.check_output(
			["bash", "-ec", 'nix() { echo "$@"; return 1; }\n' + post["run"]],
			env=env | {"STEPS": json.dumps(steps)}, text=True,
		)
		for suite, step in steps.items():
			self.assertIn(f"ci post --job nightly-{suite} --status {step['outcome']}", log)
			self.assertIn(f"--report {directory}/{suite}", log)


class Evidence(unittest.TestCase):
	def setUp(self):
		self.run = dict(
			GREEN, id=123, run_attempt=2, name="Nightly", path=".github/workflows/nightly.yml", event="schedule",
			repository=REPO, head_repository=REPO, head_branch="main", head_sha=SHA, head_commit={"id": SHA},
		)
		self.jobs = [
			dict(
				GREEN, run_id=123, run_attempt=2, workflow_name="Nightly", head_sha=SHA, head_branch="main",
				name=f"nightly ({suite})", steps=[dict(GREEN, name=f"Run {s}") for s in (FAST if suite == "fast" else [suite])],
			)
			for suite in MATRIX
		]
		self.runs = {"workflow_runs": [self.run]}
		self.page = {"total_count": len(self.jobs), "jobs": self.jobs}
		responses = {
			"workflows/nightly.yml/runs?branch=main&status=success&per_page=1": self.runs,
			"runs/123/attempts/2/jobs?per_page=100": self.page,
		}
		self.enterContext(patch.object(gate, "api", side_effect=responses.__getitem__))
		self.enterContext(patch.object(gate, "workflow", return_value={"jobs": {"nightly": NIGHTLY}}))

	def test_one_complete_attempt(self):
		with contextlib.redirect_stdout(io.StringIO()):
			for event in ("schedule", "workflow_dispatch"):
				self.run["event"] = event
				self.assertEqual(gate.nightly(), SHA)

	def test_missing_sanitizer_runner(self):
		tasks = tomllib.loads(Path("quest.toml").read_text())["tests"]
		for suite, task in tasks.items():
			if task["run"].split()[:2] in (["just", "miri"], ["just", "tsan"]):
				with patch.dict(NIGHTLY["strategy"]["matrix"], suite=[s for s in MATRIX if s != suite]):
					with self.assertRaisesRegex(SystemExit, "Missing Nightly runners"):
						gate.expected_jobs()

	def test_missing_or_unreadable(self):
		self.runs["workflow_runs"] = []
		with self.assertRaisesRegex(SystemExit, "No Nightly"):
			gate.nightly()
		with patch.object(gate, "api", side_effect=subprocess.CalledProcessError(1, "gh")):
			with self.assertRaises(subprocess.CalledProcessError):
				gate.nightly()

	def test_run_identity_and_result(self):
		for key, value in dict(
			name="Renamed", path=".github/workflows/other.yml", event="pull_request", repository={"full_name": "fork/klaw"},
			head_repository={"full_name": "fork/klaw"}, head_branch="other", head_commit={"id": "b" * 40},
			status="in_progress", conclusion="cancelled", id="../1", run_attempt=0,
		).items():
			with self.subTest(key=key), patch.dict(self.run, {key: value}), self.assertRaises(SystemExit):
				gate.nightly()
		for job in self.jobs:
			job["head_sha"] = "HEAD"
		with patch.dict(self.run, head_sha="HEAD", head_commit={"id": "HEAD"}), self.assertRaises(SystemExit):
			gate.nightly()

	def test_job_identity_and_result(self):
		for key, value in dict(
			name="nightly (renamed)", head_sha="b" * 40, head_branch="other", workflow_name="Other",
			run_id=124, run_attempt=1, status="queued", conclusion="cancelled",
		).items():
			with self.subTest(key=key), patch.dict(self.jobs[0], {key: value}), self.assertRaises(SystemExit):
				gate.nightly()
		with patch.dict(self.jobs[0], self.jobs[1]), self.assertRaises(SystemExit):
			gate.nightly()

	def test_no_partial_attempt_or_truncated_page(self):
		with patch.dict(self.page, total_count=len(self.jobs) + 1), self.assertRaises(SystemExit):
			gate.nightly()
		for job in self.jobs:
			others = [j for j in self.jobs if j != job]
			with self.subTest(job=job["name"]), patch.dict(self.page, total_count=len(others), jobs=others), self.assertRaises(SystemExit):
				gate.nightly()
			with patch.dict(job, conclusion="failure"), self.assertRaises(SystemExit):
				gate.nightly()
			for step in job["steps"]:
				with self.subTest(step=step["name"]), patch.dict(step, conclusion="skipped"), self.assertRaises(SystemExit):
					gate.nightly()

	def test_only_an_explicit_dispatch_can_skip(self):
		self.runs["workflow_runs"] = []
		for event, skip in [("push", "true"), ("push", "false"), ("workflow_dispatch", "false")]:
			with patch.dict(os.environ, GITHUB_EVENT_NAME=event, SKIP_ASYNC_CHECKS=skip), self.assertRaisesRegex(SystemExit, "No Nightly"):
				gate.main()
		with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()) as log:
			summary = Path(directory, "summary")
			with patch.dict(os.environ, GITHUB_EVENT_NAME="workflow_dispatch", SKIP_ASYNC_CHECKS="true", GITHUB_STEP_SUMMARY=str(summary)):
				gate.main()
			self.assertIn("::warning::", log.getvalue())
			self.assertIn("SKIPPED", summary.read_text())


class Changes(unittest.TestCase):
	def setUp(self):
		lock = """version = 4
[[package]]
name = "hashbrown"
version = "0.17.2"
source = "registry"
[[package]]
name = "klaw"
version = "0.10.1"
"""
		self.files = {
			"Cargo.toml": """[package]
name = "klaw"
version = "0.10.1"
[dependencies]
hashbrown = "0.17.2"
[profile.dev]
debug = 0
[lints.rust]
unsafe_code = "deny"
""",
			"Cargo.lock": lock,
			"site/wasm/Cargo.lock": lock + '[[package]]\nname = "playground"\nversion = "0.0.0"\n',
			"eval/cold-start/tasks/sample/starter/Cargo.toml": '[dev-dependencies]\nklaw = "0.10"\n',
		}
		self.enterContext(contextlib.chdir(self.enterContext(tempfile.TemporaryDirectory())))
		gate.git("init", "-q")
		self.base = self.commit(self.files | {"src/lib.rs": "fn f() {}", "quest/old.md": "task"})

	def commit(self, files, parent=None):
		for path, contents in files.items():
			Path(path).parent.mkdir(parents=True, exist_ok=True)
			Path(path).write_text(contents)
		gate.git("add", "-A", "-f")
		tree = gate.git("write-tree").strip()
		parents = ["-p", parent] if parent else []
		head = gate.git("-c", "user.name=test", "-c", "user.email=test@example.org", "commit-tree", tree, *parents, "-m", "test")
		gate.git("update-ref", "HEAD", head.strip())
		return head.decode().strip()

	def test_same_commit_and_routine_bump(self):
		gate.covers(self.base, self.base)
		bump = {path: data.replace('version = "0.10.1"', 'version = "0.11.0"').replace('klaw = "0.10"', 'klaw = "0.11"')
			for path, data in self.files.items()}
		self.assertTrue(all(bump[p] != self.files[p] for p in bump))
		docs = {"CHANGELOG.md", "README.md", "VISION.md", "llms.txt", "AGENTS.md", "quest/a/b.md", "skills/a/SKILL.md"}
		gate.covers(self.base, self.commit(bump | dict.fromkeys(docs, "release"), self.base))

	def test_unrelated_and_wrong_checkout(self):
		other = self.commit({"README.md": "unrelated"})
		with self.assertRaisesRegex(SystemExit, "dispatch a fresh Release on main"):
			gate.covers(self.base, other)
		with self.assertRaisesRegex(SystemExit, "Checkout"):
			gate.covers(self.base, self.base)

	def test_release_rerun_pins_the_old_commit(self):
		newer = self.commit({"README.md": "main moved"}, self.base)
		gate.git("update-ref", "HEAD", self.base)
		with self.assertRaisesRegex(SystemExit, "dispatch a fresh Release on main"):
			gate.covers(newer, self.base)

	def test_runtime_changes(self):
		for path in ("src/lib.rs", ".github/workflows/nightly.yml", "flake.lock", "site/wasm/Cargo.toml",
			"quest.toml", "skills-other/file", "eval/cold-start/tasks/a/b/starter/Cargo.toml", "README.md\nsrc.rs"):
			head = self.commit({path: "change"}, self.base)
			with self.subTest(path=path), self.assertRaisesRegex(SystemExit, "does not cover"):
				gate.covers(self.base, head)
			gate.git("restore", "--source", self.base, "--staged", "--worktree", "--", path)

	def test_rename_into_allowed_tree_and_symlink(self):
		Path("quest/old.md").rename("quest/new.md")
		gate.covers(self.base, self.commit({}, self.base))
		Path("src/lib.rs").rename("quest/lib.md")
		with self.assertRaisesRegex(SystemExit, "src/lib.rs"):
			gate.covers(self.base, self.commit({}, self.base))
		Path("quest/lib.md").rename("src/lib.rs")
		Path("README.md").symlink_to("src/lib.rs")
		with self.assertRaisesRegex(SystemExit, "file mode"):
			gate.covers(self.base, self.commit({}, self.base))

	def test_non_version_edits(self):
		for path, old, new in [
			("Cargo.toml", "0.17.2", "0.18.0"), ("Cargo.toml", "debug = 0", "debug = false"),
			("Cargo.toml", 'unsafe_code = "deny"', 'unsafe_code = "allow"'),
			("Cargo.lock", "0.17.2", "0.18.0"), ("site/wasm/Cargo.lock", "0.0.0", "0.0.1"),
			("eval/cold-start/tasks/sample/starter/Cargo.toml", "klaw =", 'other = "0.1"\nklaw ='),
		]:
			changed = self.files[path].replace(old, new)
			self.assertNotEqual(changed, self.files[path])
			head = self.commit(self.files | {path: changed}, self.base)
			with self.subTest(path=path, change=old), self.assertRaisesRegex(SystemExit, "Non-version"):
				gate.covers(self.base, head)


if __name__ == "__main__":
	unittest.main()
