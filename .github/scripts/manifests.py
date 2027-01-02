"""Check the published runtime surface, the release's summary, the two consumers outside the workspace, and the source
rules no compiler lint can hold alone. test_manifests.py breaks each rule and expects `check` to fail."""

import re
import sys
import tomllib
from datetime import date
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
BROAD_PATTERNS = {"", ".", "./", "/", "*", "**", "**/*"}

# A Rust comment, string or character. Block comments nest, so `code` finds their ends itself.
LITERAL = re.compile(
	r"""//[^\n]*|/\*|\b(?:b|c)?r(?P<hashes>\#*)".*?"(?P=hashes)|"(?:\\.|[^"\\])*"|'(?:\\(?:u\{[^}]*\}|x..|.)|[^\\'])'""",
	re.DOTALL,
)

# The only files that may name each lint. Naming it is the one way to turn it off, however the attribute is wrapped,
# so the scan reads no attribute syntax. A listed file that no longer names it fails too, which keeps the list true.
SUPPRESSED = {
	r"unsafe_code": {"src/hash/aes.rs", "src/tasks/job.rs", "site/wasm/src/abi.rs", "site/wasm/src/buffer.rs", "rattle/smoke/generated.rs"},
	# Clippy's `style` group holds `disallowed_methods`, `all` holds `style`, and `warnings` is whatever only warns unasked.
	r"disallowed_methods|clippy\s*::\s*(?:all|style)|(?:allow|expect)\s*\([^)]*\bwarnings": {"src/parallel/crew.rs"},
}
DOCS = ("AGENTS.md", "README.md", "VISION.md", "llms.txt", "skills/klaw/SKILL.md")


def read(path):
	with path.open("rb") as file:
		return tomllib.load(file)


def level(lint):
	"""A lint's level, from either form Cargo takes."""
	return lint["level"] if isinstance(lint, dict) else lint


def code(text):
	"""Rust `text` with a space for each comment and character, and `""` for each string."""
	out, at = [], 0
	while found := LITERAL.search(text, at):
		out.append(text[at : found.start()])
		at = found.end()
		if found[0] == "/*":
			depth = 1
			while depth:
				mark = re.compile(r"/\*|\*/").search(text, at)
				if not mark:
					raise SystemExit("a block comment never ends")
				depth += 1 if mark[0] == "/*" else -1
				at = mark.end()
		out.append('""' if found[0].endswith(('"', "#")) and not found[0].startswith("/") else " ")
	return "".join(out) + text[at:]


def check(root):
	"""Raise `SystemExit` with what is wrong in the repository at `root`."""
	manifest = read(root / "Cargo.toml")
	deps = manifest["dependencies"]
	if set(deps) != {"hashbrown"} or any(t.get("dependencies") for t in manifest.get("target", {}).values()):
		raise SystemExit("Cargo.toml must declare only hashbrown as a runtime dependency")
	spec = deps["hashbrown"]
	if isinstance(spec, dict) and (spec.get("package", "hashbrown") != "hashbrown" or spec.get("optional")):
		raise SystemExit("Cargo.toml must depend on hashbrown directly, without an implicit feature")
	if "features" in manifest:
		raise SystemExit("Cargo.toml must have no [features]")
	version = manifest["package"]["version"]

	changelog(root, version)

	major_minor = ".".join(version.split(".")[:2])
	tasks = sorted(task for task in (root / "eval/cold-start/tasks").iterdir() if task.is_dir())
	if not tasks:
		raise SystemExit("No cold-start tasks found")
	for task in tasks:
		starter = task / "starter" / "Cargo.toml"
		requirement = read(starter).get("dev-dependencies", {}).get("klaw")
		if requirement != major_minor:
			raise SystemExit(f"{starter}: expected klaw = \"{major_minor}\", found {requirement!r}")

	lock = "site/wasm/Cargo.lock"
	versions = [pkg["version"] for pkg in read(root / lock)["package"] if pkg["name"] == "klaw"]
	if versions != [version]:
		raise SystemExit(f"{lock}: expected one klaw {version}, found {versions}")

	# The nightly splits Miri's sweep between runners, and a slice nobody runs would go unnoticed.
	quest = read(root / "quest.toml")
	runs = " ".join(test["run"] for test in quest["tests"].values())
	slices = sorted((int(of), int(at)) for at, of in re.findall(r"\bjust miri (\d+)/(\d+)", runs))
	if not slices or slices != [(len(slices), at + 1) for at in range(len(slices))]:
		raise SystemExit(f"quest.toml must run every slice of `just miri` once, found {slices}")
	site_paths(quest)

	smoke = read(root / "rattle/smoke/Cargo.toml")
	for table in (smoke, *smoke.get("target", {}).values()):
		if any(table.get(key) for key in ("dependencies", "build-dependencies", "dev-dependencies")):
			raise SystemExit("rattle/smoke/Cargo.toml must have no dependencies")

	lints(root)
	sources = {
		path.relative_to(root).as_posix(): path.read_text()
		for top in ("src", "site/wasm/src", "rattle/smoke")
		for path in (root / top).rglob("*.rs")
	}
	attributes(sources)
	archaeology(sources | {path: (root / path).read_text() for path in DOCS}, version)


