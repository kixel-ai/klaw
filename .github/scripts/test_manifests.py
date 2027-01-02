"""Break each rule in a small tree that meets them all, and check that manifests.py fails on it."""

import json
import os
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from manifests import REPO_ROOT, check, code

for extra in (REPO_ROOT / "site", REPO_ROOT / "bench"):
	if str(extra) not in sys.path:
		sys.path.insert(0, str(extra))

import charts
import metadata

SITE_PATHS_TOML = "\n".join(f'    "{path}",' for path in metadata.site_inputs())
SITE_TEST_TOML = (
	f"[tests.site]\npaths = [\n{SITE_PATHS_TOML}\n]\nrun = 'just site'\n"
	"[tests.manifest-check]\n"
	'paths = [".github/scripts/manifests.py", "site/metadata.py", "bench/charts.py", "quest.toml"]\n'
	"run = 'python3 .github/scripts/manifests.py'\n"
)

LINTS = """
[lints.rust]
unsafe_code = "deny"

[lints.clippy]
allow_attributes_without_reason = "deny"
"""
ALLOW_UNSAFE = '#![allow(unsafe_code, reason = "...")]\n'
TREE = {
	"AGENTS.md": "# Rules\n",
	"CHANGELOG.md": """# Changelog

## [Unreleased]

### Fixed

- A bug.

## [0.10.1] - 2027-01-01

Fixes what 0.10.0 broke.

## [0.10.0] - 2026-12-24

Adds a search.
""",
	"Cargo.toml": f"""[package]
name = "klaw"
version = "0.10.1"

[dependencies]
hashbrown = {{ version = "0.17.2", default-features = false }}
{LINTS}""",
	"README.md": "# klaw\n",
	"VISION.md": "# Vision\n",
	"clippy.toml": """disallowed-methods = [
    { path = "std::sync::Mutex::lock" },
    { path = "std::sync::RwLock::read" },
    { path = "std::sync::RwLock::write" },
]
""",
	"eval/cold-start/tasks/01-walk/starter/Cargo.toml": '[dev-dependencies]\nklaw = "0.10"\n',
	"llms.txt": "# klaw\n",
	"quest.toml": f"[tests.miri]\nrun = 'just miri 1/2'\n[tests.miri-2]\nrun = 'just miri 2/2'\n{SITE_TEST_TOML}",
	"site/wasm/Cargo.lock": '[[package]]\nname = "klaw"\nversion = "0.10.1"\n',
	"site/wasm/Cargo.toml": f'[package]\nname = "klaw-playground"\n{LINTS}',
	"site/wasm/src/abi.rs": ALLOW_UNSAFE,
	"site/wasm/src/buffer.rs": ALLOW_UNSAFE,
	"site/wasm/src/driver.rs": "fn drive() {}\n",
	"skills/klaw/SKILL.md": "# klaw\n",
	"rattle/smoke/Cargo.toml": LINTS + 'disallowed_methods = "forbid"\n',
	"rattle/smoke/generated.rs": ALLOW_UNSAFE,
	"src/hash/aes.rs": ALLOW_UNSAFE,
	"src/tasks/job.rs": ALLOW_UNSAFE,
	"src/lib.rs": "//! A model checker.\n",
	"src/parallel/crew.rs": '#[allow(clippy::disallowed_methods, reason = "...")]\nfn lock() {}\n',
}


