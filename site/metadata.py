"""The deployed revision, shared asset/input manifests, and release summaries for klaw.kixel.me."""

import os
import re
import subprocess
import sys
from datetime import date
from html import escape
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Static files copied from site/ into the staged output, plus fonts and generated SVGs.
STATIC_ASSETS = ("site.js", "worker.js", "style.css", "night.png", "og.png", "robots.txt", "sitemap.xml")
FONT_FAMILIES = ("JetBrainsMono", "SpaceGrotesk")
FONT_SUFFIXES = (".woff2", "-OFL.txt")
MEDIA_ARTIFACTS = ("og.png", "night.png", "klaw.svg", "crab.svg")
FONT_ARTIFACTS = tuple(f"fonts/{family}.woff2" for family in FONT_FAMILIES)

# Repository paths read by site/build.py, site/benchmarks.py, site/test_verify_browser.py, and `tests.site`.
LOGO = "assets/klaw.svg"
EXAMPLE = "examples/job_cancel.rs"
EXAMPLES_DIR = "examples/"
LLMS = "llms.txt"
SKILL = "skills/klaw/SKILL.md"
CHANGELOG = "CHANGELOG.md"
CRATE_LIB = "src/lib.rs"
CARGO_MANIFEST = "Cargo.toml"
CARGO_LOCK = "Cargo.lock"
CARGO_CONFIG_DIR = ".cargo/"
CLIPPY_CONFIG = "clippy.toml"
README = "README.md"
JUSTFILE = "justfile"
SITE_GRAPH_TEST = "tests/site_graph.rs"
MANIFESTS_SCRIPT = ".github/scripts/manifests.py"
RELEASE_NOTES_SCRIPT = ".github/scripts/release-notes.sh"


def _charts_module():
	bench = str(ROOT / "bench")
	if bench not in sys.path:
		sys.path.insert(0, bench)
	import charts

	return charts


def site_inputs():
	"""Repository paths that `tests.site.paths` in quest.toml must cover."""
	charts = _charts_module()
	return (
		"site/",
		LOGO,
		charts.OUTPUT_DIR,
		*charts.INPUTS,
		CHANGELOG,
		JUSTFILE,
		CLIPPY_CONFIG,
		EXAMPLES_DIR,
		SITE_GRAPH_TEST,
		"src/",
		CARGO_MANIFEST,
		CARGO_LOCK,
		CARGO_CONFIG_DIR,
		README,
		SKILL,
		LLMS,
		MANIFESTS_SCRIPT,
		RELEASE_NOTES_SCRIPT,
	)


def site_input_files():
	"""Concrete repository files checked by `tests.site` beyond directory prefixes."""
	charts = _charts_module()
	return (*charts.OUTPUTS, EXAMPLE, CRATE_LIB)


def deployment_commit(*, local=True):
	"""A release build may name a different revision from the verifier's checkout."""
	if commit := os.environ.get("KLAW_SITE_COMMIT"):
		return commit
	if not local:
		return None
	commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()
	if not commit:
		raise ValueError("git returned an empty commit for the site deployment metadata")
	return commit


# The page shows this many of the newest releases and links to the rest.
RELEASES = 4


def releases(log, version):
	"""The newest releases, each by the summary that opens its section of CHANGELOG.md."""
	sections = re.findall(r"^## \[(\d+\.\d+\.\d+)\] - (\S+)\n(.*?)(?=^## |\Z)", log, re.MULTILINE | re.DOTALL)[:RELEASES]
	if not sections or sections[0][0] != version:
		raise ValueError(f"Expected CHANGELOG.md to open with {version}")
	html = ""
	for number, day, body in sections:
		summary = " ".join(body.strip().split("\n\n")[0].split())
		if not summary or summary.startswith(("#", "-", "|", "`" * 3)):
			raise ValueError(f"Expected {number} in CHANGELOG.md to open with a summary")
		summary = re.sub(r"`([^`]+)`", r"<code>\1</code>", escape(summary, quote=False))
		when = date.fromisoformat(day)
		html += (
			f'<article><h3>{number}</h3><time datetime="{day}">{when:%B} {when.day}, {when.year}</time><p>{summary}</p>'
			f'<a class="text-link" href="https://github.com/kixel-ai/klaw/releases/tag/v{number}" '
			f'aria-label="Release notes for {number}">Release notes <svg aria-hidden="true"><use href="#external"/></svg></a></article>'
		)
	return html
