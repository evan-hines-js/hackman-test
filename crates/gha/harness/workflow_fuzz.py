"""Generate, replay and compare bounded Actions workflows on both Hacksman runners."""
import argparse
import hashlib
import json
import os
import random
import re
import subprocess
import time
from copy import deepcopy
from pathlib import Path
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from uuid import uuid4

from load_wave import call, qualified

POOLS = {"stock": "load-general", "libkrun": "libkrun-load-general"}
STATE = Path("/state/fuzz.json")
ROOT = Path("/config")
GATES = {key: Path("/qualification", key, "status.json") for key in POOLS}
EVENT = {"repo": "octo/workflow-fuzz", "actor": "brokkr", "name": "push",
         "ref": "refs/heads/main", "sha": "0" * 40}
MARKER = re.compile(r"^\ufeff?(?:\d{4}-\d{2}-\d{2}T[\d:.]+Z )?BROKKR_FUZZ ([^\r\n]*)$", re.MULTILINE)


def workflow(seed, emit=None):
    rng = random.Random(seed)
    jobs = {}
    for i in range(rng.randint(1, 4)):
        key = f"job{i}"
        token = f"v{rng.getrandbits(24):06x}"
        steps = [
            {"name": "Produce", "id": "emit", "run": 'echo "token=$TOKEN" >> "$GITHUB_OUTPUT"'},
            {"name": "Read output", "run": 'echo "BROKKR_FUZZ output=${{ steps.emit.outputs.token }}"'},
        ]
        job = {"runs-on": "self-hosted", "env": {"TOKEN": token}, "steps": steps,
               "outputs": {"token": "${{ steps.emit.outputs.token }}"}}
        jobs[key] = job
        if i and rng.choice([True, False]):
            dep = f"job{rng.randrange(i)}"
            job["needs"] = dep
            steps.append({"name": "Read dependency", "run": 'echo "BROKKR_FUZZ needs=${{ needs.' + dep + '.outputs.token }}"'})
        if rng.choice([True, False]):
            job["strategy"] = {"matrix": {"flavor": ["small", "large"]}}
            steps.append({"name": "Matrix value", "run": 'echo "BROKKR_FUZZ matrix=${{ matrix.flavor }}"'})
        for j in range(rng.randint(1, 5)):
            step = rng.choice([
                {"if": "failure()", "run": 'echo "BROKKR_FUZZ after-failure"'},
                {"if": "always()", "run": 'echo "BROKKR_FUZZ always"'},
                {"continue-on-error": rng.choice([True, False]), "run": "exit 7"},
                {"env": {"TOKEN": f"step-{j}"}, "run": 'echo "BROKKR_FUZZ env=$TOKEN"'},
                {"run": 'echo "BROKKR_FUZZ repo=${{ github.repository }}"'},
            ])
            steps.append({"name": f"Check {j}", **step})
        if emit:
            emit(key, deepcopy(job))
    return {"name": f"Differential seed {seed}", "on": "push", "jobs": jobs}


def observed(run):
    # Absolute paths, runner names, timestamps and logger framing differ by design.
    jobs = []
    for job in run["jobs"]:
        steps = [{"name": s["name"], "conclusion": s["conclusion"],
                  "output": MARKER.findall((s.get("log") or "").replace("\r\n", "\n"))} for s in job["steps"]]
        jobs.append({"name": job["name"], "conclusion": job["conclusion"], "outputs": job.get("outputs", {}), "steps": steps})
    return {"conclusion": run["conclusion"], "jobs": sorted(jobs, key=lambda j: (j["name"], json.dumps(j, sort_keys=True)))}


class InvalidWorkflow(Exception):
    """An invalid generated case is a generator defect, not a runner discrepancy."""

    def __init__(self, source, diagnostic):
        super().__init__(diagnostic)
        self.source = source


def checked_workflow(document):
    # JSON flow syntax is valid YAML. Preserve the wire bytes and existing replay keys.
    source = json.dumps(document, sort_keys=True)
    lint = subprocess.run([os.getenv("ACTIONLINT", "actionlint"), "-shellcheck=", "-pyflakes=", "-"],
                          input=source, text=True, capture_output=True, timeout=15)
    if lint.returncode:
        raise InvalidWorkflow(source, (lint.stdout or lint.stderr).strip())
    return source


def compare(document, attempt, progress=None):
    body = {"workflow": checked_workflow(document), "event": EVENT}
    digest = hashlib.sha256(body["workflow"].encode()).hexdigest()
    ids = {}
    for name, pool in POOLS.items():
        reply = call("/runs", data=body, headers={"X-Brokkr-Runner-Pool": pool,
                     "Idempotency-Key": f"fuzz/{attempt}/{digest}/{name}"})
        ids[name] = reply["run_id"]
        if progress:
            progress(name, ids[name], "Submitted")
    out = {}
    end = time.monotonic() + 1800
    while len(out) < len(ids):
        for name, run_id in ids.items():
            if name in out:
                continue
            run = call("/runs/" + run_id)
            if progress:
                progress(name, run_id, run.get("conclusion") or run["status"])
            if run["status"] == "completed":
                out[name] = observed(run)
        if len(out) < len(ids):
            if time.monotonic() >= end:
                raise TimeoutError("waiting for paired workflow completion")
            time.sleep(2)
    return {"ids": ids, "results": out, "match": out["stock"] == out["libkrun"]}


