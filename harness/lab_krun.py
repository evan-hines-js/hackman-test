"""Install the lab's embedded VM pool from a digest-pinned worker image."""
import argparse
import base64
import hashlib
import json
import os
import re
import subprocess

from conformance import Tenant
from krun_runner import pod_spec
from lab_deploy import GENERAL_RUNNERS, MANIFESTS, ORIGIN
from lab_load import apply
from lab_run import NAMESPACE, ROOT, kubectl


def identity_secret(tenant, name):
    secret = name + "-identity"
    existing = kubectl("get", "secret", secret, "--ignore-not-found", "-o", "json", capture_output=True).stdout
    if existing:
        record = json.loads(existing)
        identity = json.loads(base64.b64decode(record["data"]["identity.json"]))
        base = f"{ORIGIN}/{tenant.org}/"
        if identity["base"] != base:
            identity["base"] = base
            patch = [{"op": "test", "path": "/metadata/resourceVersion", "value": record["metadata"]["resourceVersion"]},
                     {"op": "replace", "path": "/data/identity.json", "value": base64.b64encode(json.dumps(identity).encode()).decode()}]
            kubectl("patch", "secret", secret, "--type=json", "--patch-file=/dev/stdin",
                    input=json.dumps(patch), capture_output=True)
    else:
        binary = os.getenv("BROKKR_ENROLL_BIN", "brokkr-worker")
        identity = subprocess.run([binary, "enroll"], input=tenant.registration() + "\n", text=True,
                                  env={**os.environ, "BROKKR_URL": ORIGIN, "BROKKR_ORG": tenant.org},
                                  capture_output=True, check=True).stdout
        kubectl("create", "-f", "-", capture_output=True, input=json.dumps({
            "apiVersion": "v1", "kind": "Secret", "metadata": {"name": secret, "namespace": NAMESPACE},
            "stringData": {"identity.json": identity}}))
    return secret


def enroll_worker(image, tenant, name, *, chaos=False):
    secret = identity_secret(tenant, name)
    labels = {"app": name}
    spec = pod_spec(image, ORIGIN, tenant.org, secret, persistent=True)
    if chaos:
        chaos_worker(name, spec)
        return
    apply({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name, "namespace": NAMESPACE},
           "spec": {"replicas": 1, "strategy": {"type": "Recreate"}, "selector": {"matchLabels": labels},
                    "template": {"metadata": {"labels": {**labels, "brokkr.io/backend": "libkrun", "brokkr.io/workload": "load-runner"}}, "spec": spec}}})


def chaos_worker(name, spec):
    labels = {"app": name}
    apply({"apiVersion": "v1", "kind": "Service", "metadata": {"name": name, "namespace": NAMESPACE},
           "spec": {"clusterIP": "None", "selector": labels, "ports": [{"port": 80}]}})
    apply({"apiVersion": "apps/v1", "kind": "StatefulSet", "metadata": {"name": name, "namespace": NAMESPACE},
           "spec": {"serviceName": name, "replicas": 1, "selector": {"matchLabels": labels},
                    "template": {"metadata": {"labels": labels}, "spec": spec}}})


def install_chaos(image, admin):
    from lab_worker import enroll
    name = "chaos-stock"
    enroll(name + "-identity", name + "-enroll", name, "stock-chaos")
    stock = json.loads(kubectl("create", "--dry-run=client", "-f", str(MANIFESTS/"runner.yaml"),
                               "-o", "json", capture_output=True).stdout)["spec"]["template"]["spec"]
    stock["volumes"][0]["secret"]["secretName"] = name + "-identity"
    chaos_worker(name, stock)
    enroll_worker(image, Tenant("octo", admin, pool="libkrun-chaos"), "chaos-libkrun", chaos=True)
    if not kubectl("get", "configmap", "worker-chaos", "--ignore-not-found", "-o", "name", capture_output=True).stdout:
        apply({"apiVersion":"v1", "kind":"ConfigMap", "metadata":{"name":"worker-chaos","namespace":NAMESPACE},
               "data":{"status.json":json.dumps({"phase":"Waiting for both conformance suites", "history":[]})}})
    kubectl("apply", "-f", str(MANIFESTS/"chaos.yaml"))


