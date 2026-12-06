"""Serve an on-demand comparison of the complete stock and playlet suites."""
import json
import os
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

from lab_report import write_report

HERE = Path(__file__).absolute().parent
CASES = sorted(json.loads((HERE / "expected.json").read_text()))
POOLS = ("stock", "playlet")


class Comparison:
    def __init__(self, directory):
        self.directory = directory
        self.record = directory / ("latest-" + "-".join(POOLS) + ".json")
        self.lock = threading.Lock()
        self.directory.mkdir(parents=True, exist_ok=True)
        if self.record.exists():
            state = self.read()
            if state["status"] == "Running":
                self.finish(state, "Interrupted", "The suite controller restarted.")

    def read(self):
        if self.record.exists():
            return json.loads(self.record.read_text())
        return {"status": "Ready"}

    def snapshot(self):
        with self.lock:
            state = self.read()
            pools = {}
            if "id" in state:
                for pool in POOLS:
                    report = self.directory / state["id"] / (pool + ".json")
                    if report.exists():
                        pools[pool] = json.loads(report.read_text())
            return {**state, "inventory": CASES, "pools": pools}

    def start(self):
        with self.lock:
            if self.read()["status"] == "Running":
                return
            batch = uuid4().hex
            target = self.directory / batch
            target.mkdir()
            state = {"id": batch, "status": "Running", "started": time.time()}
            write_report(self.record, state)
            threading.Thread(target=self.execute, args=(state, target), daemon=True).start()

    def finish(self, state, status, message):
        write_report(self.record, {**state, "status": status, "finished": time.time(), "message": message})

    def execute(self, state, target):
        status, message = "Interrupted", "Suite setup or execution was interrupted. Check the qualification controller logs."
        try:
            env = {**os.environ, "BROKKR_REPORT_DIR": str(target), "BROKKR_BATCH": state["id"]}
            orgs = json.loads(Path(env["BROKKR_CONFIG"]).read_text())["organizations"]
            env.update(BROKKR_ADMIN_TOKEN=orgs["octo"]["admin_token"],
                       BROKKR_SECOND_ADMIN_TOKEN=orgs["acme"]["admin_token"])
            result = subprocess.run([sys.executable, "-Bu", str(HERE / "conformance.py"), "--backend", "both"], env=env)
            results = []
            for pool in POOLS:
                report = json.loads((target / (pool + ".json")).read_text())
                rows = report["cases"]
                if (report["backend"] != pool or sorted(row["name"] for row in rows) != CASES
                        or any(row.get("batch") != state["id"] or row["state"] not in ("Passed", "Failed") for row in rows)):
                    return
                results.extend(row["state"] for row in rows)
            if results:
                status = "Passed" if result.returncode == 0 and all(state == "Passed" for state in results) else "Failed"
                message = ""
        except (OSError, ValueError, KeyError) as exc:
            print("Suite setup failed:", type(exc).__name__, file=sys.stderr, flush=True)
        finally:
            with self.lock:
                self.finish(state, status, message)


class Handler(BaseHTTPRequestHandler):
    def reply(self, code, value):
        body = json.dumps(value).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/ci/qualification":
            self.reply(200, self.server.comparison.snapshot())
        else:
            self.send_error(404)

    def do_POST(self):
        if self.path != "/ci/qualification":
            return self.send_error(404)
        if self.headers.get_content_type() != "application/json":
            return self.send_error(415)
        if self.headers.get("Content-Length") != "2" or self.rfile.read(2) != b"{}":
            return self.send_error(400)
        self.server.comparison.start()
        self.reply(202, self.server.comparison.snapshot())


if __name__ == "__main__":
    server = ThreadingHTTPServer(("", 8080), Handler)
    server.comparison = Comparison(Path(os.environ["QUALIFICATION_STATE"]))
    server.serve_forever()
