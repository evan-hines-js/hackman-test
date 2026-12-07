"""Run Hackman's original fixture assertions on suite-scoped stock runners."""
import argparse
import base64
from concurrent.futures import FIRST_EXCEPTION, ThreadPoolExecutor, wait
from contextlib import ExitStack, contextmanager
from functools import partial
from threading import Barrier, Lock
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import ssl
import subprocess
import sys
import time
from urllib import error, parse, request
from uuid import uuid4


FIXTURES = Path(__file__).absolute().parents[1] / "conformance"
IMAGE = os.getenv("BROKKR_RUNNER_IMAGE", "brokkr-stock-runner:2.335.0")

CONTROL_CASES = {"expect_registration_rejected", "cancel_after", "kill_runner_after",
                 "restart_scheduler_after", "expect_unauthorized_wire", "cross_tenant", "supersede_running"}
SEQUENTIAL_CASES = CONTROL_CASES | {"secrets", "variables"}


def equal(actual, expected, field):
    if actual != expected:
        raise AssertionError(f"{field}: expected {expected!r}, got {actual!r}")


def match(actual, expected):
    for key, value in expected.get("run", {}).items():
        equal(actual.get(key), value, "run." + key)
    for marker in expected.get("logs_contain", []):
        if not any(marker in (step.get("log") or "") for job in actual["jobs"] for step in [*job["steps"], *job.get("runner_steps", [])]):
            raise AssertionError(f"no step logged {marker!r}")
    if "jobs" not in expected:
        return
    jobs = actual["jobs"]
    equal(sorted(j["name"] for j in jobs), sorted(j["name"] for j in expected["jobs"]), "jobs")
    for wanted in expected["jobs"]:
        name = wanted["name"]
        job = next(j for j in jobs if j["name"] == name)
        if "conclusion" in wanted:
            equal(job.get("conclusion"), wanted["conclusion"], name)
        if "environment" in wanted:
            equal(job["environment"], wanted["environment"], name + ".environment")
        if "steps" not in wanted:
            continue
        equal([s["name"] for s in job["steps"]], [s["name"] for s in wanted["steps"]], name)
        for step, spec in zip(job["steps"], wanted["steps"]):
            label = name + "/" + step["name"]
            if "conclusion" in spec:
                equal(step.get("conclusion"), spec["conclusion"], label)
            log = step.get("log") or ""
            for substring in spec.get("log_contains", []):
                if substring not in log:
                    raise AssertionError(f"{label}: missing {substring!r}")
            for substring in spec.get("log_not_contains", []):
                if substring in log:
                    raise AssertionError(f"{label}: forbidden log content present")
            for pattern in spec.get("log_matches", []):
                if not re.search(pattern, log):
                    raise AssertionError(f"{label}: no match for {pattern!r}")


class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


HTTP = request.build_opener(NoRedirect())


def api(url, method="GET", data=None, auth=None, *, pool=None):
    headers = {"X-Brokkr-Runner-Pool": pool} if pool else {}
    if auth is not None:
        headers["Authorization"] = auth
    if data is not None:
        headers["Content-Type"] = "application/json"
    payload = None if data is None else json.dumps(data).encode()
    req = request.Request(url, data=payload, method=method, headers=headers)
    with HTTP.open(req, timeout=25) as response:
        body = response.read()
        return json.loads(body) if body else None


def unauthorized(url, auth):
    try:
        api(url, auth=auth)
    except error.HTTPError as exc:
        equal(exc.code, 401, "runner authentication")
        return
    raise AssertionError("unauthorized runner request accepted")


def docker(*args, env=None):
    result = subprocess.run(["docker", *args], env=env, stdout=subprocess.PIPE,
                            text=True, check=True, timeout=120)
    return result.stdout.strip()


