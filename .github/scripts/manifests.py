"""Check the published runtime surface and the two consumers outside the workspace."""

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