def controller():
    objects = [json.loads(kubectl("create", "--dry-run=client", "-f", "-", "-o", "json",
                                 input=doc, capture_output=True).stdout)
               for doc in (MANIFESTS/"load.yaml").read_text().split("\n---\n")]
    for suffix, endpoint in [("libkrun", "libkrun-load"), ("fuzz", "fuzz")]:
        for original in objects:
            obj = json.loads(json.dumps(original).replace("load-waves", suffix + "-load-waves")
                             .replace("brokkr-load-report", suffix + "-load-report")
                             .replace("/conformance/load.json", f"/conformance/{endpoint}.json"))
            if suffix == "libkrun":
                # Both paths point at the same coordinating process.
                if obj["kind"] != "Ingress":
                    continue
                obj["spec"]["rules"][0]["http"]["paths"][0]["backend"]["service"]["name"] = "load-waves"
            elif obj["kind"] == "Deployment":
                spec = obj["spec"]["template"]["spec"]
                worker = spec["containers"][0]
                source = b"".join((ROOT/"harness"/f).read_bytes() for f in ("workflow_fuzz.py", "load_wave.py"))
                obj["spec"]["template"]["metadata"].setdefault("annotations", {})["brokkr.io/fuzzer-config"] = hashlib.sha256(source).hexdigest()
                worker["command"][-1] = "/config/workflow_fuzz.py"
                worker["env"] = [{"name": "ACTIONLINT", "value": "/tools/actionlint"}]
                spec["volumes"].append({"name": "validator", "emptyDir": {}})
                worker["volumeMounts"].append({"name": "validator", "mountPath": "/tools", "readOnly": True})
                spec["initContainers"] = [{
                    "name": "install-actionlint",
                    "image": "rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667",
                    "command": ["/bin/cp", "/usr/local/bin/actionlint", "/tools/actionlint"],
                    "securityContext": worker["securityContext"],
                    "volumeMounts": [{"name": "validator", "mountPath": "/tools"}],
                }]
                gate = next(v for v in spec["volumes"] if v["name"] == "qualification")
                gate["projected"] = {"sources": [{"configMap": {"name": name, "optional": True,
                    "items": [{"key": "status.json", "path": backend + "/status.json"}]}}
                    for backend, name in [("stock", "conformance-state"), ("libkrun", "conformance-libkrun")]]}
            apply(obj)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image")
    image = parser.parse_args().image
    if not re.fullmatch(r"[\w.:/-]+@sha256:[0-9a-f]{64}", image):
        parser.error("supply the published worker image digest")
    os.environ["BROKKR_URL"] = ORIGIN
    kubectl("apply", "-f", str(MANIFESTS/"kvm.yaml"))
    apply({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "krun-image", "namespace": NAMESPACE},
           "data": {"image": image}})
    raw = kubectl("get", "secret", "brokkr-config", "-o", r"jsonpath={.data.config\.json}", capture_output=True).stdout
    admin = json.loads(base64.b64decode(raw))["organizations"]["octo"]["admin_token"]
    # The fourth persistent identity was enrolled in the Docker pool.
    general_ids = [i if i < 4 else i + 1 for i in range(1, GENERAL_RUNNERS + 1)]
    for i in [4, *general_ids]:
        pool = "docker" if i == 4 else "general"
        enroll_worker(image, Tenant("octo", admin, pool="libkrun-load-" + pool), f"libkrun-load-runner-{i}")
    # Patch individual keys to preserve the stock controller's corpus and persisted waves.
    files = ["load_wave.py", "paired_load.py", "workflow_fuzz.py", "worker_chaos.py", "conformance.py"]
    config = {"data": {f: (ROOT / "harness" / f).read_text() for f in files}}
    kubectl("patch", "configmap", "load-config", "--type=merge", "-p", json.dumps(config), capture_output=True)
    kubectl("apply", "-f", str(MANIFESTS/"load.yaml"))
    controller()
    install_chaos(image, admin)


if __name__ == "__main__":
    main()
