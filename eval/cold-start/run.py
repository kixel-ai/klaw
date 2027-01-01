#!/usr/bin/env python3
"""Grade how well a coding agent uses klaw from its docs alone, or check the grader against its reference solutions.

See README.md for the modes and what each score means.
"""

import argparse
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from pathlib import Path

EVAL = Path(__file__).resolve().parent
ROOT = EVAL.parents[1]
TASKS = EVAL / "tasks"
SCRATCH = ROOT / ".tmp" / "klaw-eval"
SUBMISSION = Path("src/model.rs")
# What every task's grade.rs must define; its other tests make up the `contract` score.
CATCHES, AUDIT, WITNESSES = "grade::buggy::catches", "grade::fixed::audit", "grade::fixed::witnesses"
REQUIRED = ("first_try_compile", "audit", "witnesses", "catches_bug", "contract", "own_tests")
# `uses_api` is informational: a submission may reach the same verdict through an equivalent call.
SCORES = (*REQUIRED, "uses_api")
# A submission's search may never end, so it is stopped at whichever comes first. Every reference takes seconds.
GRADE_SECONDS = 300
# macOS enforces no such limit.
GRADE_BYTES = 16 << 30 if sys.platform == "linux" else None
AGENT_CREDENTIALS = {"ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "OPENAI_API_KEY"}
SECRET_SUFFIXES = ("_API_KEY", "_TOKEN")
# Each would send an attempt's build output outside its workspace, where others could find it.
TARGET_DIRS = {"CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"}
# What one attempt's Cargo home takes from the shared one. Cargo reads `config` and `config.toml`.
CARGO_HOME_SEEDS = {"registry", "git", "config", "config.toml", ".package-cache"}
# Where a Cargo home keeps klaw's source: a registry's cache, index, and src, and a git dependency's clones.
KLAW_SOURCES = ("**/registry/*/*/klaw-*", "**/git/db/klaw-*", "**/git/checkouts/klaw-*")
# The Rust tokens that can hold a comment's opening, and the openings themselves.
RUST_TOKEN = re.compile(
	r"""//[^\n]*|/\*|r(#*)".*?"\1|"(?:\\.|[^"\\])*"|'(?:\\.[^'\n]*|[^'\\\n])'""", re.DOTALL
)
BLOCK_EDGE = re.compile(r"/\*|\*/")


def build_env(base=None, **overrides):
	"""Keep provider credentials out of Cargo builds and grader subprocesses."""
	env = dict(os.environ if base is None else base)
	env.update(overrides)
	return {name: value for name, value in env.items() if not name.endswith(SECRET_SUFFIXES)}


def execute(command, *, timeout, memory=None, stderr=subprocess.STDOUT, **options):
	"""Run `command` in its own process group, returning its exit code (`None` on timeout) and output.

	The output includes stderr unless `stderr` names a file for it.
	"""
	if memory is not None:
		command = ("sh", "-c", 'ulimit -v "$0" && exec "$@"', str(memory >> 10), *command)
	# A file, as a process the command leaves behind could hold a pipe open.
	with tempfile.TemporaryFile() as log:
		try:
			process = subprocess.Popen(
				command, stdout=log, stderr=stderr, start_new_session=True, **options
			)
		except FileNotFoundError as error:
			return 127, f"{error}\n"
		try:
			code = process.wait(timeout=timeout)
		except subprocess.TimeoutExpired:
			code = None
		finally:
			try:
				os.killpg(process.pid, signal.SIGKILL)
			except ProcessLookupError:
				pass
			process.wait()
		log.seek(0)
		return code, log.read().decode(errors="replace")


def replace_once(text, old, new, where):
	if text.count(old) != 1:
		sys.exit(f"{where} must hold this exactly once:\n{old}")
	return text.replace(old, new)


def strip_comments(code):
	"""Drop Rust comments, keeping what only looks like one inside a string or character literal."""
	kept, at = [], 0
	while token := RUST_TOKEN.search(code, at):
		kept.append(code[at : token.start()])
		at = token.end()
		if token[0] == "/*":
			# Block comments nest, and separate the tokens around them.
			depth = 1
			while depth:
				edge = BLOCK_EDGE.search(code, at)
				if edge is None:
					return "".join(kept)
				depth += 1 if edge[0] == "/*" else -1
				at = edge.end()
			kept.append(" ")
		elif not token[0].startswith("//"):
			kept.append(token[0])
	return "".join(kept) + code[at:]


def read_lock(starter):
	lock = starter / "Cargo.lock"
	return lock.read_bytes() if lock.is_file() else None


class Grader:
	"""Grades submissions against published klaw, or against this checkout's."""

	def __init__(self, scratch, *, local, cargo_home=None):
		self.scratch = scratch
		self.local = local
		self.cargo_home = cargo_home

	def cargo(self, crate, *args, **options):
		offline = ("--offline",) if self.local else ()
		command = ("cargo", "test", *offline, "--lib", *args)
		# Reference tasks run concurrently. Only the two trees of one task should share a Cargo build lock.
		target = (crate.parent if self.local else self.scratch) / "target"
		env = build_env(CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never")
		if self.cargo_home is not None:
			env["CARGO_HOME"] = str(self.cargo_home)
		return execute(command, cwd=crate, env=env, stdin=subprocess.DEVNULL, timeout=GRADE_SECONDS, **options)

	def tests(self, crate, prefix, log):
		"""Run the tests under `prefix`, returning whether each passed. One that never finished is absent."""
		# Apart from stdout, or a late compiler warning could split the line that reports a result.
		with tempfile.TemporaryFile() as errors:
			code, output = self.cargo(crate, "--", prefix, memory=GRADE_BYTES, stderr=errors)
			errors.seek(0)
			log.append(errors.read().decode(errors="replace") + output)
		if code is None:
			log.append(f"timed out after {GRADE_SECONDS}s")
		found = re.findall(r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED)$", output, re.MULTILINE)
		return code == 0, {name: result == "ok" for name, result in found if name.startswith(prefix)}

	def listed(self, crate, prefix, log):
		"""Name every test compiled under `prefix`, whether or not it would finish."""
		code, output = self.cargo(crate, "--", "--list", prefix, stderr=subprocess.DEVNULL)
		if code != 0:
			log.append(f"listing {prefix} tests exited {code}:\n{output}")
			return set()
		return {name for name in re.findall(r"^(\S+): test$", output, re.MULTILINE) if name.startswith(prefix)}

	def crate(self, task, manifest, submission, *, fixed):
		"""Assemble the starter with `submission`, and with the production fix if `fixed`."""
		crate = self.scratch / task.name / ("fixed" if fixed else "buggy")
		if crate.exists():
			shutil.rmtree(crate)
		shutil.copytree(task / "starter", crate)
		(crate / SUBMISSION).write_text(submission, encoding="utf-8")
		if fixed:
			fix = manifest["fix"]
			file = crate / fix["file"]
			file.write_text(replace_once(file.read_text(encoding="utf-8"), fix["old"], fix["new"], file), encoding="utf-8")
		if self.local:
			cargo = crate / "Cargo.toml"
			text = cargo.read_text(encoding="utf-8")
			path = f"klaw = {{ path = {json.dumps(str(ROOT))} }}"
			cargo.write_text(replace_once(text, f'klaw = "{requirement()}"', path, cargo), encoding="utf-8")
			shutil.copy(ROOT / "Cargo.lock", crate)
		return crate

	def grade(self, task, submission):
		"""Return the scores, the grader's own tests by tree, and the log."""
		manifest = tomllib.loads((task / "task.toml").read_text(encoding="utf-8"))
		scores = dict.fromkeys(SCORES, False)
		code = strip_comments(submission)
		missing = [call for call in manifest["uses"] if call not in code]
		scores["uses_api"] = not missing
		log = [f"missing calls: {missing}"]
		own, grades, expected = {}, {}, {}
		for tree in ("buggy", "fixed"):
			crate = self.crate(task, manifest, submission, fixed=tree == "fixed")
			built, output = self.cargo(crate, "--no-run")
			log.append(output)
			if built != 0:
				break
			own[tree] = self.tests(crate, "model::", log)
			shutil.copy(task / "grade.rs", crate / "src")
			with (crate / "src" / "lib.rs").open("a", encoding="utf-8") as lib:
				lib.write("\n#[cfg(test)]\nmod grade;\n")
			built, output = self.cargo(crate, "--no-run")
			log.append(output)
			expected[tree] = self.listed(crate, "grade::", log) if built == 0 else set()
			grades[tree] = self.tests(crate, "grade::", log)[1] if built == 0 else {}
		if len(own) == 2:
			scores["first_try_compile"] = True
			passes, tests = own["fixed"]
			# Only a test that ran and failed counts, not a timeout.
			scores["own_tests"] = passes and bool(tests) and False in own["buggy"][1].values()
		if len(grades) == 2:
			buggy, fixed = grades["buggy"], grades["fixed"]
			ran = all(expected[tree] and grades[tree].keys() == expected[tree] for tree in grades)
			scores["catches_bug"] = buggy.get(CATCHES, False)
			scores["audit"] = fixed.get(AUDIT, False)
			scores["witnesses"] = fixed.get(WITNESSES, False)
			rest = [ok for name, ok in buggy.items() if name.startswith("grade::buggy::") and name != CATCHES]
			rest += [
				ok for name, ok in fixed.items() if name.startswith("grade::fixed::") and name not in (AUDIT, WITNESSES)
			]
			scores["contract"] = ran and all(rest)
		return scores, grades, "\n".join(log)


def requirement():
	"""The klaw release the starters and llms.txt are for: this checkout's."""
	version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
	return version.rsplit(".", 1)[0]


def verify(tasks):
	"""Check that each reference scores full marks, and that no grade passes on the wrong tree."""
	scratch = SCRATCH / "verify"
	scratch.mkdir(parents=True, exist_ok=True)
	if not os.environ.get("CARGO_NET_OFFLINE"):
		subprocess.run(("cargo", "fetch", "--locked"), cwd=ROOT, env=build_env(), check=True)
	grader = Grader(scratch, local=True)
	references = [(task / "reference" / "model.rs").read_text(encoding="utf-8") for task in tasks]
	workers = int(os.environ.get("QUEST_WORKERS", len(tasks)))
	with ThreadPoolExecutor(max_workers=min(workers, len(tasks))) as pool:
		graded = list(pool.map(grader.grade, tasks, references))
	failed = False
	for task, (scores, grades, log) in zip(tasks, graded):
		problems = [f"the reference fails {name}" for name, ok in scores.items() if not ok]
		buggy, fixed = grades.get("buggy", {}), grades.get("fixed", {})
		problems += [f"{name} passes on fixed code" for name, ok in fixed.items() if "::buggy::" in name and ok]
		problems += [f"{name} passes on buggy code" for name in (AUDIT, WITNESSES) if buggy.get(name)]
		print(f"{task.name}: {'; '.join(problems) or 'ok'}")
		if problems:
			failed = True
			print(log)
	return failed


def agent_env(workspace, cargo_home, *, local):
	"""Hide checkout paths and pass only the allowlisted provider credentials."""
	env = {
		name: value
		for name, value in os.environ.items()
		if (name == "PATH" or str(ROOT) not in value)
		and (not name.endswith(SECRET_SUFFIXES) or name in AGENT_CREDENTIALS)
		and name not in TARGET_DIRS
	}
	env["PATH"] = os.pathsep.join(entry for entry in env["PATH"].split(os.pathsep) if str(ROOT) not in entry)
	env["PWD"] = str(workspace)
	if cargo_home is not None:
		env["CARGO_HOME"] = str(cargo_home)
	if local:
		env["CARGO_NET_OFFLINE"] = "true"
	return env


def preflight(tasks, *, local, cargo_home=None):
	"""Require the prompted API to work before paying for a run."""
	with tempfile.TemporaryDirectory(prefix="agent-eval-") as temp:
		# Its own Cargo home, so the agents find no klaw source it downloads.
		env = build_env(CARGO_TARGET_DIR=f"{temp}/target")
		if not local:
			# Published-crate preflight gets a clean registry so examples and source cannot leak to the agent.
			env["CARGO_HOME"] = f"{temp}/home"
		elif cargo_home is not None:
			env["CARGO_HOME"] = str(cargo_home)
		for task in tasks:
			crate = Path(temp) / task.name
			shutil.copytree(task / "starter", crate)
			shutil.copyfile(task / "reference" / "model.rs", crate / SUBMISSION)
			if local:
				cargo = crate / "Cargo.toml"
				text = cargo.read_text(encoding="utf-8")
				path = f"klaw = {{ path = {json.dumps(str(ROOT))} }}"
				cargo.write_text(replace_once(text, f'klaw = "{requirement()}"', path, cargo), encoding="utf-8")
				shutil.copy(ROOT / "Cargo.lock", crate)
			code, output = execute(
				("cargo", "test", *(("--offline",) if local else ()), "--no-run"),
				cwd=crate,
				env=env,
				stdin=subprocess.DEVNULL,
				timeout=GRADE_SECONDS,
			)
			if code != 0:
				source = "this checkout" if local else f"published klaw {requirement()}"
				sys.exit(f"{output}\n{task.name}'s reference does not build with {source}. No agent ran.")


def evaluate(tasks, args):
	"""Have the runner attempt each task, then write its scorecard."""
	if args.cargo_home is not None:
		args.cargo_home = args.cargo_home.resolve()
		args.cargo_home.mkdir(parents=True, exist_ok=True)
		if leaks := [path for pattern in KLAW_SOURCES for path in args.cargo_home.glob(pattern)]:
			sys.exit(f"--cargo-home holds klaw's source, which the agent could read: {leaks[0]}")
	preflight(tasks, local=args.local, cargo_home=args.cargo_home)
	started = datetime.now(timezone.utc)
	out = args.out or SCRATCH / "results" / started.strftime("%Y%m%dT%H%M%SZ")
	out = out.resolve()
	out.mkdir(parents=True)
	results = []
	with tempfile.TemporaryDirectory(prefix="agent-eval-") as temp:
		temp = Path(temp).resolve()
		if temp.is_relative_to(ROOT):
			sys.exit(f"the agent would work inside this checkout; point TMPDIR outside {ROOT}")
		sandbox_root = ROOT
		if args.local and args.sandbox:
			sandbox_root = temp / "klaw"
			sandbox_root.mkdir()
			shutil.copy(ROOT / "Cargo.toml", sandbox_root)
			for name in ("README.md", "llms.txt"):
				shutil.copy(ROOT / name, sandbox_root / name)
			shutil.copytree(ROOT / "src", sandbox_root / "src")
			shutil.copytree(ROOT / "skills" / "klaw", sandbox_root / "skills" / "klaw")
		resolver = temp / "resolv.conf"
		if args.sandbox:
			resolver.write_bytes(Path("/etc/resolv.conf").read_bytes())
		# Graded only after every agent is done, so none finds a grader or a copy of klaw that grading downloads.
		attempts = []
		for task in tasks:
			workspace = temp / "work" / task.name
			(workspace / "skills" / "klaw").mkdir(parents=True)
			shutil.copy(ROOT / "llms.txt", workspace)
			shutil.copy(ROOT / "skills" / "klaw" / "SKILL.md", workspace / "skills" / "klaw")
			prompt = (EVAL / "preamble.md").read_text(encoding="utf-8")
			if args.mode == "iterative":
				prompt = prompt.replace(
					"- Do not run `cargo`. The file is graded exactly as you first write it, starting with whether it compiles.",
					"- You may run `cargo test` in this isolated workspace while iterating. Do not change files other than `starter/src/model.rs`.",
				)
				prompt += "\nThis is an iterative run. Use `cargo test` to refine the model until it compiles and only the expected planted-bug regression failures remain, then leave the final model.rs in place.\n"
			else:
				prompt += "\nThis is a strict one-shot run. Do not run Cargo before writing the final model.rs.\n"
			prompt += (task / "prompt.md").read_text(encoding="utf-8")
			(workspace / "prompt.md").write_text(prompt, encoding="utf-8")
			shutil.copytree(task / "starter", workspace / "starter")
			if args.local:
				cargo = workspace / "starter" / "Cargo.toml"
				local_path = "/opt/klaw" if args.sandbox else str(ROOT)
				text = cargo.read_text(encoding="utf-8")
				path = f"klaw = {{ path = {json.dumps(local_path)} }}"
				cargo.write_text(replace_once(text, f'klaw = "{requirement()}"', path, cargo), encoding="utf-8")
				shutil.copy(ROOT / "Cargo.lock", workspace / "starter")
			# One each, so an agent that runs Cargo leaves klaw's source to no other.
			cargo_home = args.cargo_home and args.cargo_home / task.name
			if cargo_home is not None:
				cargo_home.mkdir(exist_ok=True)
				if args.local and args.cargo_home is not cargo_home:
					for entry in args.cargo_home.iterdir():
						if entry.name not in CARGO_HOME_SEEDS:
							continue
						target = cargo_home / entry.name
						if entry.is_dir():
							shutil.copytree(entry, target, dirs_exist_ok=True)
						else:
							shutil.copy2(entry, target)
			seeded_lock = read_lock(workspace / "starter")
			command = [
				part.replace("{workspace}", str(workspace))
				.replace("{root}", str(sandbox_root))
				.replace("{cargo_home}", str(cargo_home) if cargo_home is not None else "")
				.replace("{resolver}", str(resolver))
				for part in shlex.split(args.sandbox)
			]
			command += ["sh", "-c", args.runner]
			print(f"{task.name}: running", flush=True)
			begun = time.monotonic()
			with (workspace / "prompt.md").open("rb") as stdin:
				code, output = execute(
					command,
					cwd=workspace,
					env=agent_env(workspace, cargo_home, local=args.local),
					stdin=stdin,
					timeout=args.timeout,
				)
			seconds = round(time.monotonic() - begun, 1)
			saved = out / task.name
			saved.mkdir()
			(saved / "runner.log").write_text(output, encoding="utf-8")
			starter = workspace / "starter"
			# Cargo leaves these, so what was graded may not be the first try. Any build adds the starter's own package to
			# the lock file, even one whose target directory is elsewhere.
			ran_cargo = (starter / "target").exists() or read_lock(starter) != seeded_lock
			file = starter / SUBMISSION
			submission = file.read_text(encoding="utf-8", errors="replace") if file.is_file() else ""
			(saved / "model.rs").write_text(submission, encoding="utf-8")
			telemetry = re.findall(r'"num_turns"\s*:\s*(\d+)', output)
			markers = re.findall(r"(?im)^\s*(?:turn|iteration)\s+(\d+)", output)
			turns = max([int(value) for value in telemetry + markers], default=None)
			attempts.append((task, submission, {"runner_exit": code, "seconds": seconds, "turns": turns, "ran_cargo": ran_cargo}))
			shutil.rmtree(workspace)

		grader = Grader(temp / "grade", local=args.local, cargo_home=args.cargo_home if args.local else None)
		grader.scratch.mkdir()
		for task, submission, run in attempts:
			print(f"{task.name}: grading", flush=True)
			scores, grades, log = grader.grade(task, submission)
			# The untouched stub compiles, but is no try, and one that ran Cargo may not be the first.
			stub = (task / "starter" / SUBMISSION).read_text(encoding="utf-8")
			if submission in ("", stub) or args.mode == "iterative" or run["ran_cargo"]:
				scores["first_try_compile"] = False
			(out / task.name / "grade.log").write_text(log, encoding="utf-8")
			required = REQUIRED if args.mode == "one-shot" else tuple(name for name in REQUIRED if name != "first_try_compile")
			passed = run["runner_exit"] == 0 and all(scores[name] for name in required)
			results.append({"task": task.name, "passed": passed, **scores, **run, "grades": grades})

	passed_tasks = sum(result["passed"] for result in results)
	pass_rate = passed_tasks / len(results) if results else 1.0
	report = {"started": started.isoformat(), "klaw": requirement(), "runner": args.runner, "mode": args.mode, "local": args.local, "pass_rate": pass_rate, "tasks": results}
	(out / "results.json").write_text(json.dumps(report, indent="\t") + "\n", encoding="utf-8")
	columns = ("passed", *SCORES)
	rows = [["task", *columns, "seconds", "turns"], ["---"] * (len(columns) + 3)]
	rows += [[r["task"], *("yes" if r[c] else "no" for c in columns), str(r["seconds"]), str(r["turns"])] for r in results]
	summary = "".join(f"| {' | '.join(row)} |\n" for row in rows)
	(out / "summary.md").write_text(summary, encoding="utf-8")
	print(f"\n{summary}\nPass rate: {pass_rate:.0%}\nWrote {out}")
	return pass_rate < args.min_pass_rate


def main():
	tasks = {task.name: task for task in sorted(TASKS.iterdir())}
	parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
	mode = parser.add_mutually_exclusive_group(required=True)
	mode.add_argument("--verify-reference", action="store_true", help="grade the reference solutions with this checkout's klaw")
	mode.add_argument("--runner", metavar="CMD", help="shell command that runs an agent, given the prompt on stdin")
	parser.add_argument("--mode", choices=("one-shot", "iterative"), default="one-shot", help="strict first-write grading or cargo-test iteration (default: one-shot)")
	parser.add_argument("--local", action="store_true", help="build and grade starters against this checkout instead of crates.io")
	parser.add_argument("--min-pass-rate", type=float, default=1.0, help="fail a live run below this fraction of passing tasks (default: 1.0)")
	parser.add_argument("--task", action="append", choices=tasks, help="only this task; repeatable")
	parser.add_argument("--timeout", type=float, default=1800, help="seconds the runner gets for each task (default 1800)")
	parser.add_argument("--cargo-home", type=Path, help="holds a CARGO_HOME for each attempt; must not hold klaw's source")
	parser.add_argument("--sandbox", default="", metavar="CMD", help="command that wraps the runner; {workspace} is its directory")
	parser.add_argument("--out", type=Path, help="new directory for the results (default .tmp/klaw-eval/results/<time>)")
	args = parser.parse_args()
	if not 0 <= args.min_pass_rate <= 1:
		parser.error("--min-pass-rate must be between 0 and 1")
	chosen = [tasks[name] for name in dict.fromkeys(args.task or tasks)]
	for task in chosen:
		if f'klaw = "{requirement()}"' not in (task / "starter" / "Cargo.toml").read_text(encoding="utf-8"):
			sys.exit(f"{task.name}'s starter must depend on klaw {requirement()}, this checkout's release")
	sys.exit(verify(chosen) if args.verify_reference else evaluate(chosen, args))


if __name__ == "__main__":
	main()
