#!/usr/bin/env python3
"""Serves a web build on localhost with the two headers that make the page cross-origin
isolated, which the shared-memory build (build.sh --threads) needs for its wasm memory.
(A build without --threads runs from any static server.)

    crates/mdaw-web/serve.py [PORT] [DIR]      # default: 8000 target/web
"""
import functools
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer


class Handler(SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        # A rebuilt page must not pair a cached app.js with a new wasm.
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def log_message(self, *args):
        pass


port = int(sys.argv[1]) if len(sys.argv) > 1 else 8000
root = sys.argv[2] if len(sys.argv) > 2 else "target/web"
print(f"http://localhost:{port}  ({root})")
ThreadingHTTPServer(("127.0.0.1", port), functools.partial(Handler, directory=root)).serve_forever()
