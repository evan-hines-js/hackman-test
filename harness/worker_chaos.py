"""Paired, seeded worker-loss trials after stock and libkrun qualification."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import random
import ssl
import time
from urllib import error, request
from uuid import uuid4

import workflow_fuzz as fuzz
from load_wave import call

REPORT = "worker-chaos"
NAMESPACE = "brokkr-lab"
ACCOUNT = Path("/var/run/secrets/kubernetes.io/serviceaccount")


def kube(resource, method="GET", body=None):
    origin = "https://kubernetes.default.svc"
    url = f"{origin}/api/v1/namespaces/{NAMESPACE}/{resource}"
    req = request.Request(url, method=method, headers={"Authorization": "Bearer " + (ACCOUNT/"token").read_text()})
    if body is not None:
        req.data = json.dumps(body).encode()
        req.add_header("Content-Type", "application/merge-patch+json" if method == "PATCH" else "application/json")
    with request.urlopen(req, context=ssl.create_default_context(cafile=str(ACCOUNT/"ca.crt")), timeout=15) as res:
        return json.load(res)


def probe_call(path, **kwargs):
    # Submissions carry a stable idempotency key, so a lost reply is retryable.
    for attempt in range(5):
        try:
            return call(path, **kwargs)
        except error.HTTPError as exc:
            if exc.code != 429 and exc.code < 500:
                raise
            if attempt == 4:
                raise
        except OSError:
            if attempt == 4:
                raise
        time.sleep(2 ** attempt)


def observe(run_id, predicate, seconds=360):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        run = probe_call("/runs/" + run_id)
        if predicate(run):
            return run
        if run["status"] == "completed":
            raise RuntimeError("run completed before the selected fault point")
        time.sleep(1)
    raise TimeoutError("run did not reach its expected state")


def trial(backend, campaign, delay, mode, result):
    pool = "libkrun-chaos" if backend == "libkrun" else "stock-chaos"
    pod = "pods/chaos-" + backend + "-0"
    uid = kube(pod)["metadata"]["uid"]
    def submit(label, command):
        workflow = {"name": "Worker recovery " + label, "on": "push", "jobs": {"test": {"runs-on": "self-hosted",
                    "steps": [{"name": "Probe", "run": command}]}}}
        return probe_call("/runs", data={"workflow": json.dumps(workflow), "event": fuzz.EVENT},
                    headers={"X-Brokkr-Runner-Pool": pool, "Idempotency-Key": f"chaos/{campaign}/{backend}/{label}"})["run_id"]
    result.update(mode=mode, previous_pod=uid)
    if mode == "running":
        result["interrupted"] = submit("interrupt", "sleep 180")
        observe(result["interrupted"], lambda r: any(j["status"] == "running" for j in r["jobs"]))
    time.sleep(delay)
    kube(pod, "DELETE", {"gracePeriodSeconds": 0, "preconditions": {"uid": uid}})
    start = time.monotonic()
    result["probe"] = submit("recover", "echo BROKKR_RECOVERED")
    recovered = observe(result["probe"], lambda r: r["status"] == "completed")
    result["recovery_s"] = round(time.monotonic() - start, 2)
    result["probe_conclusion"] = recovered["conclusion"]
    healthy = recovered["conclusion"] == "success" and any(
        "BROKKR_RECOVERED" in (s.get("log") or "") for j in recovered["jobs"] for s in j["steps"])
    if mode == "running":
        lost = observe(result["interrupted"], lambda r: r["status"] == "completed")
        result["interrupted_conclusion"] = lost["conclusion"]
        healthy = healthy and lost["conclusion"] == "failure"
    result["replacement_pod"] = kube(pod)["metadata"]["uid"]
    result["passed"] = healthy and result["replacement_pod"] != uid
    return result


def main():
    def publish():
        kube("configmaps/" + REPORT, "PATCH", {"data": {"status.json": json.dumps(state)}})
    state = json.loads(kube("configmaps/" + REPORT)["data"]["status.json"])
    if not fuzz.ready(json.loads((fuzz.ROOT/"expected.json").read_text())):
        state["phase"] = "Waiting for both conformance suites"
        publish()
        return
    seed = random.SystemRandom().randrange(2**32)
    rng = random.Random(seed)
    mode, delay = rng.choice(["idle", "running"]), rng.randint(1, 5)
    campaign = uuid4().hex
    row = {"seed": seed, "started": time.time(), "mode": mode, "delay_s": delay, "results": {}}
    state.update(phase="Running", current=row)
    publish()
    with ThreadPoolExecutor(2) as executor:
        observations = {key: {} for key in fuzz.POOLS}
        tasks = {key: executor.submit(trial, key, campaign, delay, mode, observations[key]) for key in fuzz.POOLS}
        for key, future in tasks.items():
            try:
                row["results"][key] = future.result()
            except (OSError, ValueError, RuntimeError, KeyError) as exc:
                row["results"][key] = {**observations[key], "error": type(exc).__name__}
            publish()
    results = list(row["results"].values())
    if any(r.get("passed") is False for r in results):
        state["phase"] = "Failed"
    elif any("error" in r for r in results):
        state["phase"] = "Inconclusive"
    else:
        state["phase"] = "Passed"
    state["history"] = (state.get("history", []) + [row])[-20:]
    publish()


if __name__ == "__main__":
    main()
