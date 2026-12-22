#!/usr/bin/env python3
"""Run a Claude Code command with old ferros results masked out of its context.

    mask-proxy.py --keep N -- claude -p ...

Starts an HTTP proxy on a loopback port, points the command's ANTHROPIC_BASE_URL
at it, and forwards every request to the ANTHROPIC_BASE_URL this process was
given (default https://api.anthropic.com). In each /v1/messages request, the
content of every ferros tool result except the latest N is replaced by a short
note. Nothing else is changed, and neither requests nor headers are logged.

The transcript the command writes still holds the full results: read the effect
in max_context and the token counts, not in ferros_obs_bytes.
"""

import http.client
import http.server
import json
import os
import re
import subprocess
import sys
import threading
import urllib.parse

MASK = "[old ferros output removed to save context; run the command again if you need it]"
FERROS_BASH = re.compile(r"(^|[^A-Za-z0-9_./-])ferros([^A-Za-z0-9_-]|$)")
HOP_BY_HOP = {"connection", "keep-alive", "transfer-encoding", "te", "trailer", "upgrade", "host", "content-length"}


def is_ferros(block):
    if block.get("type") != "tool_use":
        return False
    name = block.get("name") or ""
    if name.startswith("mcp__ferros__"):
        return True
    return name == "Bash" and bool(FERROS_BASH.search((block.get("input") or {}).get("command") or ""))


def mask(body, keep):
    """Replace all but the latest `keep` ferros results in `body`; return how many."""
    blocks = [
        block
        for message in body.get("messages") or []
        if isinstance(message.get("content"), list)
        for block in message["content"]
        if isinstance(block, dict)
    ]
    ferros = {block.get("id") for block in blocks if is_ferros(block)}
    results = [b for b in blocks if b.get("type") == "tool_result" and b.get("tool_use_id") in ferros]
    old = results[: max(len(results) - keep, 0)]
    for block in old:
        block["content"] = MASK
    return len(old)


def handler(upstream, keep):
    class Proxy(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *_):
            pass

        def forward(self):
            data = self.rfile.read(int(self.headers.get("content-length") or 0))
            if self.command == "POST" and urllib.parse.urlsplit(self.path).path.endswith("/messages"):
                body = json.loads(data)
                if mask(body, keep):
                    data = json.dumps(body, ensure_ascii=False).encode()
            headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP_BY_HOP}
            headers["Content-Length"] = str(len(data))
            connect = http.client.HTTPSConnection if upstream.scheme == "https" else http.client.HTTPConnection
            connection = connect(upstream.netloc, timeout=600)
            try:
                try:
                    connection.request(self.command, upstream.path.rstrip("/") + self.path, data, headers)
                    reply = connection.getresponse()
                except OSError as error:
                    self.send_error(502, f"upstream: {error}")
                    return
                self.send_response(reply.status)
                for key, value in reply.getheaders():
                    if key.lower() not in HOP_BY_HOP:
                        self.send_header(key, value)
                self.send_header("Connection", "close")
                self.end_headers()
                while chunk := reply.read1(65536):
                    self.wfile.write(chunk)
                    self.wfile.flush()
            finally:
                self.close_connection = True
                connection.close()

        do_GET = do_POST = do_HEAD = forward

    return Proxy


def main():
    args = sys.argv[1:]
    if len(args) < 4 or args[0] != "--keep" or args[2] != "--":
        sys.exit("usage: mask-proxy.py --keep N -- COMMAND...")
    upstream = urllib.parse.urlsplit(os.environ.get("ANTHROPIC_BASE_URL") or "https://api.anthropic.com")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler(upstream, int(args[1])))
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = dict(os.environ, ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}")
    sys.exit(subprocess.run(args[3:], env=env, check=False).returncode)


if __name__ == "__main__":
    main()
