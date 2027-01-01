"""Break each source rule in a copy of the tree, and check that manifests.py fails on it."""

import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

root = Path(__file__).resolve().parents[2]
READS = (
	"AGENTS.md",
	"CHANGELOG.md",
	"Cargo.toml",
	"README.md",
	"VISION.md",
	"clippy.toml",
	"eval/cold-start/tasks",
	"llms.txt",
	"site/wasm/Cargo.lock",
	"site/wasm/Cargo.toml",
	"site/wasm/src",
	"skills/klaw/SKILL.md",
	"src",
)


class Guards(unittest.TestCase):
	def setUp(self):
		directory = TemporaryDirectory()
		self.addCleanup(directory.cleanup)
		self.tree = Path(directory.name)
		for name in READS:
			to = self.tree / name
			to.parent.mkdir(parents=True, exist_ok=True)
			(shutil.copytree if (root / name).is_dir() else shutil.copyfile)(root / name, to)

	def check(self):
		script = root / ".github/scripts/manifests.py"
		return subprocess.run([sys.executable, script], cwd=self.tree, capture_output=True, text=True)

	def rejects(self, name, text, expected):
		"""Expect `expected` in the failure once file `name` holds `text`, then put the file back."""
		path = self.tree / name
		before = path.read_text() if path.exists() else None
		path.write_text(text)
		result = self.check()
		if before is None:
			path.unlink()
		else:
			path.write_text(before)
		self.assertNotEqual(result.returncode, 0, f"accepted {name}:\n{text[-200:]}")
		self.assertIn(expected, result.stderr)

	def appends(self, name, text, expected):
		self.rejects(name, (self.tree / name).read_text() + text, expected)

	def replaces(self, name, old, new, expected):
		text = (self.tree / name).read_text()
		self.assertIn(old, text)
		self.rejects(name, text.replace(old, new), expected)

	def test_clean_tree_passes(self):
		result = self.check()
		self.assertEqual(result.returncode, 0, result.stderr)

	def test_lint_suppressions_stay_in_their_files(self):
		for attribute in (
			'#[allow(\n\tunsafe_code,\n\treason = "..."\n)]',
			"#[expect(unsafe_code)]",
			"#![warn(unsafe_code)]",
			'#[allow(dead_code, reason = "a[0]", unsafe_code)]',
			"#[cfg_attr(all(unix, not(miri)), allow(unsafe_code))]",
		):
			for name in ("src/search.rs", "src/new.rs", "site/wasm/src/driver.rs", "site/wasm/src/buffer/test.rs"):
				text = (self.tree / name).read_text() if (self.tree / name).exists() else ""
				self.rejects(name, f"{text}\n{attribute}\nfn f() {{}}\n", name)
		for attribute in (
			"#[allow(clippy::disallowed_methods)]",
			"#![allow(clippy :: all)]",
			"#[expect(clippy::style)]",
			"#[allow(\n\tdead_code,\n\twarnings,\n)]",
		):
			self.appends("src/history/key.rs", f"\n{attribute}\nfn f() {{}}\n", "src/history/key.rs")
		# An allowed file that needs the exception no more.
		self.replaces("src/hash/aes.rs", "unsafe_code", "dead_code", "unsafe_code: expected only in")

	def test_lints_stay_on(self):
		for manifest in ("Cargo.toml", "site/wasm/Cargo.toml"):
			self.replaces(manifest, 'unsafe_code = "deny"', 'unsafe_code = "warn"', "must deny unsafe_code")
			self.replaces(manifest, 'unsafe_code = "deny"', "", "must deny unsafe_code")
			lint = "allow_attributes_without_reason"
			self.replaces(manifest, f'{lint} = "deny"', f'{lint} = "warn"', f"must deny {lint}")
			for lint in ("disallowed_methods", "style", "all"):
				for level in ('"allow"', '{ level = "allow", priority = -1 }'):
					self.replaces(manifest, "[lints.clippy]", f"[lints.clippy]\n{lint} = {level}", f"must not allow {lint}")
			self.replaces(manifest, "[lints.rust]", '[lints.rust]\nwarnings = "allow"', "must not allow warnings")
		for method in ("Mutex::lock", "RwLock::read", "RwLock::write"):
			self.replaces("clippy.toml", f"std::sync::{method}", "std::sync::Other", f"must disallow std::sync::{method}")

	def test_version_archaeology(self):
		for text in (
			"In 0.9 the search",
			"Since `0.9.0` the search",
			"gone since v0.10",
			"BEFORE **0.8**, the search",
			"in klaw 0.9",
			"since version 0.9.0",
			"/// The search, which since\n\t/// 0.9 is parallel.",
		):
			for name in ("AGENTS.md", "README.md", "VISION.md", "llms.txt", "skills/klaw/SKILL.md", "src/lib.rs", "src/new.rs"):
				before = (self.tree / name).read_text() if (self.tree / name).exists() else ""
				self.rejects(name, f"{before}\n{text}\n", f"{name}:")

	def test_measurements_and_requirements_pass(self):
		with (self.tree / "README.md").open("a") as file:
			file.write('\nDone in 0.151 seconds, in 0.15 s, and in 0.9x the time. Add `klaw = "0.10"`, or `hashbrown` 0.17.\n')
			file.write("Fits in 0.25 GB, in 0.5 minutes, in 0.5% of runs. `for rate in [0.1, 0.5]`\n")
		result = self.check()
		self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == "__main__":
	unittest.main()
