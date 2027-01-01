"""Exercise the site's release and figure contracts and the verifier's edge readback."""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import threading
import unittest
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock
from xml.etree import ElementTree as ET

import benchmarks
import metadata
import verify_browser

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / ".github/scripts"))

import charts
import manifests

EXPECTED = {"deploy.json": b"new marker", "index.html": b"new page", "site.js": b"new script"}


class SiteContent(unittest.TestCase):
	def test_release_summary_and_notes_share_section_boundaries(self):
		notes = "Fixes a bug in\n`check`.\n\n### Fixed\n\n- Details."
		log = f"""## [Unreleased]

Pending.

## [1.2.3] - 2027-01-01

{notes}

## [1.2.2] - 2026-12-31

Earlier.
"""
		with TemporaryDirectory() as directory:
			path = Path(directory) / "CHANGELOG.md"
			path.write_text(log)
			manifests.changelog(path.parent, "1.2.3")
			command = [ROOT / ".github/scripts/release-notes.sh", "1.2.3", path]
			self.assertEqual(subprocess.check_output(command, text=True).strip(), notes)
			articles = metadata.releases(log, "1.2.3")
			self.assertEqual(re.findall(r"<h3>(.*?)</h3>", articles), ["1.2.3", "1.2.2"])
			self.assertIn("<p>Fixes a bug in <code>check</code>.</p>", articles)
			self.assertNotIn("Details", articles)
			path.write_text(log.replace(notes, ""))
			with self.assertRaises(SystemExit):
				manifests.changelog(path.parent, "1.2.3")
			with self.assertRaises(ValueError):
				metadata.releases(path.read_text(), "1.2.3")
			self.assertNotEqual(subprocess.run(command, capture_output=True).returncode, 0)

	def test_deployment_override_and_explicit_commit(self):
		with (
			mock.patch.dict(os.environ, KLAW_SITE_COMMIT="release"),
			mock.patch.object(verify_browser, "verify") as verify,
			mock.patch.object(verify_browser, "read_staged", return_value={"deploy.json": b'{"commit":"release"}'}),
			mock.patch.object(sys, "argv", ["verify_browser.py"]),
		):
			self.assertEqual(verify_browser.main(), 0)
			verify.assert_called_once()
			sys.argv.extend(["--url", "https://example.org/", "--commit", "different"])
			with mock.patch.object(sys, "stderr"):
				self.assertEqual(verify_browser.main(), 1)
			verify.assert_called_once()

	def test_benchmarks_name_the_measured_commit_independently_of_releases(self):
		template = (ROOT / "site/index.html").read_text()
		section = template.split('id="benchmarks"', 1)[1].split("</section>", 1)[0]
		values = benchmarks.values()
		html = re.sub(r"\{\{ (\S+) \}\}", lambda match: values[match[1]], section)
		self.assertIn(f'/commit/{charts.COMMIT}">{charts.COMMIT[:7]}</a>', html)
		# Only the two other checkers are measured at a release.
		self.assertNotRegex(html, r"(?<!TLC )(?<!Stateright )\b\d+\.\d+\.\d+\b|newer than|older than")

	def test_readme_and_site_draw_the_same_linear_scale_from_recorded_runs(self):
		plots = [benchmarks.scale()]
		for name, theme in charts.THEMES.items():
			for chart, render, runs in (
				("vs-tlc", charts.make_vs_tlc, benchmarks.compare),
				("vs-stateright", charts.make_vs_stateright, benchmarks.compare),
				("scaling", charts.make_scaling, benchmarks.scaling),
			):
				svg = (charts.OUT / f"{chart}-{name}.svg").read_text()
				self.assertEqual(svg, render(runs, theme))
				self.assertIn(benchmarks.values()["bench.klaw"], svg)
				self.assertIn(charts.COMMIT[:7], svg)
			plots.append(charts.make_scaling(benchmarks.scaling, theme))
		for plot in plots:
			xs = [float(point.get("cx")) for point in ET.fromstring(plot).findall(".//{*}circle")]
			self.assertEqual(len(xs), 4)
			for x, n in zip(xs, (1, 2, 4, 8)):
				# Coordinates are serialized to a tenth of a pixel.
				self.assertAlmostEqual(x, xs[0] + (n - 1) * (xs[-1] - xs[0]) / 7, delta=0.1)