class Tenant:
    def __init__(self, org, token, *, pool=None):
        self.pool = pool
        self.org = org
        self.origin = os.environ["BROKKR_URL"].rstrip("/")
        self.admin = os.getenv("BROKKR_ADMIN_URL", self.origin).rstrip("/")
        self.prefix = self.admin + "/api/orgs/" + parse.quote(org, safe="")
        self.observe = None
        self.token = "Bearer " + token

    def call(self, path, method="GET", data=None):
        return api(self.prefix + path, method, data, self.token, pool=self.pool)

    def registration(self):
        reply = self.call("/registration-token", "POST")
        equal(reply.get("pool"), self.pool, "registration pool")
        return reply["token"]

    def submit(self, name, event):
        workflow = (FIXTURES / (name + ".yaml")).read_text()
        row = self.call("/runs", "POST", {"event": event, "workflow": workflow})
        return "/runs/" + row["run_id"]

    @contextmanager
    def runner(self, *, bad_token=False, dind=False, name=None):
        if self.pool and self.pool.startswith("playlet-"):
            from playlet_runner import runner
            with runner(self, bad_token) as process:
                yield process
            return
        if os.getenv("BROKKR_KUBERNETES") == "1":
            import kube_runner
            with kube_runner.runner(self, bad_token=bad_token, dind=dind) as pod:
                yield pod
            return
        token = "invalid-test-token" if bad_token else self.registration()
        env = dict(os.environ, RUNNER_TOKEN=token, BROKKR_URL=self.origin + "/" + self.org)
        args = ["run", "-d", "-e", "RUNNER_TOKEN", "-e", "BROKKR_URL", "-e",
                "RUNNER_NAME=" + (name or "brokkr-test-" + uuid4().hex)]
        if network := os.getenv("BROKKR_RUNNER_NETWORK"):
            args.extend(["--network", network])
        if dind:
            # The docker action resolves workspace bind mounts in the sibling daemon.
            args.extend(["-e", "DOCKER_HOST=" + os.environ["BROKKR_TEST_DOCKER_HOST"],
                         "-v", os.environ["BROKKR_TEST_WORK_VOLUME"] + ":/home/runner/_work"])
        container = docker(*args, IMAGE, env=env)
        try:
            yield container
        finally:
            docker("rm", "-f", container)

    def wait(self, run, state="completed", timeout=360):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            try:
                last = self.call(run)
            except (error.URLError, socket.timeout, ConnectionError, ssl.SSLEOFError) as exc:
                if isinstance(exc, error.HTTPError):
                    if exc.code not in (502, 503, 504):
                        raise
                elif not isinstance(getattr(exc, "reason", exc), (TimeoutError, socket.timeout, ConnectionError, ssl.SSLEOFError)):
                    raise
                # Poll the same run through transient broker unavailability. A
                # persistent outage still fails at the original overall deadline.
                time.sleep(0.5)
                continue
            if self.observe:
                self.observe(last)
            if last and last["status"] == state:
                return last
            if last and last["status"] == "completed":
                raise AssertionError(f"{run} completed before {state} was observed")
            time.sleep(0.5)
        raise TimeoutError(f"{run} did not reach {state}, last status {last and last['status']}")


def seed(tenant, event, spec, cleanup):
    query = "?" + parse.urlencode({"repo": event["repo"]})
    for kind in ("secrets", "variables"):
        if kind not in spec:
            continue
        existing = {v["name"] for v in tenant.call("/" + kind + query)["entries"]}
        for setting in spec[kind]:
            key = setting["name"]
            if key in existing:
                raise ValueError(f"fixture requires an unused repository setting {kind}/{key}")
            path = "/" + kind + "/" + key + query
            tenant.call(path, "PUT", {"value": setting["value"]})
            cleanup.callback(tenant.call, path, "DELETE")


