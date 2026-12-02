#!/usr/bin/env python3
"""Serves a web build like serve.py, plus a probe: a script injected into index.html reports
what the browser supports and how far the page gets to POST /__log (one JSON line each).

    probe.py PORT DIR LOGFILE
"""
import functools
import os
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
PORT, ROOT, LOG = int(sys.argv[1]), sys.argv[2], sys.argv[3]

INIT = "    initSync({ module, memory });"
INIT_PROBED = (
    "    try { initSync({ module, memory }); this.port.postMessage({ __probe: 'initSync ok' }); }"
    " catch (e) { this.port.postMessage({ __probe: 'initSync FAILED: ' + (e && e.stack || e) }); throw e; }"
)
PROCESS = "  process(inputs, outputs) {"
PROCESS_PROBED = (
    PROCESS
    + " if (!this.__n) { this.__n = 1; this.port.postMessage({ __probe: 'first process: ' + outputs[0][0].length + ' frames, ' + inputs[0].length + ' input channels' }); }"
)


class Handler(SimpleHTTPRequestHandler):
    def end_headers(self):
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Cache-Control", "no-store")
        super().end_headers()

    def log_message(self, *args):
        pass

    def send_text(self, body, kind):
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path in ("/", "/index.html"):
            html = open(os.path.join(ROOT, "index.html")).read()
            html = html.replace("<title>", "<script src=\"/__probe.js\"></script><title>", 1)
            assert "__probe.js" in html
            return self.send_text(html, "text/html; charset=utf-8")
        if path == "/__probe.js":
            return self.send_text(open(os.path.join(HERE, "probe.js")).read(), "text/javascript")
        if path == "/engine-worklet.js":
            js = open(os.path.join(ROOT, "engine-worklet.js")).read()
            assert INIT in js and PROCESS in js
            js = js.replace(INIT, INIT_PROBED).replace(PROCESS, PROCESS_PROBED)
            return self.send_text(js, "text/javascript")
        return super().do_GET()

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        with open(LOG, "ab") as f:
            f.write(body + b"\n")
        self.send_response(204)
        self.end_headers()


ThreadingHTTPServer(("127.0.0.1", PORT), functools.partial(Handler, directory=ROOT)).serve_forever()
