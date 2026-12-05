"""Install the isolated Northline fixtures and their OpenShell search worker."""
import base64
import json
import os
import secrets

import yaml
from conformance import Tenant
from lab_deploy import MANIFESTS, ORIGIN, ensure_secret
from lab_keycloak import stored
from lab_load import apply
from lab_openshell import initialize_profile, install_runner
from lab_run import NAMESPACE, kubectl

SEARCH_ARCHIVE = "10.0.0.206:5443/brokkr/openshell-worker@sha256:a9e6cfde0ffc4cdb7fb49da5156488911fd194c73d81d5ccef3dd570cc72204e"
POOL = "openshell-northline"
WORKER = "northline-search"
FIXTURE = MANIFESTS / "construction"
SERVICES = {"field": "northline", "crm": "northline-crm", "docs": "northline-documents"}


def fixture():
    ensure_secret("northline-db", {k: secrets.token_urlsafe(32).encode() for k in ("owner", "reader")})
    apply({"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "northline-seed", "namespace": NAMESPACE},
           "data": {"seed.sql": (FIXTURE / "seed.sql").read_text()}})
    kubectl("apply", "-f", str(FIXTURE / "lab.yaml"))
    manifests = list(yaml.safe_load_all((FIXTURE / "lab.yaml").read_text()))
    template = next(m for m in manifests if m["kind"] == "Deployment")["spec"]["template"]["spec"]["containers"][1]
    for source in ["crm", "documents"]:
        name = "northline-" + source
        labels = {"app": name}
        meta = {"name": name, "namespace": NAMESPACE}
        apply({"apiVersion": "v1", "kind": "ConfigMap", "metadata": meta,
               "data": {f.name: f.read_text() for f in (FIXTURE / source).iterdir() if f.is_file()}})
        container = {**template, "env": [{"name": "NORTHLINE_SOURCE", "value": source}],
                     "volumeMounts": [{"name": "records", "mountPath": "/records", "readOnly": True}]}
        apply({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": meta, "spec": {
            "replicas": 1, "selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels},
            "spec": {"automountServiceAccountToken": False, "containers": [container],
                     "volumes": [{"name": "records", "configMap": {"name": name}}]}}}})
        apply({"apiVersion": "v1", "kind": "Service", "metadata": meta,
               "spec": {"selector": labels, "ports": [{"port": 8080}]}})
        apply({"apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy", "metadata": meta,
               "spec": {"podSelector": {"matchLabels": labels}, "policyTypes": ["Ingress"],
                        "ingress": [{"from": [{"podSelector": {"matchLabels": {"app": WORKER}}}],
                                     "ports": [{"port": 8080, "protocol": "TCP"}]}]}})
    for service in SERVICES.values():
        kubectl("rollout", "status", "deploy/" + service, "--timeout=3m")


def worker(tenant):
    identity = POOL + "-identity"
    if not kubectl("get", "secret", identity, "--ignore-not-found", "-o", "name", capture_output=True).stdout:
        raw = kubectl("exec", "-i", "deploy/openshell-vm", "-c", "runner", "--", "env", "-u", "BROKKR_RUNNER_IDENTITY",
                      "BROKKR_ORG=octo", "BROKKR_URL="+ORIGIN, "brokkr-worker", "enroll",
                      input=tenant.registration()+"\n", capture_output=True).stdout
        json.loads(raw)
        ensure_secret(identity, {"identity.json": raw.encode()})
    config = MANIFESTS / "openshell"
    model = yaml.safe_load((config / "review-model.yaml").read_text())
    model["environment"]["HACKMAN_EVIDENCE_FORMAT"] = "records-v1"
    opencode = json.loads(model["environment"]["OPENCODE_CONFIG_CONTENT"])
    agent = opencode["agent"]["analyst"]
    agent["prompt"] = "Investigate questions using the data-source tools named in the supplied skill. Read each relevant source before answering. Cite the original record IDs."
    opencode["mcp"] = {}
    policy = yaml.safe_load((config / "ci.yaml").read_text())
    for key, service in SERVICES.items():
        host = service + ".brokkr-lab.svc.cluster.local"
        opencode["mcp"][key] = {"type": "remote", "url": "http://" + host + ":8080/mcp", "oauth": False}
        agent["permission"][key + "_*"] = "allow"
        policy["network_policies"][key] = {"endpoints": [{"host": host, "port": 8080, "protocol": "rest",
            "enforcement": "enforce", "rules": [{"allow": {"method": "POST", "path": "/mcp"}}]}],
            "binaries": model["network_policy"]["binaries"]}
    model["environment"]["OPENCODE_CONFIG_CONTENT"] = json.dumps(opencode, separators=(",", ":"))
    initialize_profile(tenant, identity, policy, model, WORKER)
    doc = tenant.call("/sandbox-policies")
    client = json.loads(stored(identity, "identity.json"))["client"]
    profile = doc["governance"]["agents"][client]
    environment = profile["sandbox"].setdefault("environment", {})
    changes = profile["labels"].get("dataset") != "northline"
    profile["labels"]["dataset"] = "northline"
    if environment.pop("HACKMAN_EVIDENCE_POLICY", None) is not None:
        # Migrate the original lab profile while preserving operator model and tool settings.
        installed = json.loads(environment["OPENCODE_CONFIG_CONTENT"])
        analyst = installed["agent"]["analyst"]
        suffix = " Consult field operations, crm_contacts and docs_contracts before concluding this cross-source investigation."
        if analyst.get("prompt", "").endswith(suffix):
            analyst["prompt"] = analyst["prompt"].removesuffix(suffix)
            environment["OPENCODE_CONFIG_CONTENT"] = json.dumps(installed, separators=(",", ":"))
        changes = True
    if environment.get("HACKMAN_EVIDENCE_FORMAT") != "records-v1":
        environment["HACKMAN_EVIDENCE_FORMAT"] = "records-v1"
        changes = True
    if changes:
        tenant.call("/sandbox-policies", "PUT", doc)
    cache = yaml.safe_load((config / "image-cache.yaml").read_text())
    cache["metadata"]["name"] = "northline-image-cache"
    apply(cache)
    install_runner(WORKER, identity, cache["metadata"]["name"], config, archive=SEARCH_ARCHIVE)
    kubectl("rollout", "status", "deploy/"+WORKER, "--timeout=8m")


def route_search():
    secret = json.loads(kubectl("get", "secret", "brokkr-config", "-o", "json", capture_output=True).stdout)
    cfg = json.loads(base64.b64decode(secret["data"]["config.json"]))
    org = cfg["organizations"]["octo"]
    if org.get("search_runner_pool") == POOL:
        return
    org["search_runner_pool"] = POOL
    patch = [{"op": "test", "path": "/metadata/resourceVersion", "value": secret["metadata"]["resourceVersion"]},
             {"op": "replace", "path": "/data/config.json",
              "value": base64.b64encode(json.dumps(cfg).encode()).decode()}]
    kubectl("patch", "secret", "brokkr-config", "--type=json", "--patch-file=/dev/stdin",
            input=json.dumps(patch), capture_output=True)
    kubectl("rollout", "restart", "deploy/brokkr")
    kubectl("rollout", "status", "deploy/brokkr", "--timeout=4m")


if __name__ == "__main__":
    os.environ["BROKKR_URL"] = ORIGIN
    admin = json.loads(stored("brokkr-config", "config.json"))["organizations"]["octo"]["admin_token"]
    fixture()
    worker(Tenant("octo", admin, pool=POOL))
    route_search()