def cross_tenant(primary, name, event):
    other = Tenant(os.environ["BROKKR_SECOND_ORG"], os.environ["BROKKR_SECOND_ADMIN_TOKEN"], pool=primary.pool)
    if other.org == primary.org:
        raise ValueError("cross-tenant fixture requires two distinct test organizations")
    foreign = other.submit(name, dict(event, repo=other.org + "/demo"))
    # The primary handles an actual job while the foreign job waits.
    own = primary.submit("00000_echo", event)
    equal(primary.wait(own)["conclusion"], "success", "primary runner")
    equal(other.call(foreign)["status"], "queued", "foreign run visibility")
    with other.runner():
        equal(other.wait(foreign)["conclusion"], "success", "secondary runner")


def check_case(tenant, name, spec):
    event = dict(spec["event"])
    if spec.get("cross_tenant"):
        return cross_tenant(tenant, name, event)
    if spec.get("expect_unauthorized_wire"):
        url = tenant.admin + "/" + tenant.org + "/_apis/distributedtask/pools/1/messages"
        for auth in (None, "Bearer bad-token"):
            unauthorized(url, auth)
        return
    if spec.get("expect_registration_rejected"):
        run = tenant.submit(name, event)
        try:
            with tenant.runner(bad_token=True) as container:
                if isinstance(container, subprocess.Popen):
                    status = container.wait(timeout=60)
                elif os.getenv("BROKKR_KUBERNETES") == "1":
                    from kube_runner import wait_exit
                    status = wait_exit(container)
                else:
                    status = int(docker("wait", container))
                if status == 0:
                    raise AssertionError("invalid runner registration succeeded")
                equal(tenant.call(run)["status"], "queued", "bad token job")
        finally:
            tenant.call(run + "/cancel", "POST")
        return
    if spec.get("needs_git_repo"):
        event.update(server_url=os.environ["BROKKR_TEST_GIT_ORIGIN"], sha=os.environ["BROKKR_TEST_GIT_SHA"])
    restart = os.environ["BROKKR_TEST_BROKER_CONTAINER"] if "restart_scheduler_after" in spec else None
    with ExitStack() as cleanup:
        seed(tenant, event, spec, cleanup)
        if "kill_runner_after" in spec:
            container = cleanup.enter_context(tenant.runner())
        if spec.get("supersede_running"):
            event.update(ref="refs/heads/qualification-" + uuid4().hex, sha="1" * 40)
        run = tenant.submit(name, event)
        if spec.get("supersede_running"):
            tenant.wait(run, "running")
            replacement = tenant.submit(name, dict(event, sha="2" * 40))
            equal(tenant.wait(run)["conclusion"], "cancelled", "superseded run")
            run = replacement
        if "cancel_after" in spec or "kill_runner_after" in spec or restart:
            tenant.wait(run, "running")
            if restart:
                time.sleep(spec["restart_scheduler_after"])
                if getattr(tenant, "restart_together", None):
                    tenant.restart_together()
                elif os.getenv("BROKKR_KUBERNETES") == "1":
                    from kube_runner import restart as restart_lab
                    restart_lab()
                else:
                    docker("restart", "--time", "0", restart)
            elif "kill_runner_after" in spec:
                time.sleep(spec["kill_runner_after"])
                if isinstance(container, subprocess.Popen):
                    os.killpg(container.pid, signal.SIGKILL)
                elif os.getenv("BROKKR_KUBERNETES") == "1":
                    from kube_runner import kill
                    kill(container)
                else:
                    docker("kill", container)
            else:
                time.sleep(spec["cancel_after"])
                tenant.call(run + "/cancel", "POST")
        result = tenant.wait(run)
        match(result, spec["expect"])
        if "provenance" in spec:
            doc = tenant.call(run + "/provenance")
            envelope = doc["envelope"]
            statement = json.loads(base64.b64decode(envelope["payload"], validate=True))
            equal(statement, doc["statement"], "signed payload")
            equal(statement["predicateType"], "https://slsa.dev/provenance/v1", "predicate")
            subjects = [s["name"] for s in statement["subject"]]
            if spec["provenance"]["subject"] not in subjects or not envelope["signatures"][0]["sig"]:
                raise AssertionError("missing declared subject or signature")


