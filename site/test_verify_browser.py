"""Check that the live readback waits for every asset, and still fails one that never updates."""

from __future__ import annotations

import threading
import unittest
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock

import verify_browser

EXPECTED = {"deploy.json": b"new marker", "index.html": b"new page", "site.js": b"new script"}


class Edge:
	"""Serve each asset's old bytes, or a 404, for its first few reads, as an edge cache can."""

	def __init__(self, stale_reads: dict[str, int], stale_status: int = 200) -> None:
		self.reads: Counter[str] = Counter()
		edge = self

		class Handler(BaseHTTPRequestHandler):
			def do_GET(self) -> None:
				name = self.path.lstrip("/").partition("?")[0]
				edge.reads[name] += 1
				stale = edge.reads[name] <= stale_reads.get(name, 0)
				body = b"old" if stale else EXPECTED[name]
				self.send_response(stale_status if stale else 200)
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


if __name__ == "__main__":
	unittest.main()