class Guards(unittest.TestCase):
	def setUp(self):
		directory = TemporaryDirectory()
		self.addCleanup(directory.cleanup)
		self.tree = Path(directory.name)
		for name, text in TREE.items():
			self.write(name, text)

	def write(self, name, text):
		path = self.tree / name
		path.parent.mkdir(parents=True, exist_ok=True)
		path.write_text(text)

	def restore(self, name):
		if name in TREE:
			self.write(name, TREE[name])
		else:
			(self.tree / name).unlink()

	def rejects(self, name, text, expected):
		"""Expect `expected` in the failure once file `name` holds `text`, then put the file back."""
		self.write(name, text)
		with self.assertRaises(SystemExit, msg=f"accepted {name}:\n{text[-200:]}") as failure:
			check(self.tree)
		self.assertIn(expected, str(failure.exception))
		self.restore(name)

	def accepts(self, name, text):
		self.write(name, text)
		try:
			check(self.tree)
		except SystemExit as failure:
			self.fail(f"rejected {name}: {failure}\n{text[-200:]}")
		self.restore(name)

	def appends(self, name, text, expected):
		self.rejects(name, TREE.get(name, "") + text, expected)

	def replaces(self, name, old, new, expected):
		self.assertIn(old, TREE[name])
		self.rejects(name, TREE[name].replace(old, new), expected)

	def test_clean_tree_passes(self):
		check(self.tree)

	def test_runtime_dependencies(self):
		only = "only hashbrown as a runtime dependency"
		self.replaces("Cargo.toml", "[dependencies]", '[dependencies]\nserde = "1"', only)
		self.appends("Cargo.toml", '\n[target."cfg(unix)".dependencies]\nlibc = "0.2"\n', only)
		for key in ('package = "other"', "optional = true"):
			self.replaces("Cargo.toml", "default-features = false", key, "depend on hashbrown directly")
		self.appends("Cargo.toml", "\n[features]\nextra = []\n", "no [features]")

	def test_generated_boundary(self):
		name = "rattle/smoke/Cargo.toml"
		self.appends(name, '\n[dependencies]\nmir2rs-rt = "1"\n', "no dependencies")
		self.appends(name, '\n[target."cfg(unix)".dependencies]\nlibc = "0.2"\n', "no dependencies")
		self.replaces(name, 'unsafe_code = "deny"', 'unsafe_code = "allow"', "must deny unsafe_code")
		for off in ('disallowed_methods = "deny"', 'disallowed_methods = { level = "warn" }', ""):
			self.replaces(name, 'disallowed_methods = "forbid"', off, "must forbid disallowed_methods")
		self.appends("rattle/smoke/test.rs", ALLOW_UNSAFE, "rattle/smoke/test.rs")
		self.replaces("rattle/smoke/generated.rs", "unsafe_code", "dead_code", "unsafe_code: expected only in")

	def test_changelog_opens_with_the_dated_version(self):
		self.replaces("CHANGELOG.md", "## [0.10.1]", "## [0.10.2] - 2027-01-02\n\nNext.\n\n## [0.10.1]", "0.10.1 to be the first")
		self.replaces("CHANGELOG.md", "## [0.10.1]", "## [0.10.2]\n\nUndated.\n\n## [0.10.1]", "0.10.1 to be the first")
		self.replaces("CHANGELOG.md", "[0.10.1] - 2027-01-01", "[0.10.1]", "expected a date after 0.10.1")
		self.replaces("CHANGELOG.md", "2027-01-01", "20270101", "expected a date after 0.10.1")
		self.replaces("CHANGELOG.md", "2027-01-01", "2027-02-30", "0.10.1 has no real date")
		self.replaces("CHANGELOG.md", "2026-12-24", "2026-13-24", "0.10.0 has no real date")
		for opening in ("- A list.", "### Fixed", "```rust"):
			self.replaces("CHANGELOG.md", "Fixes what 0.10.0 broke.", opening, "open with a summary paragraph")
		self.replaces("CHANGELOG.md", "Fixes what 0.10.0 broke.\n\n", "", "open with a summary paragraph")
		# A release leaves `Unreleased` empty.
		for unreleased in ("", "## [Unreleased]\n\n", "## [Unreleased]\n"):
			filled = "## [Unreleased]\n\n### Fixed\n\n- A bug.\n\n"
			self.accepts("CHANGELOG.md", TREE["CHANGELOG.md"].replace(filled, unreleased))

	def test_consumers_require_this_version(self):
		starter = "eval/cold-start/tasks/01-walk/starter/Cargo.toml"
		self.replaces(starter, "0.10", "0.9", 'expected klaw = "0.10"')
		self.replaces(starter, 'klaw = "0.10"', "", 'expected klaw = "0.10"')
		self.replaces("site/wasm/Cargo.lock", "0.10.1", "0.10.0", "expected one klaw 0.10.1")
		self.appends("site/wasm/Cargo.lock", TREE["site/wasm/Cargo.lock"], "expected one klaw 0.10.1")
		self.accepts("eval/cold-start/tasks/README.md", "Not a task.\n")
		(self.tree / starter).unlink()
		(self.tree / starter).parent.rmdir()
		(self.tree / "eval/cold-start/tasks/01-walk").rmdir()
		with self.assertRaisesRegex(SystemExit, "No cold-start tasks found"):
			check(self.tree)

	def test_every_miri_slice_runs(self):
		every = "every slice of `just miri` once"
		self.replaces("quest.toml", "just miri 2/2", "just tsan", every)
		self.replaces("quest.toml", "2/2", "1/2", every)
		self.replaces("quest.toml", "2/2", "2/3", every)
		self.replaces("quest.toml", "1/2", "1/3", every)
		self.rejects("quest.toml", f"[tests.tsan]\nrun = 'just tsan'\n{SITE_TEST_TOML}", every)
		self.accepts("quest.toml", f"[tests.miri]\nrun = 'just miri 1/1'\n{SITE_TEST_TOML}")

	def test_site_paths_source_of_truth(self):
		self.rejects("quest.toml", "[tests.miri]\nrun = 'just miri 1/1'\n", "must declare [tests.site]")
		self.rejects(
			"quest.toml",
			"[tests.miri]\nrun = 'just miri 1/1'\n[tests.site]\nrun = 'just site'\n",
			"non-empty paths list",
		)
		self.rejects(
			"quest.toml",
			"[tests.miri]\nrun = 'just miri 1/1'\n[tests.site]\npaths = []\nrun = 'just site'\n",
			"non-empty paths list",
		)
		for bad in ("*", "**", "**/*", "."):
			with self.subTest(catch_all=bad):
				self.replaces("quest.toml", '    "site/",\n', f'    "{bad}",\n    "site/",\n', "catch-all paths")
		for required in metadata.site_inputs():
			with self.subTest(missing=required):
				self.replaces("quest.toml", f'    "{required}",\n', "", required)
		for needed in ("site/metadata.py", "bench/charts.py"):
			with self.subTest(missing_manifest=needed):
				self.replaces("quest.toml", f'"{needed}", ', "", needed)

	def test_lint_suppressions_stay_in_their_files(self):
		for attribute in (
			'#[allow(\n\tunsafe_code,\n\treason = "..."\n)]',
			"#[expect(unsafe_code)]",
			"#![warn(unsafe_code)]",
			'#[allow(dead_code, reason = "a[0]", unsafe_code)]',
			"#[cfg_attr(all(unix, not(miri)), allow(unsafe_code))]",
			"/* /* nested */ */ #[allow(unsafe_code)]",
			"const QUOTE: char = '\"';\n#[allow(unsafe_code)]",
			"const RAW: &str = r#\"a\" // \"#;\n#[allow(unsafe_code)]",
			"fn f<'a>() {}\n#[allow(unsafe_code)]\nconst C: char = '\\'';",
		):
			for name in ("src/lib.rs", "src/new.rs", "site/wasm/src/driver.rs", "site/wasm/src/buffer/test.rs"):
				self.appends(name, f"\n{attribute}\nfn f() {{}}\n", name)
		for attribute in (
			"#[allow(clippy::disallowed_methods)]",
			"#![allow(clippy :: all)]",
			"#[expect(clippy::style)]",
			"#[allow(\n\tdead_code,\n\twarnings,\n)]",
			'#[allow(dead_code, reason = "a) b", warnings)]',
			'#[expect(dead_code, reason = r#"a") b"#, warnings)]',
			"#[allow(dead_code, /* :) */ warnings)]",
		):
			self.appends("src/history/key.rs", f"\n{attribute}\nfn f() {{}}\n", "src/history/key.rs")
		# An allowed file that needs the exception no more.
		self.replaces("src/hash/aes.rs", "unsafe_code", "dead_code", "unsafe_code: expected only in")
		self.replaces("src/hash/aes.rs", "#![allow(unsafe_code", "//! unsafe_code\n#![allow(dead_code", "unsafe_code: expected only in")
		self.rejects("src/lib.rs", "/* /* */\n", "never ends")

	def test_naming_a_lint_in_prose_passes(self):
		for text in (
			"// The crate denies `unsafe_code`.",
			"/* Clippy's `disallowed_methods` /* in `clippy::all` */ bans `Mutex::lock`. */",
			"/// To allow (or not) warnings.",
			'const HELP: &str = "allow(warnings), or \\"unsafe_code\\"";',
			'const HELP: &str = r##"clippy::style "# unsafe_code"##;',
		):
			self.accepts("src/lib.rs", f"{text}\nfn f() {{}}\n")

	def test_code_keeps_what_runs(self):
		for text, expected in (
			("a // b\nc", "a  \nc"),
			("a /* b /* c */ d */ e", "a   e"),
			(r'f("a\"b", b"c", c)', 'f("", b"", c)'),
			("f::<'a>('\"', '\\'', '\\u{1f}', b)", "f::<'a>( ,  ,  , b)"),
			('r#type(br#"a"b"#, r"\\", c)', 'r#type("", "", c)'),
		):
			self.assertEqual(code(text), expected)

	def test_ignored_tests_say_why(self):
		for attribute in ("#[ignore]", "#[cfg_attr(miri, ignore)]", "#[ cfg_attr( any(miri, windows), ignore ) ]", "#[cfg_attr(miri, ignore, test)]"):
			for name in ("src/search/test.rs", "site/wasm/src/test.rs"):
				self.rejects(name, f"#[test]\n{attribute}\nfn f() {{}}\n", f"{name}: an ignored test must say why")
		self.accepts("src/search/test.rs", '#[test]\n#[cfg_attr(miri, ignore = "too slow")]\nfn f() { g(a, ignore) }\n')

	def test_lints_stay_on(self):
		for manifest in ("Cargo.toml", "site/wasm/Cargo.toml", "rattle/smoke/Cargo.toml"):
			for lint in ("unsafe_code", "allow_attributes_without_reason"):
				on = f'{lint} = "deny"'
				for off in (f'{lint} = "warn"', f'{lint} = {{ level = "warn", priority = 1 }}', ""):
					self.replaces(manifest, on, off, f"must deny {lint}")
				self.accepts(manifest, TREE[manifest].replace(on, f'{lint} = {{ level = "deny", priority = 1 }}'))
				self.accepts(manifest, TREE[manifest].replace(on, f'{lint} = "forbid"'))
			for lint in ("disallowed_methods", "style", "all"):
				for off in ('"allow"', '{ level = "allow", priority = -1 }'):
					base = TREE[manifest].replace(f'{lint} = "forbid"', "")
					self.rejects(manifest, base + f"\n{lint} = {off}\n", f"must not allow {lint}")
			self.replaces(manifest, "[lints.rust]", '[lints.rust]\nwarnings = "allow"', "must not allow warnings")
		for method in ("Mutex::lock", "RwLock::read", "RwLock::write"):
			self.replaces("clippy.toml", f"std::sync::{method}", "std::sync::Other", f"must disallow std::sync::{method}")
		for directory in ("", "site/", "site/wasm/", "rattle/", "rattle/smoke/"):
			for name in (".clippy.toml", "clippy.toml"):
				if directory + name != "clippy.toml":
					self.rejects(directory + name, "", f"{directory}{name} would hide the bans")

	def test_version_archaeology(self):
		for text in (
			"In 0.9 the search",
			"Since `0.9.0` the search",
			"gone since v0.10",
			"new in 0.11",
			"BEFORE **0.8**, the search",
			"in klaw 0.9",
			"since version 0.9.0",
			"Since 0.9, 2 threads search.",
			"since 0.9-0.10 the search",
			"in 0.9–0.10 the search",
			"in 0.9/0.10 the search",
			"Since 0.9... the search",
			"/// The search, which since\n\t/// 0.9 is parallel.",
		):
			for name in ("AGENTS.md", "README.md", "VISION.md", "llms.txt", "skills/klaw/SKILL.md", "src/lib.rs", "src/new.rs"):
				self.appends(name, f"\n{text}\n", f"{name}:")

	def test_measurements_and_requirements_pass(self):
		self.accepts(
			"README.md",
			"Done in 0.151 seconds, in 0.15 s, and in 0.9x the time. Add `klaw = \"0.10\"`, or `hashbrown` 0.17.\n"
			"Fits in 0.25 GB, in 0.5 minutes, in 0.5–0.8 seconds, in 0.5-0.8% of runs. `for rate in [0.1, 0.5]`\n"
			"Breaks in 0.5 of runs, in 0.25, in 0.9× the time, `in 0.1..0.5`, since 0.1 + 0.2 != 0.3.\n",
		)


