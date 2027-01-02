"""Tests of run.py's grader that build nothing."""

import argparse
import contextlib
import errno
import fcntl
import io
import json
import os
import shlex
import shutil
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

import run

# The test binary prints a late warning to stderr between a test's name and its result, which libtest writes separately.
CARGO = """#!/bin/sh
printf 'test grade::fixed::endless ... '
printf 'warning: unused variable\\n' >&2
printf 'ok\\ntest grade::fixed::audit ... FAILED\\n'
exit 1
"""


def grading_cargo(*, fail_tree="", listed=(), ran=()):
	"""Build a fake cargo/libtest script with its fixture values baked in rather than inherited via env."""
	return f"""#!/bin/sh
FAIL_TREE={shlex.quote(fail_tree)}
LISTED={shlex.quote(" ".join(listed))}
RAN={shlex.quote(" ".join(ran))}
case "$*" in
test*--no-run*--message-format=json*)
	[ "${{PWD##*/}}" != "$FAIL_TREE" ] || exit 1
	printf '{{"reason":"compiler-artifact","profile":{{"test":true}},"executable":"%s"}}\\n' "$0" ;;
"--list grade::") printf '%s: test\\n' $LISTED ;;
grade::) printf 'test %s ... ok\\n' $RAN ;;
model::) exit 0 ;;
*) exit 2 ;;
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
			passed, tests = run.Grader(temp, local=False).tests(temp, temp / "cargo", "grade::", log)
		self.assertFalse(passed)
		self.assertEqual(tests, {"grade::fixed::endless": True, "grade::fixed::audit": False})
		self.assertIn("warning: unused variable", log[0])

	def grade(self, *, fail_tree="", listed=GRADES, ran=GRADES):
		with fake_cargo(grading_cargo(fail_tree=fail_tree, listed=listed, ran=ran)) as temp:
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

	def test_contract_rejects_partial_results_on_abort_or_timeout(self):
		execute = run.execute

		def interrupted(command, **options):
			if command[-1] == "grade::" and "--list" not in command:
				return code, "test grade::buggy::catches ... ok\n"
			return execute(command, **options)

		for code in (-6, None):
			with self.subTest(code), mock.patch.object(run, "execute", interrupted):
				scores = self.grade()
				self.assertTrue(scores["catches_bug"])
				self.assertFalse(scores["contract"])

	def test_a_commented_call_is_no_use(self):
		uses = tomllib.loads((TASK / "task.toml").read_text(encoding="utf-8"))["uses"]
		with fake_cargo(grading_cargo()) as temp:
			for prefix, used in (("x", True), ("\t/// Ends with ", False), ("// ", False)):
				with self.subTest(prefix):
					submission = "\n".join(prefix + call for call in uses)
					self.assertEqual(run.Grader(temp, local=False).grade(TASK, submission)[0]["uses_api"], used)

	def verify(self, grade):
		"""Verify `TASK` and a copy with two wrong solutions, graded by `grade`, returning whether it failed and its output."""
		with tempfile.TemporaryDirectory() as temp, contextlib.redirect_stdout(io.StringIO()) as output:
			task = Path(temp) / "task"
			shutil.copytree(TASK, task)
			(task / "wrong").mkdir()
			for name in ("blind", "late"):
				(task / "wrong" / f"{name}.rs").write_text(name, encoding="utf-8")
			with (task / "task.toml").open("a", encoding="utf-8") as manifest:
				manifest.write('\n[wrong]\nblind = ["catches_bug"]\nlate = ["witnesses", "catches_bug"]\n')
			with (
				mock.patch.object(run, "SCRATCH", Path(temp)),
				mock.patch.object(run.Grader, "grade", grade),
				mock.patch.dict(os.environ, CARGO_NET_OFFLINE="true"),
			):
				return run.verify([task]), output.getvalue()

	def test_wrong_solutions_fail_exactly_what_they_should(self):
		for blind, late, problem in (
			({"catches_bug"}, {"witnesses", "catches_bug"}, None),
			(set(), {"witnesses", "catches_bug"}, "wrong/blind.rs fails []"),
			({"catches_bug"}, {"catches_bug"}, "wrong/late.rs fails ['catches_bug']"),
		):
			failures = {"blind": blind, "late": late}

			def grade(_grader, _task, submission):
				failed = failures.get(submission, ())
				return {name: name not in failed for name in run.SCORES}, {}, "the log"

			with self.subTest(blind=blind, late=late):
				failed, output = self.verify(grade)
				self.assertEqual(failed, problem is not None)
				self.assertIn(problem or "task: ok", output)
				self.assertEqual("the log" in output, failed)

	def test_wrong_solutions_must_be_listed(self):
		graded = dict.fromkeys(run.SCORES, True), {}, ""
		with tempfile.TemporaryDirectory() as temp:
			task = Path(temp) / "task"
			shutil.copytree(TASK, task)
			(task / "wrong").mkdir()
			(task / "wrong" / "forgotten.rs").write_text("", encoding="utf-8")
			with mock.patch.object(run.Grader, "grade", return_value=graded):
				((problem, _),) = run.verify_task(run.Grader(Path(temp), local=True), task)
		self.assertIn("[wrong] must list", problem)

	def test_verify_shares_its_scratch_with_no_other_run(self):
		held = []

		def grade(grader, _task, submission):
			with (grader.scratch / "lock").open("w") as lock:
				try:
					fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
				except BlockingIOError:
					held.append(submission)
			return dict.fromkeys(run.SCORES, True), {}, ""

		self.verify(grade)
		self.assertEqual(len(held), 3)

	def test_mode_picks_one_cargo_instruction(self):
		one_shot, iterative = (run.agent_prompt(TASK, mode) for mode in ("one-shot", "iterative"))
		self.assertIn("Do not run `cargo`", one_shot)
		self.assertNotIn("You may run `cargo test`", one_shot)
		self.assertIn("You may run `cargo test`", iterative)
		self.assertNotIn("Do not run `cargo`", iterative)

	def test_an_edited_preamble_stops_an_iterative_run(self):
		with tempfile.TemporaryDirectory() as temp:
			(Path(temp) / "preamble.md").write_text("- Never run `cargo`.\n", encoding="utf-8")
			with (
				mock.patch.object(run, "EVAL", Path(temp)),
				mock.patch.object(run, "preflight") as preflight,
				self.assertRaisesRegex(SystemExit, "must hold this exactly once"),
			):
				run.evaluate([TASK], argparse.Namespace(mode="iterative", cargo_home=None))
			preflight.assert_not_called()

	def evaluate(self, runner, *, local=True, sandbox="", home=(), env=None, default_cargo_home=False):
		"""Run `runner` as the agent, with `home`'s files in the Cargo home, returning its result and its log."""
		with tempfile.TemporaryDirectory() as temp:
			temp = Path(temp)
			if not default_cargo_home:
				for name in home:
					(temp / "home" / name).parent.mkdir(parents=True, exist_ok=True)
					(temp / "home" / name).write_text(name, encoding="utf-8")
			args = argparse.Namespace(
				runner=runner,
				sandbox=sandbox,
				local=local,
				cargo_home=None if default_cargo_home else temp / "home",
				out=temp / "out",
				mode="one-shot",
				timeout=60,
				min_pass_rate=0,
			)
			graded = dict.fromkeys(run.SCORES, True), {}, ""
			with (
				mock.patch.object(run, "preflight"),
				mock.patch.object(run.Grader, "grade", return_value=graded),
				mock.patch.dict(os.environ, {"CARGO_NET_OFFLINE": "true", **(env or {})}),
				contextlib.redirect_stdout(io.StringIO()),
			):
				run.evaluate([TASK], args)
			result = json.loads((temp / "out" / "results.json").read_text(encoding="utf-8"))["tasks"][0]
			return result, (temp / "out" / TASK.name / "runner.log").read_text(encoding="utf-8")

	def test_cargo_home_seeds_either_config(self):
		for name in ("config", "config.toml"):
			with self.subTest(name):
				self.assertEqual(self.evaluate(f'cat "$CARGO_HOME/{name}"', home=[name])[1], name)

	def test_local_cargo_home_is_linked_not_copied(self):
		home = ("registry/cache/index/dep.crate", "registry/index/index/dep", "registry/src/index/dep/lib.rs", "unrelated")
		listing = self.evaluate('cd "$CARGO_HOME" && find . -type f -links 2 && echo -- && find . -type f -links 1', home=home)[1]
		linked, copied = listing.split("--\n")
		self.assertEqual(sorted(linked.split()), ["./registry/cache/index/dep.crate", "./registry/index/index/dep"])
		self.assertEqual(copied, "")

	def test_local_cargo_home_is_linked_again(self):
		home = ("registry/cache/index/dep.crate", "01-safety-walk/registry/cache/index/dep.crate", "01-safety-walk/registry/old")
		runner = 'cat "$CARGO_HOME/registry/cache/index/dep.crate"; ls "$CARGO_HOME/registry"'
		self.assertEqual(self.evaluate(runner, home=home)[1], "registry/cache/index/dep.cratecache\n")

	def test_published_cargo_home_starts_empty(self):
		home = ("registry/cache/index/dep.crate", "config.toml")
		self.assertEqual(self.evaluate('ls "$CARGO_HOME"', local=False, home=home)[1], "")

	def test_fresh_local_cargo_home_is_filled_before_building(self):
		cargo = f"""#!/bin/sh
[ "$*" = "fetch --locked" ] && [ "$PWD" = {shlex.quote(str(run.ROOT))} ] || exit 1
mkdir -p "$CARGO_HOME/registry/cache" && echo dep >"$CARGO_HOME/registry/cache/dep.crate"
"""
		with fake_cargo(cargo):
			log = self.evaluate('cat "$CARGO_HOME/registry/cache/dep.crate"', env={"CARGO_NET_OFFLINE": ""})[1]
		self.assertEqual(log, "dep\n")

	def test_turns_are_only_what_the_runner_reports(self):
		prose = "echo 'Iteration 40 of the plan'; echo 'turn 2027 pages'"
		self.assertIsNone(self.evaluate(prose)[0]["turns"])
		self.assertEqual(self.evaluate(f"""{prose}; echo '{{"num_turns": 3}}'""")[0]["turns"], 3)

	def test_cargo_home_with_klaw_is_refused(self):
		sources = (
			"registry/cache/index/klaw-0.10.0.crate",
			"registry/src/index/klaw-0.10.0/lib.rs",
			"git/db/klaw-0123/lib.rs",
			"git/checkouts/klaw-0123/abc/lib.rs",
		)
		for source in sources:
			for prefix in ("", "01-safety-walk/"):
				with self.subTest(prefix + source), self.assertRaisesRegex(SystemExit, "holds klaw's source"):
					self.evaluate("true", home=[f"{prefix}{source}"])

	def test_default_cargo_home_published_starts_empty(self):
		with tempfile.TemporaryDirectory() as host:
			host = Path(host)
			for rel in (
				"registry/cache/index/dep.crate",
				"registry/cache/index/klaw-0.10.0.crate",
				"registry/src/index/klaw-0.10.0/src/lib.rs",
				"config.toml",
			):
				path = host / rel
				path.parent.mkdir(parents=True, exist_ok=True)
				path.write_text(rel, encoding="utf-8")
			log = self.evaluate(
				'printf "%s\\n--\\n" "$CARGO_HOME"; ls -A "$CARGO_HOME"',
				local=False,
				default_cargo_home=True,
				env={"CARGO_HOME": str(host)},
			)[1]
			cargo_home, listing = log.split("\n--\n")
			self.assertNotEqual(Path(cargo_home).resolve(), host.resolve())
			self.assertTrue(cargo_home.endswith(f"/{TASK.name}"))
			self.assertEqual(listing, "")

	def test_default_cargo_home_local_seeds_host_cache_without_klaw(self):
		with tempfile.TemporaryDirectory() as host:
			host = Path(host)
			for rel in (
				"registry/cache/index/hashbrown-0.16.1.crate",
				"registry/cache/index/klaw-0.10.0.crate",
				"registry/index/index/ha/sh/hashbrown",
				"registry/index/index/klaw-0.10.0",
				"registry/src/index/klaw-0.10.0/src/lib.rs",
				"git/db/klaw-0123/HEAD",
				"config.toml",
				"credentials.toml",
			):
				path = host / rel
				path.parent.mkdir(parents=True, exist_ok=True)
				path.write_text(rel, encoding="utf-8")
			log = self.evaluate(
				'printf "%s\\n--\\n" "$CARGO_HOME"; cd "$CARGO_HOME" && find . -type f | sort',
				local=True,
				default_cargo_home=True,
				env={"CARGO_HOME": str(host)},
			)[1]
			cargo_home, files = log.split("\n--\n")
			self.assertNotEqual(Path(cargo_home).resolve(), host.resolve())
			self.assertEqual(
				files.splitlines(),
				[
					"./registry/cache/index/hashbrown-0.16.1.crate",
					"./registry/index/index/ha/sh/hashbrown",
				],
			)

	def test_seed_falls_back_to_copy_on_exdev_and_propagates_other_errors(self):
		with tempfile.TemporaryDirectory() as temp:
			host = Path(temp) / "host"
			for rel in (
				"registry/cache/index/dep-1.0.0.crate",
				"registry/cache/index/klaw-0.10.0.crate",
				"registry/index/index/dep",
			):
				path = host / rel
				path.parent.mkdir(parents=True, exist_ok=True)
				path.write_text(rel, encoding="utf-8")

			def exdev(_src, _dst):
				raise OSError(errno.EXDEV, "Invalid cross-device link")

			with mock.patch.object(os, "link", side_effect=exdev):
				log = self.evaluate(
					'cd "$CARGO_HOME" && find . -type f | sort && echo -- && cat registry/cache/index/dep-1.0.0.crate',
					local=True,
					default_cargo_home=True,
					env={"CARGO_HOME": str(host)},
				)[1]
			files, content = log.split("--\n")
			self.assertEqual(
				files.splitlines(),
				["./registry/cache/index/dep-1.0.0.crate", "./registry/index/index/dep"],
			)
			self.assertEqual(content, "registry/cache/index/dep-1.0.0.crate")

			dest = Path(temp) / "dest"
			dest.mkdir()
			with (
				mock.patch.object(os, "link", side_effect=OSError(errno.EACCES, "Permission denied")),
				self.assertRaises(OSError) as direct,
			):
				run.link_or_copy(host / "registry/index/index/dep", dest / "dep")
			self.assertEqual(direct.exception.errno, errno.EACCES)
			with (
				mock.patch.object(os, "link", side_effect=OSError(errno.EACCES, "Permission denied")),
				self.assertRaises(shutil.Error) as raised,
			):
				run.seed(host, dest, configs=False, skip_klaw=True)
			self.assertIn("Permission denied", str(raised.exception))

	def test_sandbox_cargo_home_placeholder_is_set_when_omitted(self):
		log = self.evaluate(
			'printf "%s\\n%s\\n" "$SANDBOX_CARGO_HOME" "$CARGO_HOME"',
			local=False,
			default_cargo_home=True,
			sandbox="env SANDBOX_CARGO_HOME={cargo_home}",
		)[1]
		placeholder, env_home = log.splitlines()
		self.assertTrue(placeholder)
		self.assertEqual(placeholder, env_home)

	def test_allowlist_scrubs_secrets_in_build_and_agent_env(self):
		# Made-up values only; never inspect or copy the real process environment.
		fake_secrets = {
			"APP_SECRET": "fake-app-secret",
			"DB_PASSWORD": "fake-db-password",
			"AWS_ACCESS_KEY_ID": "fake-aws-id",
			"AWS_SECRET_ACCESS_KEY": "fake-aws-secret",
			"CLOUDFLARE_API_TOKEN": "fake-cf-token",
			"CLOUDFLARE_ACCOUNT_ID": "fake-cf-account",
			"DISCORD_WEBHOOK": "fake-discord-hook",
			"GH_TOKEN": "fake-gh-token",
			"GITHUB_TOKEN": "fake-github-token",
			"CUSTOM_API_KEY": "fake-custom-key",
			"CUSTOM_TOKEN": "fake-custom-token",
			"BWS_ACCESS_TOKEN": "fake-bws-token",
			"CARGO_REGISTRY_TOKEN": "fake-crates-token",
			"SSH_AUTH_SOCK": "/tmp/fake-ssh.sock",
			"UNLISTED_HOST_VAR": "fake-unlisted",
		}
		fake_agent_creds = {name: f"fake-{name.lower()}" for name in run.AGENT_CREDENTIALS}
		fake_target_dirs = {name: "/tmp/fake-target" for name in run.TARGET_DIRS}
		synthetic = {
			"PATH": f"{run.ROOT}/bin{os.pathsep}/usr/bin",
			"HOME": "/tmp/fake-home",
			"TMPDIR": "/tmp/fake-tmp",
			"SSL_CERT_FILE": "/etc/ssl/fake.pem",
			"NIX_SSL_CERT_FILE": "/nix/store/fake-ca.crt",
			"NIX_CC_WRAPPER_TARGET_HOST_aarch64_unknown_linux_gnu": "1",
			"CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER": "cc",
			"RUSTC": "/usr/bin/rustc",
			"CARGO_BUILD_JOBS": "4",
			"CARGO_HOME": "/tmp/fake-host-cargo",
			"XDG_CACHE_HOME": f"{run.ROOT}/cache",
			**fake_secrets,
			**fake_agent_creds,
			**fake_target_dirs,
		}

		built = run.build_env(base=synthetic, CARGO_TARGET_DIR="/tmp/grade-target")
		for secret in (*fake_secrets, *fake_agent_creds, "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
			self.assertNotIn(secret, built)
		self.assertEqual(built["CARGO_TARGET_DIR"], "/tmp/grade-target")
		self.assertEqual(built["CARGO_HOME"], "/tmp/fake-host-cargo")
		self.assertEqual(built["SSL_CERT_FILE"], "/etc/ssl/fake.pem")
		self.assertEqual(built["NIX_SSL_CERT_FILE"], "/nix/store/fake-ca.crt")
		self.assertEqual(built["NIX_CC_WRAPPER_TARGET_HOST_aarch64_unknown_linux_gnu"], "1")
		self.assertEqual(built["CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER"], "cc")
		self.assertEqual(built["RUSTC"], "/usr/bin/rustc")

		agent = run.agent_env(Path("/tmp/work"), Path("/tmp/isolated-cargo"), local=True, base=synthetic)
		for secret in (*fake_secrets, *fake_target_dirs):
			self.assertNotIn(secret, agent)
		for cred, value in fake_agent_creds.items():
			self.assertEqual(agent[cred], value)
		self.assertEqual(agent["PATH"], "/usr/bin")
		self.assertNotIn("XDG_CACHE_HOME", agent)
		self.assertEqual(agent["CARGO_HOME"], "/tmp/isolated-cargo")
		self.assertEqual(agent["PWD"], "/tmp/work")
		self.assertEqual(agent["CARGO_NET_OFFLINE"], "true")

		# Also verify the runner subprocess receives none of the made-up secrets (without printing real env).
		probe = " ".join(f'"${name}"' for name in sorted(fake_secrets))
		log = self.evaluate(f"printf '%s' {probe}", env=fake_secrets)[1]
		self.assertEqual(log, "")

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
