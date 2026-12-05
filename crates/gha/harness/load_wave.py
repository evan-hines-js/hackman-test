"""Drive persistent, shuffled waves against Hacksman and expose aggregate observations."""
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import random
import threading
import time
from urllib import error, parse, request
from uuid import uuid4

from conformance import HTTP, match

PAUSE = 15
COPIES = (10, 15, 20)
CLIENTS = 8
CONTROL_CASES = {"expect_registration_rejected", "cancel_after", "kill_runner_after",
                 "restart_scheduler_after", "expect_unauthorized_wire", "cross_tenant"}
ROOT = Path("/config")
STATE = Path("/state/waves.json")
SUITE = Path("/qualification/status.json")
BACKEND = os.getenv("BROKKR_LOAD_BACKEND", "stock")
ENDPOINT = "/conformance/load.json" if BACKEND == "stock" else "/conformance/libkrun-load.json"
PUBLIC = {"phase": "Starting", "backend": BACKEND}
ORIGIN = "http://brokkr/api/orgs/octo"
HEADER = Path("/auth/authorization")


def qualified(cases, specs):
    return (len(cases) == len(specs) and {c["name"] for c in cases} == set(specs)
            and all(c["state"] == "Passed" for c in cases))


def new_wave(number, specs, git):
    copies = COPIES[(number - 1) % len(COPIES)]
    names = [name for name, spec in specs.items() if CONTROL_CASES.isdisjoint(spec)]
    order = names * copies
    random.Random(f"brokkr-wave-v1/{number}").shuffle(order)
    return {"number": number, "key": uuid4().hex, "copies": copies, "fixtures": len(names),
            "started": time.time(), "git": git, "items": [{"name": name} for name in order],
            "retries": 0, "throttled": 0, "peak_backlog": 0}


def summary(w, observed_at=None):
    end = w.get("ended") or (time.time() if observed_at is None else observed_at)
    elapsed = max(.001, end - w["started"])
    rows = w["items"]
    admitted = [r for r in rows if "id" in r]
    finished = [r for r in admitted if "done" in r]
    latencies = sorted(r["ms"] for r in admitted)
    last = max((r["accepted"] for r in admitted), default=w["started"])
    jobs = sum(r["jobs"] for r in finished)
    failed = [r for r in finished if not r["ok"]]
    return {"paired": w.get("paired", False), "number": w["number"], "copies": w["copies"], "fixtures": w["fixtures"],
            "planned": len(rows), "accepted": len(admitted), "finished": len(finished),
            "rejected": sum("rejected" in r for r in rows), "unexpected": len(failed),
            "samples": [{"case": r["name"], "run": r["id"]} for r in failed[:3]],
            "backlog": len(admitted)-len(finished), "peak_backlog": w["peak_backlog"],
            "jobs": jobs, "jobs_s": jobs/elapsed, "runs_s": len(finished)/elapsed,
            "accepted_s": len(admitted)/max(.001, last-w["started"]),
            "p95_ms": latencies[math.ceil(.95*len(latencies))-1] if latencies else None,
            "elapsed": round(elapsed), "retry_count": w["retries"], "throttled": w["throttled"],
            "retry_causes": w.get("retry_causes", {}),
            "started": w["started"], "ended": w.get("ended")}


def save(state):
    tmp = STATE.with_suffix(".tmp")
    with tmp.open("w") as out:
        json.dump(state, out, separators=(",", ":"))
        out.flush()
        os.fsync(out.fileno())
    tmp.replace(STATE)


def call(path, *, data=None, headers=None):
    h = {"Authorization": HEADER.read_text().strip(), **(headers or {})}
    payload = None
    if data is not None:
        payload = json.dumps(data).encode()
        h["Content-Type"] = "application/json"
    req = request.Request(ORIGIN + path, data=payload, headers=h)
    with HTTP.open(req, timeout=30) as response:
        return json.load(response)


def load_workflow(name):
    # Each backend benchmarks identical action code without resolving moving refs for every copy.
    pins = {"actions/checkout@v4": "actions/checkout@11d5960a326750d5838078e36cf38b85af677262",
            "actions/hello-world-javascript-action@main": "actions/hello-world-javascript-action@79ac0da13ee392da3fdd151813d5ce4658cb7e27"}
    source = (ROOT / (name + ".yaml")).read_text()
    for ref, pinned in pins.items():
        source = source.replace("uses: " + ref + "\n", "uses: " + pinned + "\n")
    return source


def submit(w, i, specs):
    item = w["items"][i]
    name = item["name"]
    spec = specs[name]
    event = dict(spec["event"])
    if spec.get("needs_git_repo"):
        event.update(server_url=w["git"]["BROKKR_TEST_GIT_ORIGIN"], sha=w["git"]["BROKKR_TEST_GIT_SHA"])
    if "variables" in spec or "secrets" in spec:
        event["repo"] = "octo/load-fixtures"
    pool = "load-docker" if spec.get("needs_docker") else "load-general"
    if w.get("backend", BACKEND) == "libkrun":
        pool = "libkrun-" + pool
    start = time.monotonic()
    run = call("/runs", data={"workflow": load_workflow(name), "event": event},
               headers={"Idempotency-Key": f"load/{w['key']}/{i}", "X-Brokkr-Runner-Pool": pool})
    return {"id": run["run_id"], "accepted": time.time(), "ms": round((time.monotonic()-start)*1000)}


