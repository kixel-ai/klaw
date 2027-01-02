"""Exercise release admission with synthetic Actions responses and real Git objects. Never dispatch a workflow."""

import contextlib
import io
import json
import os
import subprocess
import tempfile
import tomllib
import unittest
from datetime import datetime, timezone
from pathlib import Path
from unittest.mock import patch

import release_check as gate

GREEN = {"status": "completed", "conclusion": "success"}
NOW = datetime(2027, 1, 2, 12, 0, tzinfo=timezone.utc)
STARTED = "2027-01-02T00:36:14Z"
SHA = "a" * 40
REPO = {"full_name": "kixel-ai/klaw"}
FAST = {"advisories", "eval-check", "fuzz-smoke", "tlc-oracle"}
NIGHTLY = gate.workflow(".github/workflows/nightly.yml")["jobs"]["nightly"]
MATRIX = NIGHTLY["strategy"]["matrix"]["suite"]
QUEST_TOML = tomllib.loads(Path("quest.toml").read_text())


def quest_json(*args):
	out = subprocess.check_output(["quest", "test", "--all", "--platform", "linux/x86_64", *args, "--json"], text=True)
	return json.loads(out)["include"]


class Workflow(unittest.TestCase):
	def test_release_path(self):
		release = gate.workflow(".github/workflows/release.yml")
		skip = release["on"]["workflow_dispatch"]["inputs"]["skip_async_checks"]
		self.assertEqual(skip["type"], "boolean")
		self.assertIs(skip["default"], False)

		recover = next(step for step in release["jobs"]["plan"]["steps"] if step.get("id") == "recover")
		self.assertIn("cargo package --locked --no-verify", recover["run"])

		package = release["jobs"]["package"]
		self.assertEqual(package["permissions"], {"contents": "read", "actions": "read"})
		self.assertGreaterEqual(package["timeout-minutes"], 60)
		self.assertFalse(any("setup-mbx" in step.get("uses", "") for step in package["steps"]))
		steps = {s["run"]: s for s in package["steps"] if "run" in s}
		for command in ("python3 .github/scripts/release_check.py", "nix develop --command just eval-check tlc-oracle fuzz-smoke"):
			self.assertNotIn("if", steps[command])
			self.assertFalse(steps[command].get("continue-on-error"))
		self.assertEqual(steps["python3 .github/scripts/release_check.py"]["id"], "nightly")
		site_step = steps["nix develop --command just site-check site-browser-check"]
		self.assertEqual(site_step["if"], "steps.nightly.outputs.site_changed != 'false'")
		self.assertFalse(site_step.get("continue-on-error"))
		install_quest = next(step for step in package["steps"] if step.get("name") == "Install quest")
		self.assertEqual(install_quest["if"], "steps.nightly.outputs.site_changed != 'false'")

		publish = release["jobs"]["publish"]
		self.assertIn("package", publish["needs"])
		self.assertFalse(any("setup-nix" in step.get("uses", "") for step in publish["steps"]))
		self.assertFalse(any("nix " in step.get("run", "") for step in publish["steps"]))
		publish_runs = "\n".join(step.get("run", "") for step in publish["steps"])
		self.assertIn("cargo package --locked --no-verify", publish_runs)
		self.assertIn("cargo publish --locked --no-verify", publish_runs)

		self.assertGreaterEqual(release["jobs"]["build-site"]["timeout-minutes"], 30)

	def test_task_coverage(self):
		run = next(step for step in NIGHTLY["steps"] if step.get("id") == "run")
		all_nightly = {entry["task"]: entry for entry in quest_json("--tier", "nightly")}
		selected = {}
		for suite in MATRIX:
			if suite == "fast":
				selected[suite] = sorted(
					task for fast_suite in sorted(FAST) for entry in quest_json("--only", fast_suite) for task in [entry["task"]]
				)
				self.assertCountEqual(selected[suite], FAST)
				continue
			args = subprocess.check_output(
				["bash", "-ec", 'nix() { printf "%s\\n" "$@"; }\n' + run["run"]],
				env=os.environ | {"SUITE": suite, "RUNNER_TEMP": "/tmp"}, text=True,
			).splitlines()
			self.assertEqual(args[:5], ["develop", "--command", "quest", "test", "--all"])
			quest_args = args[5:]
			report = quest_args.index("--report")
			del quest_args[report : report + 2]
			if suite == "site":
				self.assertIn("--no-cache", quest_args)
				env_idx = quest_args.index("--env")
				self.assertEqual(quest_args[env_idx + 1], "site:KLAW_SITE_BROWSER=1")
				del quest_args[env_idx : env_idx + 2]
				quest_args.remove("--no-cache")
			selected[suite] = [entry["task"] for entry in quest_json(*quest_args)]

		expected_rust = ["manifest-check", "deny", "clippy", "wasm-check", "test", "doc", "doctest", "bench-check"]
		self.assertCountEqual(selected["rust"], expected_rust)
		self.assertNotIn("miri-smoke", selected["rust"])
		self.assertNotIn("tlc-oracle-fixtures", selected["rust"])
		for suite in MATRIX:
			if suite not in ("rust", "fast"):
				self.assertEqual(selected[suite], [suite])

		seen = [task for tasks in selected.values() for task in tasks]
		self.assertEqual(len(seen), len(set(seen)), f"duplicate task selection: {seen}")
		skipped = {"lint", "actionlint", "quest-check", "miri-smoke", "tlc-oracle-fixtures"}
		self.assertEqual(set(seen) | skipped, set(all_nightly))
		self.assertEqual(set(all_nightly) | {"x86-check"}, set(QUEST_TOML["tests"]))

		setup = next(step for step in NIGHTLY["steps"] if step.get("id") == "setup")
		self.assertIn("setup-mbx", setup["uses"])
		self.assertEqual(setup["if"], "matrix.suite != 'rattle-prove' && !startsWith(matrix.suite, 'miri')")
		for suite, tasks in selected.items():
			uses_mbx = any("mbx" in all_nightly[task]["caches"] for task in tasks)
			runs_setup = suite != "rattle-prove" and not suite.startswith("miri")
			self.assertEqual(runs_setup, uses_mbx, f"setup-mbx mismatch for {suite}")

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
			run_started_at=STARTED,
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
			"workflows/nightly.yml/runs?branch=main&per_page=1": self.runs,
			"runs/123/attempts/2/jobs?per_page=100": self.page,
		}
		self.enterContext(patch.object(gate, "api", side_effect=responses.__getitem__))
		self.enterContext(patch.object(gate, "workflow", return_value={"jobs": {"nightly": NIGHTLY}}))
		self.enterContext(patch.object(gate, "now", return_value=NOW))

	def test_one_complete_attempt(self):
		with contextlib.redirect_stdout(io.StringIO()):
			for event in ("schedule", "workflow_dispatch"):
				self.run["event"] = event
				self.assertEqual(gate.nightly(), SHA)

	def test_newer_failed_or_running_nightly_fails_closed(self):
		for conclusion in ("failure", "cancelled", "timed_out", "skipped"):
			failed = dict(self.run, id=124, run_attempt=1, conclusion=conclusion)
			with self.subTest(conclusion=conclusion), patch.dict(self.runs, workflow_runs=[failed, self.run]):
				with self.assertRaisesRegex(SystemExit, f"concluded with {conclusion!r}"):
					gate.nightly()
		for status in ("queued", "in_progress"):
			rerunning = dict(self.run, id=124, run_attempt=2, status=status, conclusion=None)
			with self.subTest(status=status), patch.dict(self.runs, workflow_runs=[rerunning, self.run]):
				with self.assertRaisesRegex(SystemExit, f"is still {status!r}"):
					gate.nightly()

	def test_stale_and_future_nightly_rejected(self):
		with contextlib.redirect_stdout(io.StringIO()):
			with patch.dict(self.run, run_started_at="2026-12-30T12:00:00Z"):
				self.assertEqual(gate.nightly(), SHA)
			with patch.dict(self.run, run_started_at="2027-01-02T12:04:00Z"):
				self.assertEqual(gate.nightly(), SHA)
		with patch.dict(self.run, run_started_at="2026-12-30T11:59:59Z"):
			with self.assertRaisesRegex(SystemExit, "older than 72 hours"):
				gate.nightly()
		with patch.dict(self.run, run_started_at="2027-01-02T12:06:00Z"):
			with self.assertRaisesRegex(SystemExit, "in the future"):
				gate.nightly()
		for bad in ("2027-01-02", "2027-01-02T00:00:00+00:00", "", None):
			with self.subTest(timestamp=bad), patch.dict(self.run, run_started_at=bad):
				with self.assertRaisesRegex(SystemExit, "Invalid Nightly timestamp"):
					gate.nightly()

	def test_missing_sanitizer_runner(self):
		tasks = QUEST_TOML["tests"]
		for suite, task in tasks.items():
			if task["run"].split()[:2] in (["just", "miri"], ["just", "tsan"]):
				with patch.dict(NIGHTLY["strategy"]["matrix"], suite=[s for s in MATRIX if s != suite]):
					with self.assertRaisesRegex(SystemExit, "Missing Nightly runners"):
						gate.expected_jobs()

	def test_missing_or_unreadable(self):
		self.runs["workflow_runs"] = []
		with self.assertRaisesRegex(SystemExit, "No Nightly run"):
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
			with patch.dict(os.environ, GITHUB_EVENT_NAME=event, SKIP_ASYNC_CHECKS=skip), self.assertRaisesRegex(SystemExit, "No Nightly run"):
				gate.main()
		with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()) as log:
			summary = Path(directory, "summary")
			output = Path(directory, "output")
			with patch.dict(
				os.environ,
				GITHUB_EVENT_NAME="workflow_dispatch",
				SKIP_ASYNC_CHECKS="true",
				GITHUB_STEP_SUMMARY=str(summary),
				GITHUB_OUTPUT=str(output),
			):
				gate.main()
			self.assertIn("::warning::", log.getvalue())
			self.assertIn("SKIPPED", summary.read_text())
			self.assertEqual(output.read_text().strip(), "site_changed=true")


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
		self.assertFalse(gate.covers(self.base, self.base))
		bump = {path: data.replace('version = "0.10.1"', 'version = "0.11.0"').replace('klaw = "0.10"', 'klaw = "0.11"')
			for path, data in self.files.items()}
		self.assertTrue(all(bump[p] != self.files[p] for p in bump))
		docs = {"CHANGELOG.md", "README.md", "VISION.md", "llms.txt", "AGENTS.md", "quest/a/b.md", "skills/a/SKILL.md"}
		self.assertTrue(gate.covers(self.base, self.commit(bump | dict.fromkeys(docs, "release"), self.base)))

	def test_site_changed_classification(self):
		for path in ("VISION.md", "AGENTS.md", "quest/new.md"):
			head = self.commit({path: "notes"}, self.base)
			with self.subTest(path=path):
				self.assertFalse(gate.covers(self.base, head))
			gate.git("restore", "--source", self.base, "--staged", "--worktree", "--", path)
		starter = "eval/cold-start/tasks/sample/starter/Cargo.toml"
		head = self.commit({starter: self.files[starter].replace("0.10", "0.11")}, self.base)
		self.assertFalse(gate.covers(self.base, head))
		gate.git("restore", "--source", self.base, "--staged", "--worktree", "--", starter)

		for path in ("CHANGELOG.md", "README.md", "llms.txt", "skills/klaw/SKILL.md"):
			head = self.commit({path: "updated"}, self.base)
			with self.subTest(path=path):
				self.assertTrue(gate.covers(self.base, head))
			gate.git("restore", "--source", self.base, "--staged", "--worktree", "--", path)
		for path in gate.CARGO:
			head = self.commit({path: self.files[path].replace('version = "0.10.1"', 'version = "0.11.0"')}, self.base)
			with self.subTest(path=path):
				self.assertTrue(gate.covers(self.base, head))
			gate.git("restore", "--source", self.base, "--staged", "--worktree", "--", path)

		site_paths = QUEST_TOML["tests"]["site"]["paths"]
		for path in (*gate.DOCS, *gate.CARGO, "skills/klaw/SKILL.md"):
			in_site = any(path == p or (p.endswith("/") and path.startswith(p)) for p in site_paths)
			self.assertEqual(gate.affects_site(path), in_site, f"site_changed mismatch for {path}")

	def test_main_writes_site_changed_output(self):
		output = Path(self.enterContext(tempfile.TemporaryDirectory()), "output")
		with patch.object(gate, "nightly", return_value=self.base):
			with patch.dict(os.environ, GITHUB_EVENT_NAME="push", SKIP_ASYNC_CHECKS="false", GITHUB_SHA=self.base, GITHUB_OUTPUT=str(output)):
				gate.main()
			self.assertEqual(output.read_text().strip(), "site_changed=false")
			output.write_text("")
			head = self.commit({"CHANGELOG.md": "release notes"}, self.base)
			with patch.dict(os.environ, GITHUB_EVENT_NAME="push", SKIP_ASYNC_CHECKS="false", GITHUB_SHA=head, GITHUB_OUTPUT=str(output)):
				gate.main()
			self.assertEqual(output.read_text().strip(), "site_changed=true")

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
