"""Verify the staged site and its live browser behavior in headless Chromium.

The verifier intentionally uses Playwright from the repository's Nix development shell. It
serves the staged site itself for local checks, then uses the same checks against ``--url`` after
a deployment. Every browser request is kept on the page's origin so a model run cannot leak a
credential or silently depend on an external service.
"""

from __future__ import annotations

import argparse
import functools
import json
import re
import shutil
import subprocess
import sys
import threading
import urllib.error
import urllib.request
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Self
from urllib.parse import urljoin, urlparse

from playwright.sync_api import (
	BrowserContext,
	Page,
	Playwright,
	Route,
	TimeoutError,
	sync_playwright,
)

CREDENTIAL_HEADER = re.compile(r"^(?:authorization|proxy-authorization|cookie|x-(?:api-key|auth-token))$", re.IGNORECASE)
CREDENTIAL_VALUE = re.compile(r"(?:bearer\s+|basic\s+|api[_-]?key|auth(?:entication)?[_-]?token|password)", re.IGNORECASE)
from playwright.sync_api import (
	Error as PlaywrightError,
)

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SITE = ROOT / ".tmp/klaw-site"
ARTIFACTS = ("llms.txt", "SKILL.md", "llms-full.txt", "robots.txt", "sitemap.xml", "deploy.json")
MARKERS = {
	"llms.txt": ("# klaw", "https://klaw.kixel.me/SKILL.md"),
	"SKILL.md": ("name: klaw", "## Workflow"),
	"llms-full.txt": ("# Crate documentation", "# examples/"),
	"robots.txt": ("User-agent: *", "Sitemap: https://klaw.kixel.me/sitemap.xml"),
	"sitemap.xml": ("<urlset", "https://klaw.kixel.me/llms-full.txt"),
	"deploy.json": ('"commit"', '"version"'),
}
class QuietHandler(SimpleHTTPRequestHandler):
	"""An HTTP handler that keeps the verifier's output to its checks."""

	def log_message(self, _format: str, *_args: object) -> None:
		return


class SiteServer:
	def __init__(self, directory: Path) -> None:
		handler = functools.partial(QuietHandler, directory=str(directory))
		self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
		self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

	@property
	def url(self) -> str:
		return f"http://127.0.0.1:{self.server.server_port}/"

	def __enter__(self) -> Self:
		self.thread.start()
		return self

	def __exit__(self, *_args: object) -> None:
		self.server.shutdown()
		self.thread.join(timeout=5)
		self.server.server_close()


def fail(message: str) -> None:
	raise RuntimeError(message)


def read_staged(site: Path) -> dict[str, bytes]:
	if not site.is_dir():
		fail(f"missing staged site {site}; run `just site-check` first")
	files: dict[str, bytes] = {}
	for name in ARTIFACTS:
		path = site / name
		if not path.is_file():
			fail(f"missing staged artifact {path}")
		files[name] = path.read_bytes()
	for name, markers in MARKERS.items():
		text = files[name].decode("utf-8")
		for marker in markers:
			if marker not in text:
				fail(f"{name} is missing expected marker {marker!r}")
	try:
		metadata = json.loads(files["deploy.json"])
	except (UnicodeDecodeError, json.JSONDecodeError) as error:
		fail(f"deploy.json is not valid UTF-8 JSON: {error}")
	if not isinstance(metadata, dict) or not metadata.get("commit") or not metadata.get("version"):
		fail("deploy.json must contain non-empty commit and version fields")
	return files


def fetch(url: str) -> tuple[int, bytes]:
	request = urllib.request.Request(url, headers={"User-Agent": "klaw-site-browser-check"})
	try:
		with urllib.request.urlopen(request, timeout=10) as response:
			return response.status, response.read()
	except urllib.error.HTTPError as error:
		return error.code, error.read()
	except (urllib.error.URLError, TimeoutError) as error:
		fail(f"{url} could not be fetched: {error}")