def _site_metadata():
	site_dir = str(REPO_ROOT / "site")
	if site_dir not in sys.path:
		sys.path.insert(0, site_dir)
	import metadata

	return metadata


def path_covered(patterns, target):
	"""Whether `patterns` from quest.toml covers repository path or directory `target`."""
	return any(pattern == target or (pattern.endswith("/") and target.startswith(pattern)) for pattern in patterns)


def site_paths(quest):
	"""`tests.site.paths` must cover every input site/build.py and the chart/changelog checks read."""
	tests = quest.get("tests", {})
	site = tests.get("site")
	if not isinstance(site, dict):
		raise SystemExit("quest.toml must declare [tests.site]")
	paths = site.get("paths")
	if not isinstance(paths, list) or not paths or not all(isinstance(p, str) for p in paths):
		raise SystemExit("quest.toml [tests.site] must declare a non-empty paths list")
	broad = sorted(set(paths) & BROAD_PATTERNS)
	if broad:
		raise SystemExit(f"quest.toml [tests.site] must not use catch-all paths {broad}")
	meta = _site_metadata()
	required = (*meta.site_inputs(), *meta.site_input_files())
	missing = [item for item in required if not path_covered(paths, item)]
	if missing:
		raise SystemExit(f"quest.toml [tests.site].paths is missing required site inputs: {', '.join(missing)}")

	manifest_test = tests.get("manifest-check")
	if isinstance(manifest_test, dict) and "paths" in manifest_test:
		manifest_paths = manifest_test["paths"]
		needed = ("site/metadata.py", "bench/charts.py")
		missing_manifest = [item for item in needed if not path_covered(manifest_paths, item)]
		if missing_manifest:
			raise SystemExit(
				f"quest.toml [tests.manifest-check].paths is missing site manifest inputs: {', '.join(missing_manifest)}"
			)


def changelog(root, version):
	"""klaw.kixel.me shows each release's date and opening paragraph, and builds only after it is published."""
	log = (root / "CHANGELOG.md").read_text()
	sections = re.findall(r"^## \[([^\]]+)\](.*)\n((?:(?!## ).*\n?)*)", log, re.MULTILINE)
	if sections and sections[0][0] == "Unreleased":
		del sections[0]
	if not sections or sections[0][0] != version:
		raise SystemExit(f"CHANGELOG.md: expected {version} to be the first version")
	for number, dated, _ in sections:
		# `fromisoformat` also takes forms such as 20270101.
		if not re.fullmatch(r" - \d{4}-\d\d-\d\d", dated):
			raise SystemExit(f"CHANGELOG.md: expected a date after {number}, found {dated!r}")
		try:
			date.fromisoformat(dated[3:])
		except ValueError as error:
			raise SystemExit(f"CHANGELOG.md: {number} has no real date: {error}") from None
	opening = sections[0][2].lstrip("\n")
	if not re.match(r"[A-Z`]", opening) or opening.startswith("```"):
		raise SystemExit(f"CHANGELOG.md: expected {version} to open with a summary paragraph")


