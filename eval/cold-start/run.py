#!/usr/bin/env python3
"""Grade how well a coding agent uses klaw from its docs alone, or check the grader against its reference solutions.

See README.md for the modes and what each score means.
"""

import argparse
import errno
import fcntl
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
# Each would send an attempt's build output outside its workspace, where others could find it.
TARGET_DIRS = {"CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"}
# Fail-closed allowlist of non-secret variables needed by shells, Cargo, rustc, linkers, Nix dev shells, and agent CLIs.
BASE_ENV = frozenset(
	{
		# Core POSIX, user, locale, temp, and XDG directories.
		"HOME",
		"LANG",
		"LC_ALL",
		"LC_CTYPE",
		"LOGNAME",
		"PATH",
		"SHELL",
		"TEMP",
		"TERM",
		"TMP",
		"TMPDIR",
		"TZ",
		"USER",
		"XDG_CACHE_HOME",
		"XDG_CONFIG_HOME",
		"XDG_DATA_HOME",
		"XDG_STATE_HOME",
		# TLS CA certificate bundles (non-secret paths, required on NixOS and custom-CA hosts).
		"CURL_CA_BUNDLE",
		"NIX_SSL_CERT_FILE",
		"NODE_EXTRA_CA_CERTS",
		"REQUESTS_CA_BUNDLE",
		"SSL_CERT_DIR",
		"SSL_CERT_FILE",
		# Rust, Cargo (excluding CARGO_HOME and TARGET_DIRS), C linker, macOS SDK, and Nix cc-wrapper.
		"AR",
		"CARGO",
		"CARGO_BUILD_JOBS",
		"CARGO_HTTP_CAINFO",
		"CARGO_HTTP_CHECK_REVOKE",
		"CARGO_INCREMENTAL",
		"CARGO_NET_OFFLINE",
		"CARGO_PROFILE_DEV_DEBUG",
		"CARGO_TERM_COLOR",
		"CC",
		"CFLAGS",
		"CXX",
		"CXXFLAGS",
		"DEVELOPER_DIR",
		"DYLD_FALLBACK_LIBRARY_PATH",
		"LD",
		"LDFLAGS",
		"LD_LIBRARY_PATH",
		"LIBRARY_PATH",
		"MACOSX_DEPLOYMENT_TARGET",
		"NIX_BINTOOLS",
		"NIX_CC",
		"NIX_CFLAGS_COMPILE",
		"NIX_DONT_SET_RPATH",
		"NIX_ENFORCE_NO_NATIVE",
		"NIX_HARDENING_ENABLE",
		"NIX_LDFLAGS",
		"PKG_CONFIG_PATH",
		"RANLIB",
		"RUSTC",
		"RUSTC_WRAPPER",
		"RUSTDOC",
		"RUSTFLAGS",
		"RUSTUP_HOME",
		"RUSTUP_TOOLCHAIN",
		"RUST_BACKTRACE",
		"RUST_LOG",
		"RUST_TEST_THREADS",
		"SDKROOT",
	}
)
BUILD_ENV = BASE_ENV | {"CARGO_HOME"}
AGENT_ENV = BASE_ENV | AGENT_CREDENTIALS
# Target-suffixed Nix compiler/bintools wrapper flags (e.g. NIX_CC_WRAPPER_TARGET_HOST_aarch64_unknown_linux_gnu).
TOOLCHAIN_ENV_PREFIXES = ("NIX_CC_WRAPPER_TARGET_HOST_", "NIX_BINTOOLS_WRAPPER_TARGET_HOST_")
# What an attempt's Cargo home needs to build offline. Cargo reads `config` and `config.toml`, and unpacks `registry/src` from
# `registry/cache` itself.
CARGO_CONFIGS = ("config", "config.toml")
REGISTRY_SEEDS = ("cache", "index")
# Where a Cargo home keeps klaw's source: a registry's cache, index, and src, and a git dependency's clones.
KLAW_SOURCES = ("**/registry/*/*/klaw-*", "**/git/db/klaw-*", "**/git/checkouts/klaw-*")
# What an iterative run changes in preamble.md.
NO_CARGO = "- Do not run `cargo`. The file is graded exactly as you first write it, starting with whether it compiles."
MAY_CARGO = "- You may run `cargo test` in this isolated workspace while iterating. Do not change files other than `starter/src/model.rs`."


def allow_env(name, allowed):
	"""Return whether `name` is in the fail-closed environment allowlist `allowed`."""
	return (
		name in allowed
		or name.startswith(TOOLCHAIN_ENV_PREFIXES)
		or (name.startswith("CARGO_TARGET_") and name.endswith("_LINKER"))
	)