def fetch_artifacts(base_url: str, expected: dict[str, bytes], *, wait_for_deploy: bool) -> None:
	"""Read every endpoint, refreshing the deployment marker before the other assets.

	Cloudflare can briefly serve an older edge object just after Wrangler returns. A changing
	query key gives each bounded readback attempt a fresh cache key without adding an unbounded
	retry or a fixed sleep to local checks.
	"""
	metadata = json.loads(expected["deploy.json"])
	attempts = 5 if wait_for_deploy else 1
	for attempt in range(1, attempts + 1):
		query = f"?klaw_deploy={metadata['commit']}&attempt={attempt}" if wait_for_deploy else ""
		url = urljoin(base_url, f"deploy.json{query}")
		status, body = fetch(url)
		if status == 200 and body == expected["deploy.json"]:
			break
		if attempt == attempts:
			if status != 200:
				fail(f"{url} returned HTTP {status}, expected 200")
			fail(f"{url} did not return the expected commit after {attempts} bounded readback attempts")
		# A single bounded wait gives a newly uploaded asset time to reach the edge. This is
		# intentionally only on the live deployment path, never in local checks.
		threading.Event().wait(5)
	for name, expected_bytes in expected.items():
		if name == "deploy.json":
			continue
		query = f"?klaw_deploy={metadata['commit']}" if wait_for_deploy else ""
		url = urljoin(base_url, f"{name}{query}")
		status, body = fetch(url)
		if status != 200:
			fail(f"{url} returned HTTP {status}, expected 200")
		if body != expected_bytes:
			fail(f"{url} differs from the artifact used for deployment")
	print(f"HTTP artifacts: {len(expected)} exact 200 responses")


def wait_for(page: Page, expression: str, description: str, timeout: float = 30_000) -> None:
	try:
		page.wait_for_function(expression, timeout=timeout)
	except TimeoutError as error:
		fail(f"timed out waiting for {description}: {error}")


def text(page: Page, selector: str) -> str:
	return page.locator(selector).inner_text()


def browser_check(playwright: Playwright, base_url: str) -> None:
	origin = urlparse(base_url)
	external: list[str] = []
	failed_requests: list[str] = []
	console_errors: list[str] = []
	page_errors: list[str] = []
	# The Nix shell puts Chromium on PATH. Let Playwright use its configured browser when a
	# developer has one, while keeping CI on the pinned Chromium package.
	try:
		chromium = shutil.which("chromium")
		if not chromium:
			fail("Chromium is not on PATH; enter the Nix development shell")
		browser = playwright.chromium.launch(
			headless=True,
			executable_path=chromium,
			args=["--disable-gpu", "--no-sandbox", "--disable-dev-shm-usage"],
		)
	except PlaywrightError as error:
		fail(f"could not launch Chromium: {error}")

	context: BrowserContext | None = None
	try:
		context = browser.new_context(viewport={"width": 1280, "height": 900})

		def route_request(route: Route) -> None:
			request = route.request
			parsed = urlparse(request.url)
			if parsed.scheme in ("http", "https") and (parsed.scheme, parsed.netloc) != (
				origin.scheme,
				origin.netloc,
			):
				external.append(request.url)
				# Abort it immediately so a future external request cannot affect the result.
				route.abort()
				return
			for name, value in request.all_headers().items():
				if CREDENTIAL_HEADER.fullmatch(name) or CREDENTIAL_VALUE.search(value):
					fail(f"credential-bearing request header on {request.url}: {name}")
			route.continue_()

		context.route("**/*", route_request)

		def new_page() -> Page:
			page = context.new_page()
			page.on("console", lambda message: console_errors.append(f"{message.type}: {message.text}") if message.type == "error" else None)
			page.on("pageerror", lambda error: page_errors.append(str(error)))
			page.on("requestfailed", lambda request: failed_requests.append(f"{request.url}: {request.failure}"))
			return page

		page = new_page()
		page.goto(urljoin(base_url, "index.html"), wait_until="load", timeout=30_000)
		wait_for(page, "() => !document.querySelector('.lab').hidden", "the live playground")
		wait_for(page, "() => document.querySelectorAll('.pills button').length > 0", "the model list")

		model_count = page.locator(".pills button").count()
		expected_model_count = page.locator("template[data-code]").count()
		if expected_model_count == 0 or model_count != expected_model_count:
			fail(f"expected all {expected_model_count} playground models, found {model_count}")
		if page.locator(".lab .pills button").count() != model_count:
			fail("the visible playground model list changed while loading")

		# Every model must expose a failing trace, then a passing witness, when the marked line
		# is toggled. This waits for the worker's response instead of sleeping on a fixed delay.
		for index in range(model_count):
			pill = page.locator(".pills button").nth(index)
			model_name = pill.inner_text()
			pill.click()
			wait_for(
				page,
				"() => !document.querySelector('.headline').textContent.includes('Checking')",
				f"the buggy {model_name} result",
			)
			buggy = text(page, ".headline")
			if "broken" not in buggy.lower() or page.locator(".proof .steps").count() == 0:
				fail(f"{model_name} did not render a buggy counterexample trace: {buggy!r}")

			page.locator(".variant button[data-variant='fixed']").click()
			wait_for(
				page,
				"() => document.querySelector('.headline').textContent.includes('Every rule holds')",
				f"the fixed {model_name} result",
			)
			if page.locator(".proof .witnesses").count() == 0 or page.locator(".proof .steps").count() == 0:
				fail(f"{model_name} did not render a fixed witness trace")

			# Switching back exercises the worker's request replacement and makes sure the buggy
			# trace remains available after a fixed witness was rendered.
			page.locator(".variant button[data-variant='buggy']").click()
			wait_for(
				page,
				"() => document.querySelector('.headline').textContent.toLowerCase().includes('broken')",
				f"the restored buggy {model_name} result",
			)

		# Force the app's real worker failure path. `failed()` terminates the worker and clears
		# it, then `connect()` must create a replacement and replay the pending model request.
		page.evaluate("() => { if (!worker) throw new Error('playground worker was not running'); worker.onerror({message: 'forced stop'}); connect(); }")
		wait_for(page, "() => document.querySelector('.headline').textContent.toLowerCase().includes('broken')", "the respawned worker")
		print(f"Chromium playground: all {model_count} models, buggy traces, fixed witnesses, worker stop/respawn")
	finally:
		if context is not None:
			context.close()
		browser.close()

	if external:
		fail(f"external browser requests were blocked: {external}")
	if failed_requests:
		fail(f"browser requests failed: {failed_requests}")
	if console_errors:
		fail(f"browser console errors: {console_errors}")
	if page_errors:
		fail(f"browser page errors: {page_errors}")


