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
import sys
import threading
import urllib.error
import urllib.request
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Iterator, Self
from urllib.parse import urlencode, urljoin, urlparse

from metadata import FONT_ARTIFACTS, MEDIA_ARTIFACTS, deployment_commit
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
ARTIFACTS = (*MARKERS, "index.html", "style.css", *PLAYGROUND, *MEDIA_ARTIFACTS, *FONT_ARTIFACTS)
# How often, and how many seconds apart, a live readback looks for the new deployment.
READBACK_ATTEMPTS = 5
READBACK_INTERVAL = 5.0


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
		data = path.read_bytes()
		if not data:
			fail(f"empty staged artifact {path}")
		files[name] = data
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
		with error:
			return error.code, error.read()
	except (urllib.error.URLError, TimeoutError) as error:
		fail(f"{url} could not be fetched: {error}")


def readback_attempts(query: str) -> Iterator[int]:
	"""Only a live readback can see a deployment still propagating."""
	for attempt in range(1, (READBACK_ATTEMPTS if query else 1) + 1):
		if attempt > 1:
			threading.Event().wait(READBACK_INTERVAL)
		yield attempt


def mismatch(url: str, status: int, body: bytes, expected: bytes) -> str:
	if status != 200:
		return f"{url} returned HTTP {status}, expected 200"
	if body != expected:
		return f"{url} differs from the artifact used for deployment"
	return ""


def fetch_artifacts(base_url: str, expected: dict[str, bytes], query: str) -> None:
	"""Read every endpoint back, waiting for a live deployment to reach the edge.

	Cloudflare can briefly serve older objects just after Wrangler returns, and each asset turns
	over on its own: a fresh deploy.json says nothing about the page. So a live readback polls
	every artifact that is still stale, and passes only once each has matched. A local check
	reads once, where any difference is a defect.
	"""
	stale = dict.fromkeys(expected, "")
	for attempt in readback_attempts(query):
		for name in list(stale):
			url = urljoin(base_url, f"{name}{query}")
			if reason := mismatch(url, *fetch(url), expected[name]):
				stale[name] = reason
			else:
				del stale[name]
		if not stale:
			print(f"HTTP artifacts: {len(expected)} exact 200 responses")
			return
	fail(f"after {attempt} readback attempts: {'; '.join(stale.values())}")


def playground_check(page: Page) -> None:
	lab = page.locator("#how .lab")
	lab.wait_for()
	pills = lab.get_by_role("group", name="Model", exact=True).get_by_role("button")
	pills.first.wait_for()
	templates = page.locator("#how template[data-code]")
	ids = sorted(templates.evaluate_all("nodes => nodes.map(node => node.dataset.code)"))
	models = sorted(pills.evaluate_all("nodes => nodes.map(node => node.value)"))
	if not ids or models != ids:
		fail(f"expected playground models {ids}, found {models}")

	headline = lab.get_by_role("status")
	proof = lab.locator(".proof")
	fixed = lab.get_by_role("button", name="Fixed", exact=True)
	buggy = lab.get_by_role("button", name="Buggy", exact=True)

	def counterexample():
		headline.get_by_text("broken", exact=False).wait_for()
		proof.get_by_role("list", name="Shortest counterexample").wait_for()

	for pill in pills.all():
		pill.click()
		counterexample()
		fixed.click()
		headline.get_by_text("Every rule holds", exact=True).wait_for()
		proof.get_by_role("group", name="Verified reachable").wait_for()
		proof.get_by_role("list", name="Witness trace").wait_for()
		buggy.click()
		counterexample()

	# Inject the two cases the controls can't produce at the real worker's message
	# boundary. Leave the page and its module scope untouched.
	(worker,) = (worker for worker in page.workers if urlparse(worker.url).path.endswith("/worker.js"))
	worker.evaluate("""() => {
		const send = self.postMessage.bind(self);
		self.postMessage = data => {
			self.postMessage = send;
			data.trace.witnesses = [];
			send(data);
		};
	}""")
	fixed.click()
	headline.get_by_text("Every rule holds", exact=True).wait_for()
	if not proof.locator(".summary").is_visible() or proof.locator(".witnesses, .steps").count():
		fail("a passing result with no witnesses should show only its summary")

	# A malformed request must reach the Rust panic hook. A new worker must then
	# serve the next click, even though the trapped WASM instance cannot run again.
	worker.evaluate("""() => self.dispatchEvent(new MessageEvent("message", {data: "malformed"}))""")
	headline.get_by_text("The search failed.", exact=False).wait_for()
	if 'bad request "malformed"' not in headline.inner_text():
		fail(f"missing WASM panic detail: {headline.inner_text()!r}")
	with page.expect_worker():
		buggy.click()
	counterexample()
	print(f"Chromium playground: all {len(models)} models, buggy traces, fixed witnesses, WASM panic/respawn")