def pool_kind(spec):
    if spec.get("expect_registration_rejected"):
        return "registration"
    if "kill_runner_after" in spec:
        return "lost"
    if spec.get("needs_docker"):
        return "docker"
    return "general"


def wait_ready(container):
    if isinstance(container, subprocess.Popen):
        if not select.select([container.stdout], [], [], 120)[0] or container.stdout.readline().strip() != "Listening for Jobs":
            raise RuntimeError("playlet runner did not enroll")
        return
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if os.getenv("BROKKR_KUBERNETES") == "1":
            from lab_run import kubectl
            result = kubectl("get", "pod", container, "-o", "json", capture_output=True)
            pod = json.loads(result.stdout)
            worker = next((c for c in pod.get("status", {}).get("containerStatuses", [])
                           if c["name"] == "runner"), {})
            if "terminated" in worker.get("state", {}):
                raise RuntimeError(f"{container} exited before it was ready")
            logs = (kubectl("logs", container, "-c", "runner", capture_output=True).stdout
                    if "running" in worker.get("state", {}) else "")
        else:
            if docker("inspect", "-f", "{{.State.Running}}", container) != "true":
                raise RuntimeError(f"{container} exited before it was ready")
            logs = docker("logs", container)
        if "Listening for Jobs" in logs:
            return
        time.sleep(1)
    raise TimeoutError(f"{container} did not start listening")


