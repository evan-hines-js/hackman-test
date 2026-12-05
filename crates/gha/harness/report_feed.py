"""Publish the live qualification feed, or the retained run summaries while its generator is offline."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from urllib import error, request

from paired_load import BACKENDS, open_state
from load_wave import summary

FEEDS = {"waves": {"load": "stock", "libkrun-load": "libkrun"}, "fuzz": {"fuzz": "fuzz"}}
LIVE_HOST = {"waves": "load-waves", "fuzz": "fuzz-load-waves"}


def retained(kind, backend, directory):
    file = directory / ("waves.json" if kind == "waves" else "fuzz.json")
    saved = json.loads(file.read_text()) if file.exists() else {}
    phase = "Saved results · generator offline" if saved else "No saved results · generator offline"
    if kind == "fuzz":
        # This is the generator's public report schema, created before runs are submitted.
        return dict(saved, phase=phase, last_phase=saved.get("phase"))
    side = open_state(saved)[backend]
    wave = side.get("wave")
    return {"backend": backend, "phase": phase, "history": side.get("history", []),
            "current": summary(wave, file.stat().st_mtime) if wave else None}


def handler(kind, directory):
    routes = {"/conformance/" + name + ".json": backend for name, backend in FEEDS[kind].items()}

    class Feed(BaseHTTPRequestHandler):
        def do_GET(self):
            backend = routes.get(self.path)
            if backend is None:
                self.send_error(404)
                return
            try:
                with request.urlopen("http://" + LIVE_HOST[kind] + self.path, timeout=2) as live:
                    data = json.load(live)
            except (OSError, error.URLError, ValueError):
                try:
                    data = retained(kind, backend, directory)
                except (OSError, ValueError, KeyError):
                    self.send_error(503, "Could not read the saved run. Check the report volume and generator logs.")
                    return
            body = json.dumps(data).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

    return Feed


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), handler(os.environ["REPORT_KIND"], Path("/state"))).serve_forever()