def layout_check(page: Page, version: str) -> None:
	"""Check the generated sections, and that no common width scrolls the page sideways."""
	if page.locator("#releases article").first.locator("h3").inner_text() != version:
		fail(f"the newest release shown is not {version}")
	benchmarks = page.locator("#benchmarks")
	fills = benchmarks.locator(".bars .fill").evaluate_all("fills => fills.map(fill => fill.getBoundingClientRect().width)")
	if not fills or min(fills) < 2 or not benchmarks.locator(".plot").is_visible():
		fail(f"a benchmark figure is not drawn: bar widths {fills}")
	benchmarks.get_by_text("Measurements", exact=True).click()
	if not benchmarks.get_by_role("group", name="Measurements").get_by_role("table").is_visible():
		fail("the benchmark measurements did not open")
	for width in (360, 390, 600, 768, 901, 1024, 1280, 1920):
		page.set_viewport_size({"width": width, "height": 900})
		over = page.locator("html").evaluate("root => root.scrollWidth - root.clientWidth")
		if over > 0:
			fail(f"the page is {over}px wider than a {width}px window")
	print("Layout: releases, benchmark figures and measurements, no sideways scroll")


def javascript_disabled_check(page: Page) -> None:
	static = page.locator("#how .static")
	if not static.is_visible():
		fail("the JavaScript-disabled page did not render its static fallback")
	if "Can a canceled job still complete?" not in static.inner_text():
		fail("the JavaScript-disabled page is missing the static model explanation")
	if static.locator(".code pre code .line").count() == 0:
		fail("the JavaScript-disabled page is missing the example code")
	if not static.locator(".run[data-run='broken'] .graph").is_visible():
		fail("the JavaScript-disabled page is missing the broken state graph")
	if static.locator(".run[data-run='broken'] .trace li").count() == 0:
		fail("the JavaScript-disabled page is missing the counterexample trace")
	if static.locator(".verdict").count() != 2 or any(not static.locator(".verdict").nth(index).is_visible() for index in range(2)):
		fail("the JavaScript-disabled page is missing a search verdict")
	if not page.locator("#benchmarks .bars").first.is_visible() or not page.locator("#releases article").first.is_visible():
		fail("the JavaScript-disabled page is missing the benchmarks or releases")
	if page.locator("#how .lab").is_visible():
		fail("the live playground should stay hidden with JavaScript disabled")
	print("JavaScript-disabled fallback: rendered")


def browser_check(browser: Browser, base_url: str, expected: dict[str, bytes], query: str, *, javascript: bool) -> None:
	"""A live retry needs one complete, fresh navigation, including the worker's own fetch."""
	for attempt in readback_attempts(query):
		stale = browser_attempt(browser, base_url, expected, query, javascript=javascript)
		if not stale:
			return
	fail(f"after {attempt} Chromium readback attempts: {'; '.join(stale)}")


def browser_attempt(browser: Browser, base_url: str, expected: dict[str, bytes], query: str, *, javascript: bool) -> list[str]:
	origin = urlparse(base_url)
	errors: list[str] = []
	blocked: list[str] = []
	stale: list[str] = []
	# The edge may serve Chromium different bytes than the direct HTTP readback.
	required = {base_url + query: expected["index.html"], urljoin(base_url, "style.css") + query: expected["style.css"]}
	if javascript:
		required.update({urljoin(base_url, name) + query: expected[name] for name in PLAYGROUND})
	missing = set(required)

	# Reading a body inside a response callback can yield to other Playwright events,
	# even returning control to goto() before the comparison has finished.
	responses: list[Response] = []

	def record_response(response: Response) -> None:
		if response.url in required:
			responses.append(response)
		elif response.status >= 400:
			errors.append(f"{response.url}: HTTP {response.status}")

	def check_responses() -> None:
		while responses:
			response = responses.pop()
			body = response.body() if response.status == 200 else b""
			if reason := mismatch(response.url, response.status, body, required[response.url]):
				stale.append(reason)
			missing.discard(response.url)

	def route_request(route: Route) -> None:
		request = route.request
		parsed = urlparse(request.url)
		if parsed.scheme in ("http", "https") and (parsed.scheme, parsed.netloc) != (origin.scheme, origin.netloc):
			blocked.append(f"blocked external browser request: {request.url}")
			route.abort()
			return
		for name, value in request.all_headers().items():
			if CREDENTIAL_HEADER.fullmatch(name) or CREDENTIAL_VALUE.search(value):
				blocked.append(f"credential-bearing request header on {request.url}: {name}")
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
		context.on("response", record_response)
		try:
			page.goto(base_url + query, wait_until="load", timeout=30_000)
			check_responses()
			# The worker and its WASM fetch may finish after the page's load event.
			while missing and not (stale or errors or blocked):
				try:
					context.wait_for_event("response", predicate=lambda response: response.url in missing)
				except PlaywrightTimeoutError:
					fail(f"Chromium did not load the expected deployment URLs: {sorted(missing)}")
				check_responses()
			if not (stale or errors or blocked):
				if javascript:
					playground_check(page)
					layout_check(page, json.loads(expected["deploy.json"])["version"])
				else:
					javascript_disabled_check(page)
				check_responses()  # Including the respawned worker.
		except (RuntimeError, PlaywrightError):
			check_responses()
			if not stale:
				raise
	if blocked:
		fail(f"browser request blocked: {blocked}")
	if stale:
		return stale
	if errors:
		fail(f"browser errors: {errors}")
	return []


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
		if not args.commit:
			args.commit = deployment_commit(local=not args.url)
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