class SitePathSelection(unittest.TestCase):
	"""Verify real `quest test --tier nightly --base ... --json` path selection against quest.toml."""

	def setUp(self):
		directory = TemporaryDirectory()
		self.addCleanup(directory.cleanup)
		self.root = Path(directory.name)
		self.git("init", "-q")
		self.git("config", "user.name", "test")
		self.git("config", "user.email", "test@example.org")
		shutil.copyfile(REPO_ROOT / "quest.toml", self.root / "quest.toml")
		self.site_files = (*charts.OUTPUTS, metadata.MANIFESTS_SCRIPT, metadata.RELEASE_NOTES_SCRIPT)
		self.unrelated_files = ("VISION.md", "AGENTS.md", "CONTRIBUTING.md", "quest/dummy.md")
		for rel in (*self.site_files, *self.unrelated_files):
			path = self.root / rel
			path.parent.mkdir(parents=True, exist_ok=True)
			path.write_text("base\n")
		self.git("add", "-A")
		self.git("commit", "-q", "-m", "base")
		self.base = self.git("rev-parse", "HEAD")

	def git(self, *args):
		env = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
		return subprocess.check_output(["git", *args], cwd=self.root, env=env, text=True).strip()

	def reset(self):
		self.git("reset", "--hard", "-q", self.base)
		self.git("clean", "-fdq")

	def selected_nightly(self):
		result = subprocess.run(
			["quest", "--root", str(self.root), "test", "--tier", "nightly", "--base", self.base, "--json"],
			capture_output=True,
			text=True,
		)
		if result.returncode != 0:
			self.fail(f"quest test --json failed ({result.returncode}): {result.stderr}")
		return {entry["task"] for entry in json.loads(result.stdout)["include"]}

	def test_isolated_chart_and_changelog_modifications_select_site(self):
		for rel in self.site_files:
			with self.subTest(modified=rel):
				self.reset()
				(self.root / rel).write_text("updated\n")
				self.git("add", rel)
				self.git("commit", "-q", "-m", f"modify {rel}")
				self.assertIn("site", self.selected_nightly())

	def test_chart_and_changelog_deletions_and_renames_select_site(self):
		targets = (charts.OUTPUTS[0], metadata.MANIFESTS_SCRIPT, metadata.RELEASE_NOTES_SCRIPT)
		for rel in targets:
			with self.subTest(deleted=rel):
				self.reset()
				self.git("rm", "-q", rel)
				self.git("commit", "-q", "-m", f"delete {rel}")
				self.assertIn("site", self.selected_nightly())
			with self.subTest(renamed_out=rel):
				self.reset()
				self.git("mv", rel, "quest/moved-input")
				self.git("commit", "-q", "-m", f"rename {rel}")
				self.assertIn("site", self.selected_nightly())
		with self.subTest(renamed_into_charts=True):
			self.reset()
			self.git("mv", "quest/dummy.md", f"{charts.OUTPUT_DIR}renamed.svg")
			self.git("commit", "-q", "-m", "rename into charts")
			self.assertIn("site", self.selected_nightly())

	def test_unrelated_diffs_do_not_select_site(self):
		self.assertNotIn("site", self.selected_nightly())
		for rel in self.unrelated_files:
			with self.subTest(modified=rel):
				self.reset()
				(self.root / rel).write_text("updated\n")
				self.git("add", rel)
				self.git("commit", "-q", "-m", f"modify {rel}")
				self.assertNotIn("site", self.selected_nightly())
		with self.subTest(renamed_unrelated=True):
			self.reset()
			self.git("mv", "quest/dummy.md", "quest/other.md")
			self.git("commit", "-q", "-m", "rename unrelated")
			self.assertNotIn("site", self.selected_nightly())
		with self.subTest(deleted_unrelated=True):
			self.reset()
			self.git("rm", "-q", "quest/dummy.md")
			self.git("commit", "-q", "-m", "delete unrelated")
			self.assertNotIn("site", self.selected_nightly())


if __name__ == "__main__":
	unittest.main()
