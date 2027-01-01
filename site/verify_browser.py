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
from urllib.parse import urlencode, urljoin, urlparse

from playwright.sync_api import (
	Browser,
	Error as PlaywrightError,
	Page,
	Response,
	Route,
	TimeoutError as PlaywrightTimeoutError,
	sync_playwright,
)

CREDENTIAL_HEADER = re.compile(r"^(?:authorization|proxy-authorization|cookie|x-(?:api-key|auth-token))$", re.IGNORECASE)
CREDENTIAL_VALUE = re.compile(r"(?:bearer\s+|basic\s+|api[_-]?key|auth(?:entication)?[_-]?token|password)", re.IGNORECASE)

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SITE = ROOT / ".tmp/klaw-site"
MARKERS = {
	"llms.txt": ("# klaw", "https://klaw.kixel.me/SKILL.md"),
	"SKILL.md": ("name: klaw", "## Workflow"),
	"llms-full.txt": ("# Crate documentation", "# examples/"),
	"robots.txt": ("User-agent: *", "Sitemap: https://klaw.kixel.me/sitemap.xml"),
	"sitemap.xml": ("<urlset", "https://klaw.kixel.me/llms-full.txt"),
	"deploy.json": ('"commit"', '"version"'),
}
PLAYGROUND = ("site.js", "worker.js", "klaw_playground.wasm")
ARTIFACTS = (*MARKERS, "index.html", *PLAYGROUND)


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


def fetch_artifacts(base_url: str, expected: dict[str, bytes], query: str) -> None:
	"""Read every endpoint, refreshing the deployment marker before the other assets.

	Cloudflare can briefly serve an older edge object just after Wrangler returns. A changing
	query key gives each bounded readback attempt a fresh cache key without adding an unbounded
	retry or a fixed sleep to local checks.
	"""
	attempts = 5 if query else 1
	for attempt in range(1, attempts + 1):
		attempt_query = f"{query}&attempt={attempt}" if query else ""
		url = urljoin(base_url, f"deploy.json{attempt_query}")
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
	except PlaywrightTimeoutError as error:
		fail(f"timed out waiting for {description}: {error}")


def text(page: Page, selector: str) -> str:
	return page.locator(selector).inner_text()


def playground_check(page: Page) -> None:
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

	# A model with no reachability goals still has a verdict, but no trace to pick.
	page.evaluate("() => render({outcome: 'passed', stats: {distinct: 1}, witnesses: []}, model.unit)")
	if not page.locator(".proof .summary").is_visible() or page.locator(".proof .witnesses, .proof .steps").count():
		fail("a passing result with no witnesses should show only its summary")

	# Only the Rust panic hook supplies the bad request detail. A generic WASM trap
	# or the previous result must not count as successful recovery.
	page.evaluate("() => worker.postMessage('malformed')")
	wait_for(page, "() => worker === null && headline.textContent.includes('The search failed.')", "worker failure")
	if 'bad request "malformed"' not in text(page, ".headline"):
		fail(f"missing WASM panic detail: {text(page, '.headline')!r}")
	page.locator(".variant button[data-variant='buggy']").click()
	wait_for(page, "() => headline.textContent.includes('broken') && proof.querySelector('.steps') !== null", "the respawned worker")
	print(f"Chromium playground: all {model_count} models, buggy traces, fixed witnesses, WASM panic/respawn")


def layout_check(page: Page, version: str) -> None:
	"""Check the generated sections, and that no common width scrolls the page sideways."""
	if text(page, ".releases article:first-child h3") != version:
		fail(f"the newest release shown is not {version}")
	fills = page.locator(".bars .fill").evaluate_all("fills => fills.map(fill => fill.getBoundingClientRect().width)")
	if not fills or min(fills) < 2 or not page.locator(".plot").is_visible():
		fail(f"a benchmark figure is not drawn: bar widths {fills}")
	page.locator("details > summary").click()
	if not page.locator("details table").is_visible():
		fail("the benchmark measurements did not open")
	for width in (360, 390, 600, 768, 901, 1024, 1280, 1920):
		page.set_viewport_size({"width": width, "height": 900})
		over = page.evaluate("() => document.documentElement.scrollWidth - document.documentElement.clientWidth")
		if over > 0:
			fail(f"the page is {over}px wider than a {width}px window")
	print("Layout: releases, benchmark figures and measurements, no sideways scroll")


