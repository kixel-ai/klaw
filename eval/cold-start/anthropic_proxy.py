#!/usr/bin/env python3
"""Forward Claude API calls without exposing the provider credential to the agent."""

import http.client
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


UPSTREAM = "api.anthropic.com"
SECRET = os.environ.get("ANTHROPIC_API_KEY")


class Proxy(BaseHTTPRequestHandler):
	protocol_version = "HTTP/1.1"

	def do_POST(self):
		length = int(self.headers.get("Content-Length", "0"))
		body = self.rfile.read(length)
		headers = {
			name: value
			for name, value in self.headers.items()
			if name.lower() not in {"connection", "content-length", "host", "transfer-encoding", "x-api-key"}
		}
		headers["Host"] = UPSTREAM
		headers["x-api-key"] = SECRET
		headers["Accept-Encoding"] = "identity"
		try:
			connection = http.client.HTTPSConnection(UPSTREAM, timeout=120)
			connection.request("POST", self.path, body=body, headers=headers)
			response = connection.getresponse()
			payload = response.read()
			status, reason = response.status, response.reason
			response_headers = response.getheaders()
			connection.close()
		except OSError as error:
			self.send_error(502, str(error))
			return
		self.send_response(status, reason)
		for name, value in response_headers:
			if name.lower() in {"connection", "content-length", "transfer-encoding"}:
				continue
			self.send_header(name, value)
		self.send_header("Content-Length", str(len(payload)))
		self.send_header("Connection", "close")
		self.end_headers()
		self.wfile.write(payload)
		self.close_connection = True

	def log_message(self, _format, *_args):
		return


def main():
	if not SECRET:
		raise SystemExit("ANTHROPIC_API_KEY is required")
	port = int(os.environ.get("KLAW_PROXY_PORT", "0"))
	server = ThreadingHTTPServer(("127.0.0.1", port), Proxy)
	print(f"ready http://127.0.0.1:{server.server_port}", flush=True)
	try:
		server.serve_forever()
	finally:
		server.server_close()


if __name__ == "__main__":
	main()