def run_suite(selected, specs, report, backend="stock", *, start_gate=None, restart_gate=None):
    suite = ("playlet-" if backend == "playlet" else "suite-") + uuid4().hex
    token = os.environ["BROKKR_ADMIN_TOKEN"]
    lock = Lock()

    def publish(method, *args):
        with lock:
            method(*args)

    def case(name, *, phase):
        spec = specs[name]
        tenant = Tenant("octo", token, pool=suite + "-" + pool_kind(spec))
        if restart_gate:
            tenant.restart_together = restart_gate.wait
        if report:
            publish(report.begin, name, phase)
            tenant.observe = partial(publish, report.observe, name)
        try:
            check_case(tenant, name, spec)
        except (KeyError, ValueError, AssertionError, OSError, subprocess.SubprocessError) as exc:
            if report:
                publish(report.finish, name, exc)
            print(f"FAIL {name}: {exc}", file=sys.stderr, flush=True)
            return 1
        if report:
            publish(report.finish, name, None)
        print("PASS", name, flush=True)
        return 0

    with ExitStack() as cleanup:
        ready = 0
        capacity = {}
        for kind, maximum in [("general", int(os.getenv("BROKKR_SUITE_GENERAL_RUNNERS", "2"))), ("docker", 1)]:
            # One workflow can fan out into several runnable jobs.
            eligible = sum(max(1, len(specs[n].get("expect", {}).get("jobs", [])))
                           for n in selected if pool_kind(specs[n]) == kind
                           and not specs[n].get("expect_unauthorized_wire"))
            tenant = Tenant("octo", token, pool=suite + "-" + kind)
            capacity[kind] = min(maximum, eligible)
            for _ in range(capacity[kind]):
                worker = cleanup.enter_context(tenant.runner(dind=kind == "docker"))
                wait_ready(worker)
                ready += 1
                if report and os.getenv("BROKKR_REPORT_DIR"):
                    report.ready = ready
                    report.publish()
        if ready:
            print(f"{ready} shared runners listening", flush=True)
        if start_gate:
            start_gate.wait()

        # Run recovery and repository-wide mutations outside the throughput comparison.
        serial = []
        parallel = []
        for name in selected:
            spec = specs[name]
            group = serial if not SEQUENTIAL_CASES.isdisjoint(spec) else parallel
            group.append(name)
        with ExitStack() as workers:
            executors = {kind: workers.enter_context(ThreadPoolExecutor(count))
                         for kind, count in capacity.items() if count}
            parallel_jobs = [executors[pool_kind(specs[name])].submit(case, name, phase="parallel")
                             for name in parallel]
            failed = sum(job.result() for job in parallel_jobs)
        for name in serial:
            if start_gate and "restart_scheduler_after" in specs[name]:
                # Only arm the bounded restart rendezvous once both suites reach this fixture.
                start_gate.wait()
            failed += case(name, phase="sequential")
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="*", help="case name or numeric prefix (default: all)")
    parser.add_argument("--list", action="store_true", help="validate the corpus and list matching cases")
    parser.add_argument("--backend", choices=["stock", "playlet", "both"], default="both" if os.getenv("BROKKR_KUBERNETES") == "1" else "stock")
    args = parser.parse_args()
    specs = json.loads(Path(__file__).with_name("expected.json").read_text())
    equal(sorted(specs), sorted(p.stem for p in FIXTURES.glob("*.yaml")), "fixture inventory")
    selected = list(specs) if not args.cases else []
    for prefix in args.cases:
        matches = [name for name in specs if name.startswith(prefix)]
        if not matches:
            parser.error("unknown case " + prefix)
        selected.extend(n for n in matches if n not in selected)
    if args.list:
        print("\n".join(selected))
        return 0
    failures = 0
    batch = os.getenv("BROKKR_BATCH") or uuid4().hex
    backends = ["stock", "playlet"] if args.backend == "both" else [args.backend]
    reports = {}
    for backend in backends:
        report = None
        if os.getenv("BROKKR_KUBERNETES") == "1":
            from lab_report import Report
            from lab_run import kubectl
            archive = os.getenv("BROKKR_REPORT_DIR")
            report = Report(selected if archive else specs, backend, batch)
            if args.cases and not archive:
                found = kubectl("get","configmap",report.map_name,"--ignore-not-found","-o","json",capture_output=True).stdout
                if found:
                    old = json.loads(json.loads(found)["data"]["status.json"])
                    report.cases.update({c["name"]:c for c in old["cases"]})
            for name in selected:
                report.cases[name] = {"name":name, "state":"Queued", "batch":batch}
            report.publish()
        reports[backend] = report
    with ExitStack() as cleanup, ThreadPoolExecutor(len(backends)) as executor:
        start_gate, restart_gate = None, None
        if len(backends) == 2:
            start_gate = Barrier(2)
            def restart_pair():
                if os.getenv("BROKKR_KUBERNETES") == "1":
                    from kube_runner import restart
                    restart()
                else:
                    docker("restart", "--time", "0", os.environ["BROKKR_TEST_BROKER_CONTAINER"])
            restart_gate = Barrier(2, action=restart_pair, timeout=180)
            # Both sides read exactly the same repository settings. Cleanup happens after both finish.
            tenant = Tenant("octo", os.environ["BROKKR_ADMIN_TOKEN"])
            for name in selected:
                spec = specs[name]
                if "secrets" in spec or "variables" in spec:
                    event = dict(spec["event"], repo="octo/qualification-" + batch + "-" + name[:5])
                    seed(tenant, event, spec, cleanup)
                    specs[name] = {k:v for k,v in dict(spec,event=event).items() if k not in ("secrets","variables")}
        runs = {k: executor.submit(run_suite, selected, specs, reports[k], k, start_gate=start_gate, restart_gate=restart_gate)
                for k in backends}
        if start_gate:
            completed, _ = wait(runs.values(), return_when=FIRST_EXCEPTION)
            failed_pool = next((task for task in completed if task.exception() is not None), None)
            if failed_pool is not None:
                start_gate.abort()
                restart_gate.abort()
                # Report the initiating pool error before the peer's cancelled barrier.
                failed_pool.result()
        for backend, task in runs.items():
            failed = task.result()
            failures += failed
            print(f"{backend}: {len(selected) - failed}/{len(selected)} passed", flush=True)
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