def difference(results):
    def flatten(run):
        entries = {"run": run["conclusion"]}
        for j in run["jobs"]:
            entries[(j["name"],)] = (j["conclusion"], j.get("outputs", {}))
            for step in j["steps"]:
                entries[(j["name"], step["name"])] = (step["conclusion"], step["output"])
        return entries
    a, b = [flatten(results[k]) for k in POOLS]
    return {str(k): [a.get(k), b.get(k)] for k in a.keys() | b.keys() if a.get(k) != b.get(k)}


def smaller(document):
    jobs = document["jobs"]
    for key, job in reversed(list(jobs.items())):
        if len(jobs) > 1 and not any(j.get("needs") == key for j in jobs.values()):
            candidate = deepcopy(document)
            del candidate["jobs"][key]
            yield candidate
        for index in reversed(range(1, len(job["steps"]))):
            candidate = deepcopy(document)
            del candidate["jobs"][key]["steps"][index]
            yield candidate


def minimize(document, original, run):
    # Re-run the unmodified case before attempting removals. Keep the same discrepancy.
    signature = difference(original["results"])
    again = run(document)
    if difference(again["results"]) != signature:
        return {"reproduced": False, "workflow": document, "comparison": again}
    best, evidence = document, again
    while True:
        for candidate in smaller(best):
            probe = run(candidate)
            differences = difference(probe["results"])
            if differences and any(signature.get(k) == v for k, v in differences.items() if k != "run" or len(signature) == 1):
                best, evidence = candidate, probe
                break
        else:
            return {"reproduced": True, "workflow": best, "comparison": evidence}


def ready(specs):
    for backend, gate in GATES.items():
        if not gate.is_file():
            return False
        report = json.loads(gate.read_text())
        if report.get("backend", "stock") != backend or not qualified(report["cases"], specs):
            return False
    return True


def persist(state):
    tmp = STATE.with_suffix(".tmp")
    tmp.write_text(json.dumps(state))
    tmp.replace(STATE)


def drive():
    specs = json.loads((ROOT / "expected.json").read_text())
    state = json.loads(STATE.read_text()) if STATE.exists() else {"seed": 0, "matched": 0, "attempt": uuid4().hex}
    while True:
        if state.get("finding"):
            return
        try:
            seed = state["seed"]
            if state.get("current", {}).get("seed") != seed:
                state["phase"] = "Building workflow"
                current = {"seed": seed, "jobs": {}, "runners": {}}
                state["current"] = current
                def added(key, job):
                    current["jobs"][key] = job
                    persist(state)
                workflow(seed, added)
                current["built"] = True
                persist(state)
            if not ready(specs):
                state["phase"] = "Waiting for both conformance suites"
                persist(state)
                time.sleep(5)
                continue
            state["phase"] = "Comparing"
            persist(state)
            doc = workflow(state["seed"])
            def progress(name, run_id, status):
                item = {"id": run_id, "status": status}
                if state["current"]["runners"].get(name) != item:
                    state["current"]["runners"][name] = item
                    persist(state)
            pair = compare(doc, state["attempt"], progress)
            if pair["match"]:
                state["history"] = (state.get("history", []) + [state["current"]])[-30:]
                state.update(seed=state["seed"] + 1, matched=state["matched"] + 1, attempt=uuid4().hex)
            else:
                # Keep full input and both observations even if the shrinker is interrupted.
                state.update(phase="Replaying mismatch", original={"workflow": doc, "comparison": pair})
                persist(state)
                state["finding"] = minimize(doc, pair, lambda d: compare(d, uuid4().hex))
                state["phase"] = "Mismatch"
            persist(state)
            time.sleep(15)
        except InvalidWorkflow as exc:
            state.update(phase="Invalid GitHub Actions workflow", generator_error=str(exc), invalid_source=exc.source)
            persist(state)
            return
        except (OSError, ValueError, KeyError, subprocess.TimeoutExpired) as exc:
            state["phase"] = "Retrying " + type(exc).__name__
            persist(state)
            time.sleep(10)


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/conformance/fuzz.json":
            self.send_error(404)
            return
        data = STATE.read_bytes() if STATE.exists() else b'{"phase":"Starting"}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int, help="print a reproducible workflow as JSON-compatible YAML")
    args = parser.parse_args()
    if args.seed is None:
        server = ThreadingHTTPServer(("0.0.0.0", 8080), Handler)
        Thread(target=server.serve_forever, daemon=True).start()
        drive()
        # Continue serving a captured regression until an operator reviews it.
        from threading import Event
        Event().wait()
    else:
        print(checked_workflow(workflow(args.seed)))