class Edge:
	"""Serve each asset's old bytes, or a 404, for its first few reads, as an edge cache can."""

	def __init__(self, stale_reads: dict[str, int], stale_status: int = 200, files=EXPECTED) -> None:
		self.reads: Counter[str] = Counter()
		edge = self

		class Handler(BaseHTTPRequestHandler):
			# Send each tiny response in one write. Chromium may close a 404 as
			# soon as it sees the status, before a separate body write.
			wbufsize = -1

			def do_GET(self) -> None:
				name = self.path.lstrip("/").partition("?")[0] or "index.html"
				edge.reads[name] += 1
				stale = edge.reads[name] <= stale_reads.get(name, 0)
				body = b"old" if stale else files.get(name, b"")
				self.send_response(stale_status if stale else 200)
				types = {".js": "text/javascript", ".css": "text/css"}
				self.send_header("Content-Type", types.get(Path(name).suffix, "text/html"))
				self.send_header("Content-Length", str(len(body)))
				self.end_headers()
				self.wfile.write(body)

			def log_message(self, _format: str, *_args: object) -> None:
				return

		self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
		self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

	def __enter__(self) -> Edge:
		self.thread.start()
		return self

	def __exit__(self, *_args: object) -> None:
		self.server.shutdown()
		self.thread.join(timeout=5)
		self.server.server_close()

	def read_back(self, query: str) -> None:
		url = f"http://127.0.0.1:{self.server.server_port}/"
		with mock.patch.object(verify_browser, "READBACK_INTERVAL", 0.0):
			verify_browser.fetch_artifacts(url, EXPECTED, query)


class Readback(unittest.TestCase):
	def test_waits_for_an_asset_behind_the_marker(self) -> None:
		for status in (200, 404):
			with self.subTest(status=status), Edge({"index.html": 2}, status) as edge:
				edge.read_back("?klaw_deploy=new")
				self.assertEqual(edge.reads, {"deploy.json": 1, "index.html": 3, "site.js": 1})

	def test_fails_an_asset_that_never_updates(self) -> None:
		with Edge({"site.js": 1000}) as edge:
			with self.assertRaisesRegex(RuntimeError, "site.js.* differs from the artifact"):
				edge.read_back("?klaw_deploy=new")
			self.assertEqual(edge.reads["site.js"], verify_browser.READBACK_ATTEMPTS)

	def test_a_local_check_reads_once(self) -> None:
		with Edge({"index.html": 1}) as edge:
			with self.assertRaisesRegex(RuntimeError, "index.html differs from the artifact"):
				edge.read_back("")
			self.assertEqual(edge.reads["index.html"], 1)


class ChromiumReadback(unittest.TestCase):
	# The page, script and worker must all be fresh before the WASM request can happen.
	files = {
		"index.html": b'<link rel="stylesheet" href="style.css"><script type="module" src="site.js"></script>',
		"style.css": b"body {}",
		"site.js": b'new Worker("worker.js");',
		"worker.js": b'fetch("klaw_playground.wasm");',
		"klaw_playground.wasm": b"new module",
		"deploy.json": json.dumps({"version": "1.0.0"}).encode(),
	}

	@classmethod
	def setUpClass(cls):
		playwright = cls.enterClassContext(verify_browser.sync_playwright())
		cls.browser = cls.enterClassContext(playwright.chromium.launch(executable_path=shutil.which("chromium"), args=["--no-sandbox"]))

	def check(self, edge, query="?klaw_deploy=new", javascript=True):
		url = f"http://127.0.0.1:{edge.server.server_port}/"
		with (
			mock.patch.object(verify_browser, "READBACK_INTERVAL", 0.0),
			mock.patch.object(verify_browser, "playground_check") as playground,
			mock.patch.object(verify_browser, "layout_check"),
			mock.patch.object(verify_browser, "javascript_disabled_check") as fallback,
		):
			verify_browser.browser_check(self.browser, url, self.files, query, javascript=javascript)
			(playground if javascript else fallback).assert_called_once()

	def test_waits_for_a_consistent_page_including_worker_fetches(self):
		with Edge({"site.js": 1, "klaw_playground.wasm": 1}, files=self.files) as edge:
			self.check(edge)
			self.assertEqual(edge.reads["index.html"], 3)
			self.assertEqual(edge.reads["klaw_playground.wasm"], 2)

	def test_fallback_waits_for_a_missing_page(self):
		with Edge({"index.html": 1, "style.css": 1}, 404, self.files) as edge:
			self.check(edge, javascript=False)
			self.assertEqual(edge.reads["index.html"], 3)

	def test_a_fresh_broken_page_is_not_retried(self):
		with Edge({}, files=self.files) as edge, mock.patch.object(
			verify_browser, "javascript_disabled_check", side_effect=RuntimeError("missing fallback")
		):
			url = f"http://127.0.0.1:{edge.server.server_port}/"
			with self.assertRaisesRegex(RuntimeError, "missing fallback"):
				verify_browser.browser_check(self.browser, url, self.files, "?klaw_deploy=new", javascript=False)
			self.assertEqual(edge.reads["index.html"], 1)

	def test_stale_page_fails_once_locally_and_after_the_live_budget(self):
		for query, attempts in (("", 1), ("?klaw_deploy=new", verify_browser.READBACK_ATTEMPTS)):
			with self.subTest(query=query), Edge({"index.html": attempts}, files=self.files) as edge:
				with self.assertRaisesRegex(RuntimeError, "differs from"):
					self.check(edge, query)
				self.assertEqual(edge.reads["index.html"], attempts)


if __name__ == "__main__":
	unittest.main()