def javascript_disabled_check(page: Page) -> None:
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
	if not page.locator(".bars").first.is_visible() or not page.locator(".releases article").first.is_visible():
		fail("the JavaScript-disabled page is missing the benchmarks or releases")
	if page.locator(".lab").is_visible():
		fail("the live playground should stay hidden with JavaScript disabled")
	print("JavaScript-disabled fallback: rendered")


def browser_check(browser: Browser, base_url: str, expected: dict[str, bytes], query: str, *, javascript: bool) -> None:
	origin = urlparse(base_url)
	errors: list[str] = []
	# The edge may serve Chromium different bytes than the direct HTTP readback.
	required = {base_url + query: expected["index.html"]}
	if javascript:
		required.update({urljoin(base_url, name) + query: expected[name] for name in PLAYGROUND})
	missing = set(required)

	def check_response(response: Response) -> None:
		if response.status >= 400:
			errors.append(f"{response.url}: HTTP {response.status}")
		elif response.url in required:
			if response.status != 200 or response.body() != required[response.url]:
				errors.append(f"{response.url} differs from the staged artifact")
			missing.discard(response.url)

	def route_request(route: Route) -> None:
		request = route.request
		parsed = urlparse(request.url)
		if parsed.scheme in ("http", "https") and (parsed.scheme, parsed.netloc) != (origin.scheme, origin.netloc):
			errors.append(f"blocked external browser request: {request.url}")
			route.abort()
			return
		for name, value in request.all_headers().items():
			if CREDENTIAL_HEADER.fullmatch(name) or CREDENTIAL_VALUE.search(value):
				errors.append(f"credential-bearing request header on {request.url}: {name}")
				route.abort()
				return
		# Relative URLs, including the worker's WASM fetch, do not inherit the page query.
		if query and not request.is_navigation_request() and parsed.scheme in ("http", "https"):
			params = "&".join(filter(None, (parsed.query, query[1:])))
			route.continue_(url=parsed._replace(query=params).geturl())
		else:
			route.continue_()

	with browser.new_context(java_script_enabled=javascript, viewport={"width": 1280, "height": 900}) as context:
		context.route("**/*", route_request)
		page = context.new_page()
		page.on("console", lambda message: errors.append(f"console: {message.text}") if message.type == "error" else None)
		page.on("pageerror", lambda error: errors.append(f"page: {error}"))
		page.on("requestfailed", lambda request: errors.append(f"{request.url}: {request.failure}"))
		context.on("response", check_response)
		page.goto(base_url + query, wait_until="load", timeout=30_000)
		if errors:
			fail(f"browser load failed: {errors}")
		if javascript:
			playground_check(page)
			layout_check(page, json.loads(expected["deploy.json"])["version"])
		else:
			javascript_disabled_check(page)
	if errors:
		fail(f"browser errors: {errors}")
	if missing:
		fail(f"Chromium did not load the expected deployment URLs: {sorted(missing)}")


def verify(base_url: str, expected: dict[str, bytes], query: str) -> None:
	fetch_artifacts(base_url, expected, query)
	chromium = shutil.which("chromium")
	if not chromium:
		fail("Chromium is not on PATH; enter the Nix development shell")
	with sync_playwright() as playwright, playwright.chromium.launch(
		headless=True,
		executable_path=chromium,
		args=["--disable-gpu", "--no-sandbox", "--disable-dev-shm-usage"],
	) as browser:
		browser_check(browser, base_url, expected, query, javascript=True)
		browser_check(browser, base_url, expected, query, javascript=False)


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
		if args.url:
			query = "?" + urlencode({"klaw_deploy": metadata["commit"]})
			verify(args.url.rstrip("/") + "/", expected, query)
		else:
			with SiteServer(args.site_dir) as server:
				verify(server.url, expected, "")
		print("Site browser verification passed")
		return 0
	except (RuntimeError, PlaywrightError) as error:
		print(f"site-browser-check: {error}", file=sys.stderr)
		return 1


if __name__ == "__main__":
	sys.exit(main())