def build_env(base=None, **overrides):
	"""Keep only allowlisted build variables in Cargo builds and grader subprocesses."""
	source = os.environ if base is None else base
	env = {name: value for name, value in source.items() if allow_env(name, BUILD_ENV)}
	env.update(overrides)
	return env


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


def localize(crate, root=ROOT):
	"""Have the starter in `crate` build with the klaw checkout at `root`, whose dependencies this one locks."""
	cargo = crate / "Cargo.toml"
	path = f"klaw = {{ path = {json.dumps(str(root))} }}"
	cargo.write_text(replace_once(cargo.read_text(encoding="utf-8"), f'klaw = "{requirement()}"', path, cargo), encoding="utf-8")
	shutil.copy(ROOT / "Cargo.lock", crate)


def fetch(cargo_home=None):
	"""Download this checkout's dependencies, so that every later build is offline. None of them is klaw."""
	if not os.environ.get("CARGO_NET_OFFLINE"):
		home = {} if cargo_home is None else {"CARGO_HOME": str(cargo_home)}
		subprocess.run(("cargo", "fetch", "--locked"), cwd=ROOT, env=build_env(**home), check=True)


def host_cargo_home():
	"""Where Cargo keeps its host cache: $CARGO_HOME if set and non-empty, else ~/.cargo."""
	configured = os.environ.get("CARGO_HOME")
	return Path(configured).expanduser().resolve() if configured else (Path.home() / ".cargo").resolve()


def link_or_copy(src, dst):
	"""Hard-link `src` to `dst`, falling back to a file copy across filesystems."""
	try:
		os.link(src, dst)
	except OSError as error:
		if error.errno != errno.EXDEV:
			raise
		shutil.copy2(src, dst)


def ignore_klaw(_directory, names):
	"""Skip `klaw-*` tarballs and registry entries when seeding from a host Cargo cache."""
	return [name for name in names if name.startswith("klaw-")]


def klaw_leaks(cargo_home):
	"""Any klaw source, crate archive, or git clone under `cargo_home`."""
	return [path for pattern in KLAW_SOURCES for path in cargo_home.glob(pattern)]


def seed(shared, home, *, configs=True, skip_klaw=False):
	"""Give one Cargo `home` the downloads in `shared`, as hard links (or copies across filesystems)."""
	if configs:
		for name in CARGO_CONFIGS:
			if (shared / name).is_file():
				shutil.copy2(shared / name, home)
	# An earlier run's links may predate what was since fetched.
	shutil.rmtree(home / "registry", ignore_errors=True)
	ignore = ignore_klaw if skip_klaw else None
	for name in REGISTRY_SEEDS:
		if (shared / "registry" / name).is_dir():
			shutil.copytree(
				shared / "registry" / name,
				home / "registry" / name,
				copy_function=link_or_copy,
				ignore=ignore,
			)


def agent_prompt(task, mode):
	"""The preamble, as `mode` changes it, and the task's own prompt."""
	preamble = EVAL / "preamble.md"
	prompt = preamble.read_text(encoding="utf-8")
	if mode == "iterative":
		prompt = replace_once(prompt, NO_CARGO, MAY_CARGO, preamble)
		prompt += "\nThis is an iterative run. Use `cargo test` to refine the model until it compiles and only the expected planted-bug regression failures remain, then leave the final model.rs in place.\n"
	else:
		prompt += "\nThis is a strict one-shot run. Do not run Cargo before writing the final model.rs.\n"
	return prompt + (task / "prompt.md").read_text(encoding="utf-8")


def read_lock(starter):
	lock = starter / "Cargo.lock"
	return lock.read_bytes() if lock.is_file() else None