def javascript_disabled_check(playwright: Playwright, base_url: str) -> None:
	chromium = shutil.which("chromium")
	if not chromium:
		fail("Chromium is not on PATH; enter the Nix development shell")
	browser = playwright.chromium.launch(
		headless=True,
		executable_path=chromium,
		args=["--disable-gpu", "--no-sandbox", "--disable-dev-shm-usage"],
	)
	context = browser.new_context(java_script_enabled=False)
	try:
		page = context.new_page()
		page.goto(urljoin(base_url, "index.html"), wait_until="load", timeout=30_000)
		if not page.locator(".static").is_visible():
			fail("the JavaScript-disabled page did not render its static fallback")
		if "Can a canceled job still complete?" not in page.locator("body").inner_text():
			fail("the JavaScript-disabled page is missing the static model explanation")
		static = page.locator(".static")
		if static.locator(".code pre code .line").count() == 0:
			fail("the JavaScript-disabled page is missing the example code")
		if not static.locator(".run[data-run='broken'] .graph").is_visible():
			fail("the JavaScript-disabled page is missing the broken state graph")
		if static.locator(".run[data-run='broken'] .trace li").count() == 0:
			fail("the JavaScript-disabled page is missing the counterexample trace")
		if static.locator(".verdict").count() != 2 or any(not static.locator(".verdict").nth(index).is_visible() for index in range(2)):
			fail("the JavaScript-disabled page is missing a search verdict")
		if page.locator(".lab").is_visible():
			fail("the live playground should stay hidden with JavaScript disabled")
	finally:
		context.close()
		browser.close()
	print("JavaScript-disabled fallback: rendered")


def parse_args() -> argparse.Namespace:
	parser = argparse.ArgumentParser(description=__doc__)
	parser.add_argument("--site-dir", type=Path, default=DEFAULT_SITE, help="staged site to verify")
	parser.add_argument("--url", help="deployed site URL, instead of serving --site-dir locally")
	parser.add_argument("--commit", help="expected deployed commit in deploy.json")
	parser.add_argument("--version", help="expected deployed Cargo version in deploy.json")
	return parser.parse_args()


def main() -> int:
	args = parse_args()
	try:
		expected = read_staged(args.site_dir)
		metadata = json.loads(expected["deploy.json"])
		if not args.url and not args.commit:
			args.commit = subprocess.run(
				["git", "rev-parse", "HEAD"], cwd=ROOT, check=True, capture_output=True, text=True
			).stdout.strip()
		for name, expected_value in (("commit", args.commit), ("version", args.version)):
			if expected_value and metadata.get(name) != expected_value:
				fail(f"staged deploy.json {name} is {metadata.get(name)!r}, expected {expected_value!r}")
		with sync_playwright() as playwright:
			if args.url:
				base_url = args.url.rstrip("/") + "/"
				fetch_artifacts(base_url, expected, wait_for_deploy=True)
				browser_check(playwright, base_url)
				javascript_disabled_check(playwright, base_url)
			else:
				with SiteServer(args.site_dir) as server:
					base_url = server.url
					fetch_artifacts(base_url, expected, wait_for_deploy=False)
					browser_check(playwright, base_url)
					javascript_disabled_check(playwright, base_url)
		print("Site browser verification passed")
		return 0
	except RuntimeError as error:
		print(f"site-browser-check: {error}", file=sys.stderr)
		return 1


if __name__ == "__main__":
	sys.exit(main())
