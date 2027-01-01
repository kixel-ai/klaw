"""Check the published runtime surface, the release's summary, the two consumers outside the workspace, and the source
rules no compiler lint can hold alone. test_manifests.py breaks each source rule and expects this to fail."""

import re
import tomllib
from pathlib import Path


def read(path):
	with Path(path).open("rb") as file:
		return tomllib.load(file)


root = read("Cargo.toml")
deps = root["dependencies"]
if set(deps) != {"hashbrown"} or any(t.get("dependencies") for t in root.get("target", {}).values()):
	raise SystemExit("Cargo.toml must declare only hashbrown as a runtime dependency")
spec = deps["hashbrown"]
if isinstance(spec, dict) and (spec.get("package", "hashbrown") != "hashbrown" or spec.get("optional")):
	raise SystemExit("Cargo.toml must depend on hashbrown directly, without an implicit feature")
if "features" in root:
	raise SystemExit("Cargo.toml must have no [features]")

version = root["package"]["version"]

# klaw.kixel.me shows this paragraph, and builds only after the release is published.
opening = re.search(rf"^## \[{re.escape(version)}\] - \d{{4}}-\d\d-\d\d\n+(.*)", Path("CHANGELOG.md").read_text(), re.MULTILINE)
if not opening or not re.match(r"[A-Z`]", opening[1]) or opening[1].startswith("```"):
	raise SystemExit(f"CHANGELOG.md: expected a dated {version} section that opens with a summary paragraph")

major_minor = ".".join(version.split(".")[:2])
tasks = sorted(Path("eval/cold-start/tasks").iterdir())
if not tasks:
	raise SystemExit("No cold-start tasks found")
for task in tasks:
	starter = task / "starter" / "Cargo.toml"
	requirement = read(starter).get("dev-dependencies", {}).get("klaw")
	if requirement != major_minor:
		raise SystemExit(f"{starter}: expected klaw = \"{major_minor}\", found {requirement!r}")

lock = "site/wasm/Cargo.lock"
versions = [pkg["version"] for pkg in read(lock)["package"] if pkg["name"] == "klaw"]
if versions != [version]:
	raise SystemExit(f"{lock}: expected one klaw {version}, found {versions}")

for manifest in ("Cargo.toml", "site/wasm/Cargo.toml"):
	lints = read(manifest).get("lints", {})
	for group, lint in (("rust", "unsafe_code"), ("clippy", "allow_attributes_without_reason")):
		if lints.get(group, {}).get(lint) not in ("deny", "forbid"):
			raise SystemExit(f"{manifest}: [lints.{group}] must deny {lint}")
	# Any of these turns off clippy.toml's ban for the whole crate.
	for group, lint in (("rust", "warnings"), ("clippy", "all"), ("clippy", "style"), ("clippy", "disallowed_methods")):
		level = lints.get(group, {}).get(lint)
		if (level["level"] if isinstance(level, dict) else level) == "allow":
			raise SystemExit(f"{manifest}: [lints.{group}] must not allow {lint}")

banned = {method["path"] for method in read("clippy.toml")["disallowed-methods"]}
missing = {"std::sync::Mutex::lock", "std::sync::RwLock::read", "std::sync::RwLock::write"} - banned
if missing:
	raise SystemExit(f"clippy.toml must disallow {', '.join(sorted(missing))}")

sources = {path.as_posix(): path.read_text() for top in ("src", "site/wasm/src") for path in Path(top).rglob("*.rs")}

# The only files that may name each lint. Naming it is the one way to turn it off, however the attribute is wrapped,
# so the scan reads no attribute syntax. A listed file that no longer names it fails too, which keeps the list true.
suppressed = {
	r"unsafe_code": {"src/hash/aes.rs", "site/wasm/src/abi.rs", "site/wasm/src/buffer.rs"},
	# Clippy's `style` group holds `disallowed_methods`, `all` holds `style`, and `warnings` is whatever only warns unasked.
	r"disallowed_methods|clippy\s*::\s*(?:all|style)|(?:allow|expect)\s*\([^)]*\bwarnings": {"src/parallel/crew.rs"},
}
for lint, allowed in suppressed.items():
	found = {path for path, text in sources.items() if re.search(rf"\b(?:{lint})\b", text)}
	if found != allowed:
		raise SystemExit(f"{lint}: expected only in {sorted(allowed)}, found in {sorted(found)}")

# Docs describe klaw as it is, and CHANGELOG.md what each version changed. The gap spans Markdown marks and a comment's
# next line. Two digits at most and no unit, so a measurement such as "in 0.151 seconds" or "in 0.5 GB" passes.
gap = r"[\s`*\"'/!]+"
unit = r"\s*(?:%|(?:[nmuµ]?s|sec|seconds?|min|minutes?|h|hours?|[kmgt]i?b)\b)"
archaeology = re.compile(rf"\b(?:in|since|before){gap}(?:klaw{gap})?(?:version{gap})?v?0\.\d\d?\b(?!{unit})", re.IGNORECASE)
docs = ("AGENTS.md", "README.md", "VISION.md", "llms.txt", "skills/klaw/SKILL.md")
for path, text in (sources | {path: Path(path).read_text() for path in docs}).items():
	if match := archaeology.search(text):
		line = text.count("\n", 0, match.start()) + 1
		raise SystemExit(f"{path}:{line}: version history belongs in CHANGELOG.md, found {match[0]!r}")