class Grader:
	"""Grades submissions against published klaw, or against this checkout's."""

	def __init__(self, scratch, *, local, cargo_home=None, shared_target=None):
		self.scratch = scratch
		self.local = local
		self.cargo_home = cargo_home
		self.shared_target = shared_target

	def run(self, crate, command, **options):
		# Only the trusted references share build output across tasks.
		target = self.shared_target or crate.parent / "target"
		env = build_env(CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never")
		if self.cargo_home is not None:
			env["CARGO_HOME"] = str(self.cargo_home)
		return execute(command, cwd=crate, env=env, stdin=subprocess.DEVNULL, timeout=GRADE_SECONDS, **options)

	def build(self, crate, log):
		"""Compile once and use Cargo's exact libtest executable for listing and running."""
		offline = ("--offline",) if self.local else ()
		command = ("cargo", "test", *offline, "--lib", "--no-run", "--message-format=json")
		with tempfile.TemporaryFile() as errors:
			code, output = self.run(crate, command, stderr=errors)
			errors.seek(0)
			log.append(errors.read().decode(errors="replace"))
		if code != 0:
			log.append(f"build exited {code}:\n{output}")
			return None
		binaries = []
		for line in output.splitlines():
			message = json.loads(line)
			if message["reason"] == "compiler-message":
				log.append(message["message"]["rendered"])
			if message["reason"] == "compiler-artifact" and message["profile"]["test"] and message["executable"]:
				binaries.append(message["executable"])
		(binary,) = binaries
		return binary

	def tests(self, crate, binary, prefix, log):
		"""Run the tests under `prefix`, returning whether each passed. One that never finished is absent."""
		# Keep stderr apart from stdout, so a warning cannot split a result line.
		with tempfile.TemporaryFile() as errors:
			code, output = self.run(crate, (binary, prefix), memory=GRADE_BYTES, stderr=errors)
			errors.seek(0)
			log.append(errors.read().decode(errors="replace") + output)
		if code is None:
			log.append(f"timed out after {GRADE_SECONDS}s")
		found = re.findall(r"^test (\S+)(?: - should panic)? \.\.\. (ok|FAILED)$", output, re.MULTILINE)
		return code == 0, {name: result == "ok" for name, result in found if name.startswith(prefix)}

	def listed(self, crate, binary, prefix, log):
		"""Name every test compiled under `prefix`, whether or not it would finish."""
		code, output = self.run(crate, (binary, "--list", prefix), memory=GRADE_BYTES, stderr=subprocess.DEVNULL)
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
			localize(crate)
		return crate

	def grade(self, task, submission):
		"""Return the scores, the grader's own tests by tree, and the log."""
		manifest = tomllib.loads((task / "task.toml").read_text(encoding="utf-8"))
		scores = dict.fromkeys(SCORES, False)
		# A doc comment that only names a call does not make it.
		code = re.sub(r"(?m)^\s*//.*$", "", submission)
		missing = [call for call in manifest["uses"] if call not in code]
		scores["uses_api"] = not missing
		log = [f"missing calls: {missing}"]
		own, grades, expected = {}, {}, {}
		for tree in ("buggy", "fixed"):
			crate = self.crate(task, manifest, submission, fixed=tree == "fixed")
			binary = self.build(crate, log)
			if binary is None:
				break
			own[tree] = self.tests(crate, binary, "model::", log)
			shutil.copy(task / "grade.rs", crate / "src")
			with (crate / "src" / "lib.rs").open("a", encoding="utf-8") as lib:
				lib.write("\n#[cfg(test)]\nmod grade;\n")
			binary = self.build(crate, log)
			expected[tree] = self.listed(crate, binary, "grade::", log) if binary else set()
			grades[tree] = self.tests(crate, binary, "grade::", log)[1] if binary else {}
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


def verify_task(grader, task):
	"""Return what is wrong with the grades of a task's reference and of its wrong solutions, each with its log."""
	scores, grades, log = grader.grade(task, (task / "reference" / "model.rs").read_text(encoding="utf-8"))
	problems = [f"the reference fails {name}" for name, ok in scores.items() if not ok]
	buggy, fixed = grades.get("buggy", {}), grades.get("fixed", {})
	problems += [f"{name} passes on fixed code" for name, ok in fixed.items() if "::buggy::" in name and ok]
	problems += [f"{name} passes on buggy code" for name in (AUDIT, WITNESSES) if buggy.get(name)]
	found = [(problem, log) for problem in problems]
	wrong = tomllib.loads((task / "task.toml").read_text(encoding="utf-8")).get("wrong", {})
	files = {path.stem for path in (task / "wrong").glob("*.rs")}
	if files != wrong.keys() or not all(wrong.values()):
		return [*found, ("[wrong] must list each file in wrong/ with the scores it fails", "")]
	# One after another, since they share the reference's build.
	for name, expected in wrong.items():
		scores, _, log = grader.grade(task, (task / "wrong" / f"{name}.rs").read_text(encoding="utf-8"))
		failed = [score for score in REQUIRED if not scores[score]]
		if set(failed) != set(expected):
			found.append((f"wrong/{name}.rs fails {failed}, not {expected}", log))
	return found


def verify(tasks):
	"""Check that each reference scores full marks, each wrong solution does not, and no grade passes on the wrong tree."""
	scratch = SCRATCH / "verify"
	scratch.mkdir(parents=True, exist_ok=True)
	# Reuse one build of klaw and its dependencies. Finish running each binary before another
	# Cargo invocation can replace it, including from another verification in this checkout.
	with (scratch / "lock").open("w") as lock:
		fcntl.flock(lock, fcntl.LOCK_EX)
		fetch()
		grader = Grader(scratch, local=True, shared_target=scratch / "target")
		graded = [verify_task(grader, task) for task in tasks]
	for task, found in zip(tasks, graded):
		print(f"{task.name}: {'; '.join(problem for problem, _ in found) or 'ok'}")
		for log in dict.fromkeys(log for _, log in found):
			print(log)
	return any(graded)


def agent_env(workspace, cargo_home, *, local, base=None):
	"""Keep only allowlisted variables and supported provider credentials, hiding checkout paths."""
	source = os.environ if base is None else base
	env = {
		name: value
		for name, value in source.items()
		if allow_env(name, AGENT_ENV) and (name == "PATH" or str(ROOT) not in value)
	}
	if "PATH" in env:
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
				localize(crate)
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
	# Before anything is paid for, as each fails where preamble.md no longer suits the mode.
	prompts = {task: agent_prompt(task, args.mode) for task in tasks}
	with tempfile.TemporaryDirectory(prefix="agent-eval-") as temp:
		temp = Path(temp).resolve()
		if temp.is_relative_to(ROOT):
			sys.exit(f"the agent would work inside this checkout; point TMPDIR outside {ROOT}")
		if args.cargo_home is not None:
			shared_cargo_home = args.cargo_home.resolve()
			shared_cargo_home.mkdir(parents=True, exist_ok=True)
			if leaks := klaw_leaks(shared_cargo_home):
				sys.exit(f"--cargo-home holds klaw's source, which the agent could read: {leaks[0]}")
		else:
			shared_cargo_home = temp / "cargo-home"
			shared_cargo_home.mkdir()
			if args.local:
				seed(host_cargo_home(), shared_cargo_home, configs=False, skip_klaw=True)
		if args.local:
			fetch(shared_cargo_home)
		if leaks := klaw_leaks(shared_cargo_home):
			sys.exit(f"isolated cargo home holds klaw's source, which the agent could read: {leaks[0]}")
		preflight(tasks, local=args.local, cargo_home=shared_cargo_home)
		started = datetime.now(timezone.utc)
		out = args.out or SCRATCH / "results" / started.strftime("%Y%m%dT%H%M%SZ")
		out = out.resolve()
		out.mkdir(parents=True)
		results = []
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
			(workspace / "prompt.md").write_text(prompts[task], encoding="utf-8")
			shutil.copytree(task / "starter", workspace / "starter")
			if args.local:
				localize(workspace / "starter", "/opt/klaw" if args.sandbox else ROOT)
			# One each, so an agent that runs Cargo leaves klaw's source to no other.
			cargo_home = shared_cargo_home / task.name
			cargo_home.mkdir(exist_ok=True)
			if args.local:
				seed(shared_cargo_home, cargo_home)
			seeded_lock = read_lock(workspace / "starter")
			command = [
				part.replace("{workspace}", str(workspace))
				.replace("{root}", str(sandbox_root))
				.replace("{cargo_home}", str(cargo_home))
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
			turns = max(map(int, re.findall(r'"num_turns"\s*:\s*(\d+)', output)), default=None)
			attempts.append((task, submission, {"runner_exit": code, "seconds": seconds, "turns": turns, "ran_cargo": ran_cargo}))
			shutil.rmtree(workspace)

		grader = Grader(temp / "grade", local=args.local, cargo_home=shared_cargo_home if args.local else None)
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
	tasks = {task.name: task for task in sorted(TASKS.iterdir()) if task.is_dir()}
	parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
	mode = parser.add_mutually_exclusive_group(required=True)
	mode.add_argument("--verify-reference", action="store_true", help="grade the reference solutions with this checkout's klaw")
	mode.add_argument("--runner", metavar="CMD", help="shell command that runs an agent, given the prompt on stdin")
	parser.add_argument("--mode", choices=("one-shot", "iterative"), default="one-shot", help="strict first-write grading or cargo-test iteration (default: one-shot)")
	parser.add_argument("--local", action="store_true", help="build and grade starters against this checkout instead of crates.io")
	parser.add_argument("--min-pass-rate", type=float, default=1.0, help="fail a live run below this fraction of passing tasks (default: 1.0)")
	parser.add_argument("--task", action="append", choices=tasks, help="only this task; repeatable")
	parser.add_argument("--timeout", type=float, default=1800, help="seconds the runner gets for each task (default 1800)")
	parser.add_argument("--cargo-home", type=Path, help="holds a CARGO_HOME for each attempt (default: a fresh temp dir); must not hold klaw's source")
	parser.add_argument("--sandbox", default="", metavar="CMD", help="command that wraps the runner; README.md lists its placeholders")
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