def lints(root):
	"""Every crate denies what it must, and clippy.toml covers all of them."""
	for name in ("Cargo.toml", "site/wasm/Cargo.toml", "rattle/smoke/Cargo.toml"):
		table = read(root / name).get("lints", {})
		for group, lint in (("rust", "unsafe_code"), ("clippy", "allow_attributes_without_reason")):
			if level(table.get(group, {}).get(lint)) not in ("deny", "forbid"):
				raise SystemExit(f"{name}: [lints.{group}] must deny {lint}")
		# Any of these turns off clippy.toml's ban for the whole crate.
		for group, lint in (("rust", "warnings"), ("clippy", "all"), ("clippy", "style"), ("clippy", "disallowed_methods")):
			if level(table.get(group, {}).get(lint)) == "allow":
				raise SystemExit(f"{name}: [lints.{group}] must not allow {lint}")
		# The generated files are outside the source scan. A local allow(clippy::all) can override deny.
		if name == "rattle/smoke/Cargo.toml" and level(table.get("clippy", {}).get("disallowed_methods")) != "forbid":
			raise SystemExit(f"{name}: [lints.clippy] must forbid disallowed_methods")

	banned = {method["path"] for method in read(root / "clippy.toml")["disallowed-methods"]}
	missing = {"std::sync::Mutex::lock", "std::sync::RwLock::read", "std::sync::RwLock::write"} - banned
	if missing:
		raise SystemExit(f"clippy.toml must disallow {', '.join(sorted(missing))}")
	# Clippy reads the nearest file up from each crate, and `.clippy.toml` before `clippy.toml`.
	for nearer in (
		".clippy.toml",
		"site/.clippy.toml",
		"site/clippy.toml",
		"site/wasm/.clippy.toml",
		"site/wasm/clippy.toml",
		"rattle/.clippy.toml",
		"rattle/clippy.toml",
		"rattle/smoke/.clippy.toml",
		"rattle/smoke/clippy.toml",
	):
		if (root / nearer).exists():
			raise SystemExit(f"{nearer} would hide the bans in clippy.toml")


def attributes(sources):
	"""Lints are turned off only where listed, and tests only with a reason."""
	sources = {path: code(text) for path, text in sources.items()}
	for lint, allowed in SUPPRESSED.items():
		found = {path for path, text in sources.items() if re.search(rf"\b(?:{lint})\b", text)}
		if found != allowed:
			raise SystemExit(f"{lint}: expected only in {sorted(allowed)}, found in {sorted(found)}")
	# Clippy's `ignore_without_reason` misses what `cfg_attr(miri, ignore)` leaves out of its own build.
	for path, text in sources.items():
		if re.search(r"#\s*\[[^\]]*\bignore\s*[,\])]", text):
			raise SystemExit(f'{path}: an ignored test must say why, as `ignore = "reason"`')


def archaeology(texts, version):
	"""Docs describe klaw as it is, and CHANGELOG.md what each version changed."""
	# The gap spans Markdown marks and a comment's next line.
	gap = r"[\s`*\"'/!]+"
	# Up to the next minor version, as `0.25` names none. What follows tells a measurement, as in "in 0.5 GB", a share,
	# as in "in 0.5 of runs", or arithmetic, as in "in 0.1..0.5" or "since 0.1 + 0.2".
	major, minor = (int(part) for part in version.split(".")[:2])
	minors = "|".join(str(n) for n in range(minor + 1 if major == 0 else 99, -1, -1))
	unit = (
		r"(?:\s*[-–]\s*\d[\d.]*)?\s*(?:%|×|(?:[nmuµ]?s|sec|seconds?|min|minutes?|h|hours?|[kmgt]i?b|of|percent|times)\b"
		r"|\.\.=?\s*\d|[+*]\s*\d|[<>=]=?\s*\d)"
	)
	pattern = re.compile(
		rf"\b(?:in|since|before){gap}(?:klaw{gap})?(?:version{gap})?v?0\.(?:{minors})\b(?!{unit})", re.IGNORECASE
	)
	for path, text in texts.items():
		if match := pattern.search(text):
			line = text.count("\n", 0, match.start()) + 1
			raise SystemExit(f"{path}:{line}: version history belongs in CHANGELOG.md, found {match[0]!r}")


if __name__ == "__main__":
	check(Path(__file__).resolve().parents[2])