def completed(w):
    outstanding = {r["id"]: i for i, r in enumerate(w["items"]) if "id" in r and "done" not in r}
    cursor = ""
    found = []
    while outstanding:
        page = call("/runs?limit=100" + ("&before=" + parse.quote(cursor) if cursor else ""))
        for row in page["runs"]:
            i = outstanding.pop(row["id"], None)
            if i is not None and row["status"] == "completed":
                found.append(i)
        cursor = page.get("next")
        if not cursor or not page["runs"] or page["runs"][-1]["submitted_ms"]/1000 < w["started"]-60:
            break
    return found


def check(w, i, specs):
    r = w["items"][i]
    data = call("/runs/" + r["id"])
    if data["status"] != "completed":
        return {}
    try:
        match(data, specs[r["name"]]["expect"])
        passed = True
    except AssertionError:
        passed = False
    return {"done": time.time(), "jobs": len(data["jobs"]), "ok": passed}


def record_retry(w, operation, exc):
    code = exc.code if isinstance(exc, error.HTTPError) else type(exc).__name__
    label = f"{operation} {code}"
    causes = w.setdefault("retry_causes", {})
    causes[label] = causes.get(label, 0) + 1
    w["retries"] += 1
    w["throttled"] += code == 429


def batch(executor, state, indices, action, specs):
    w = state["wave"]
    futures = [(i, executor.submit(action, w, i, specs)) for i in indices]
    retry = False
    for i, future in futures:
        try:
            w["items"][i].update(future.result())
        except error.HTTPError as exc:
            if action is submit and exc.code in (400, 413, 422):
                w["items"][i]["rejected"] = exc.code
            else:
                record_retry(w, action.__name__, exc)
                retry = True
        except (OSError, ValueError) as exc:
            record_retry(w, action.__name__, exc)
            retry = True
    return retry


def display(state, phase, **extra):
    global PUBLIC
    w = state.get("wave")
    PUBLIC = {"backend": BACKEND, "phase": phase, "updated": time.time(), "current": summary(w) if w else None,
              "history": state["history"], "gap": PAUSE, **extra}


def drive():
    specs = json.loads((ROOT/"expected.json").read_text())
    state = json.loads(STATE.read_text()) if STATE.exists() else {"history": [], "wave": None}
    next_scan = 0
    backoff = 1
    with ThreadPoolExecutor(max_workers=CLIENTS) as executor:
        while True:
            w = state.get("wave")
            if w is None or "ended" in w:
                if w and time.time() < w["ended"] + PAUSE:
                    display(state, "Between waves", next_at=w["ended"]+PAUSE)
                    time.sleep(1)
                    continue
                if not SUITE.exists() or not qualified(json.loads(SUITE.read_text())["cases"], specs):
                    display(state, "Waiting for conformance")
                    time.sleep(3)
                    continue
                state["wave"] = w = new_wave(w["number"]+1 if w else 1, specs, json.loads((ROOT/"git.json").read_text()))
                save(state)  # Persist idempotency keys before sending any requests.
                next_scan = 0
            pending = [i for i,r in enumerate(w["items"]) if "id" not in r and "rejected" not in r]
            display(state, "Submitting" if pending else "Draining")
            retry = batch(executor, state, pending[:CLIENTS], submit, specs) if pending else False
            if time.monotonic() >= next_scan:
                try:
                    terminal = completed(w)
                    for start in range(0, len(terminal), CLIENTS):
                        retry |= batch(executor, state, terminal[start:start+CLIENTS], check, specs)
                except (OSError, ValueError) as exc:
                    record_retry(w, "history", exc)
                    retry = True
                next_scan = time.monotonic()+6
            stats = summary(w)
            w["peak_backlog"] = max(w["peak_backlog"], stats["backlog"])
            if stats["finished"]+stats["rejected"] == stats["planned"]:
                w["ended"] = time.time()
                state["history"] = (state["history"] + [summary(w)])[-12:]
                print(f"Wave {w['number']} drained, {stats['jobs']} jobs, {stats['unexpected']} mismatches", flush=True)
            save(state)
            display(state, "Between waves" if "ended" in w else ("Submitting" if pending else "Draining"))
            if retry:
                time.sleep(backoff)
                backoff = min(30, backoff*2)
            else:
                backoff = 1
                if not pending:
                    time.sleep(2)


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        snapshots = {ENDPOINT: PUBLIC}
        if os.getenv("BROKKR_PAIRED_LOAD") == "1":
            from paired_load import STATUS
            snapshots = {"/conformance/load.json": STATUS["stock"], "/conformance/libkrun-load.json": STATUS["libkrun"]}
        if self.path not in snapshots:
            self.send_error(404)
            return
        body = json.dumps(snapshots[self.path]).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


if __name__ == "__main__":
    http = ThreadingHTTPServer(("", 8080), Handler)
    threading.Thread(target=http.serve_forever, daemon=True).start()
    if os.getenv("BROKKR_PAIRED_LOAD") == "1":
        import sys
        sys.modules["load_wave"] = sys.modules[__name__]
        from paired_load import drive as drive_paired
        drive_paired()
    else:
        drive()
