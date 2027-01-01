"""The deployed revision and release summaries shown on klaw.kixel.me."""

import os
import re
import subprocess
from datetime import date
from html import escape
from pathlib import Path


def deployment_commit(*, local=True):
	"""A release build may name a different revision from the verifier's checkout."""
	if commit := os.environ.get("KLAW_SITE_COMMIT"):
		return commit
	if not local:
		return None
	root = Path(__file__).resolve().parent.parent
	commit = subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, check=True, capture_output=True, text=True).stdout.strip()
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
