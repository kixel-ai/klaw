"""Require one complete green Nightly attempt whose code covers this release."""

import json
import os
import re
import subprocess
import tomllib
from pathlib import Path

REPO = "kixel-ai/klaw"
NIGHTLY = ".github/workflows/nightly.yml"
CARGO = ("Cargo.toml", "Cargo.lock", "site/wasm/Cargo.lock")
DOCS = {"CHANGELOG.md", "llms.txt", "README.md", "VISION.md", "AGENTS.md"}


def require(condition, message):
	if not condition:
		raise SystemExit(message)


def api(path):
	return json.loads(subprocess.check_output(["gh", "api", f"repos/{REPO}/actions/{path}"]))


def workflow(path):
	return json.loads(subprocess.check_output(["yq", "-o=json", ".", path]))


def expected_jobs():
	job = workflow(NIGHTLY)["jobs"]["nightly"]
	matrix = job["strategy"]["matrix"]["suite"]
	# Full sweeps must have dedicated runners. A smoke test cannot stand in for a slice.
	tasks = tomllib.loads(Path("quest.toml").read_text())["tests"]
	for command in ("miri", "tsan"):
		names = {name for name, task in tasks.items() if re.search(rf"\bjust {command}(?:\s|$)", task["run"])}
		require(names and names.issubset(matrix), f"Missing Nightly runners for just {command}")
	fast = {step["name"] for step in job["steps"] if "FAST_SUITE" in step.get("env", {})}
	require(fast and "fast" in matrix, "Missing fast Nightly suites")
	return {f"nightly ({suite})": fast if suite == "fast" else {f"Run {suite}"} for suite in matrix}


def successful(record):
	return record["status"] == "completed" and record["conclusion"] == "success"


def nightly():
	# The filter selects the candidate. Verify its identity, status and complete attempt independently.
	runs = api("workflows/nightly.yml/runs?branch=main&status=success&per_page=1")["workflow_runs"]
	require(len(runs) == 1, "No Nightly success on main")
	run = runs[0]
	require(
		run["name"] == "Nightly" and run["path"] == NIGHTLY and run["event"] in ("schedule", "workflow_dispatch")
		and run["repository"]["full_name"] == run["head_repository"]["full_name"] == REPO
		and run["head_branch"] == "main" and successful(run),
		"Expected a successful Nightly on kixel-ai/klaw main",
	)
	sha = run["head_sha"]
	require(re.fullmatch("[0-9a-f]{40}", sha) and sha == run["head_commit"]["id"], "Invalid Nightly commit")
	run_id, attempt = run["id"], run["run_attempt"]
	require(all(type(n) is int and n > 0 for n in (run_id, attempt)), "Invalid Nightly run or attempt")
	# A rerun of just the failed jobs cannot establish a complete pass. Reject truncated pages too.
	page = api(f"runs/{run_id}/attempts/{attempt}/jobs?per_page=100")
	jobs = page["jobs"]
	expected = expected_jobs()
	require(page["total_count"] == len(jobs) == len(expected), "Incomplete Nightly job list")
	for job in jobs:
		name = job["name"]
		require(name in expected, f"Unexpected or duplicate Nightly job {name!r}")
		required = expected.pop(name)
		require(
			job["run_id"] == run_id and job["run_attempt"] == attempt and job["head_sha"] == sha
			and job["workflow_name"] == "Nightly" and job["head_branch"] == "main" and successful(job),
			f"Missing successful {name} in Nightly {run_id} attempt {attempt} on {sha}",
		)
		# A green job may contain skipped steps.
		passed = {step["name"] for step in job["steps"] if successful(step)}
		require(required <= passed, f"Missing successful steps in {name}: {required - passed}")
	print(f"Verified https://github.com/{REPO}/actions/runs/{run_id}/attempts/{attempt} at {sha}")
	return sha


def git(*args):
	return subprocess.check_output(["git", *args])


def without_version(commit, path):
	data = tomllib.loads(git("cat-file", "blob", f"{commit}:{path}").decode())
	if path == "Cargo.toml":
		package = data["package"]
		require(package["name"] == "klaw", "Expected the klaw manifest")
	elif path.endswith(".lock"):
		[package] = [p for p in data["package"] if p["name"] == "klaw" and "source" not in p]
	else:
		package = data["dev-dependencies"]
	key = "klaw" if path.startswith("eval/") else "version"
	require(isinstance(package.pop(key), str), f"Invalid klaw version in {path}")
	# TOML booleans, integers and floats compare equal in Python (False == 0 == 0.0).
	return json.dumps(data, sort_keys=True, allow_nan=False)


def covers(base, head):
	require(git("rev-parse", "HEAD").decode().strip() == head, "Checkout does not match the release commit")
	ancestry = subprocess.run(["git", "merge-base", "--is-ancestor", base, head])
	if ancestry.returncode == 1:
		raise SystemExit(
			f"Nightly {base} is not an ancestor of release {head}. A rerun keeps the old release SHA. "
			"After Nightly passes on the intended release commit, dispatch a fresh Release on main."
		)
	ancestry.check_returncode()
	# Keep both sides of renames, unusual filenames and mode changes visible. No checkout or text conversion.
	diff = git("diff", "--raw", "-z", "--no-renames", "--ignore-submodules=none", base, head, "--")
	fields = iter(diff.split(b"\0")[:-1])
	for change, raw in zip(fields, fields, strict=True):
		path = raw.decode()
		old, new, *_ = change.decode().removeprefix(":").split()
		require({old, new} <= {"100644", "000000"}, f"Unsupported file mode for {path!r}")
		if path in DOCS or path.startswith(("skills/", "quest/")):
			continue
		require(
			path in CARGO or re.fullmatch("eval/cold-start/tasks/[^/]+/starter/Cargo[.]toml", path),
			f"Nightly does not cover {path!r}. Run Nightly on main before releasing.",
		)
		require(without_version(base, path) == without_version(head, path), f"Non-version change in {path!r}")


def main():
	if os.environ["GITHUB_EVENT_NAME"] == "workflow_dispatch" and os.environ["SKIP_ASYNC_CHECKS"] == "true":
		warning = "EMERGENCY OVERRIDE — SKIPPED Nightly Miri and TSan checks for this release"
		print(f"::warning::{warning}")
		with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
			print(f"## {warning}", file=summary)
		return
	covers(nightly(), os.environ["GITHUB_SHA"])


if __name__ == "__main__":
	try:
		main()
	except (KeyError, TypeError, ValueError, subprocess.CalledProcessError) as error:
		raise SystemExit(f"Cannot verify Nightly evidence: {error}") from None
