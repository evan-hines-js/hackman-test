"""Install the workflow listener next to a loopback-only OpenShell VM gateway."""
import base64
import hashlib
import json
import os

import yaml

from conformance import Tenant
from lab_deploy import MANIFESTS, ORIGIN
from lab_playlet_load import identity_secret
from lab_load import apply
from lab_run import NAMESPACE, kubectl

from playlet_pool import NAME, gateway_config, pod_spec, worker_profile


def initialize_profile(tenant, secret, policy, model, name):
    raw = kubectl("get", "secret", secret, "-o", r"jsonpath={.data.identity\.json}", capture_output=True).stdout
    agent = json.loads(base64.b64decode(raw))["client"]
    path = "/sandbox-policies"
    current = tenant.call(path)
    registry = current["governance"]
    if agent in registry["workers"]:
        labels = registry["workers"][agent]["labels"]
        if "name" not in labels:
            labels["name"] = name
            tenant.call(path, "PUT", current)
        return
    registry["workers"][agent] = worker_profile(policy, name, model)
    if current["revision"] is None:
        registry["policies"]["lab-approval"] = {"selector": {"env": "lab"}, "requires": {"/approval_mode": "manual"}}
    tenant.call(path, "PUT", current)


def set_workspace_default():
    secret = json.loads(kubectl("get","secret","brokkr-config","-o","json",capture_output=True).stdout)
    config = json.loads(base64.b64decode(secret["data"]["config.json"]))
    org = config["organizations"]["octo"]
    if org.get("default_runner_pool") == "playlet-ci":
        return
    org["default_runner_pool"] = "playlet-ci"
    patch = [{"op":"test","path":"/metadata/resourceVersion","value":secret["metadata"]["resourceVersion"]},
             {"op":"replace","path":"/data/config.json","value":base64.b64encode(json.dumps(config).encode()).decode()}]
    kubectl("patch","secret","brokkr-config","--type=json","--patch-file=/dev/stdin",input=json.dumps(patch),capture_output=True)
    kubectl("rollout","restart","deploy/brokkr")
    kubectl("rollout","status","deploy/brokkr","--timeout=180s")


def install():
    os.environ["BROKKR_URL"] = ORIGIN
    raw = kubectl("get", "secret", "brokkr-config", "-o", r"jsonpath={.data.config\.json}", capture_output=True).stdout
    admin = json.loads(base64.b64decode(raw))["organizations"]["octo"]["admin_token"]
    tenant = Tenant("octo", admin, pool="playlet-ci")
    config = MANIFESTS/"openshell"
    kubectl("apply", "-f", str(config/"model.yaml"))
    apply({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":NAME,"namespace":NAMESPACE},
           "data":gateway_config(config)})
    names = [NAME, NAME+"-2", NAME+"-3"]
    for index, name in enumerate(names, 1):
        suffix = "" if index == 1 else f"-{index}"
        secret = identity_secret(tenant, "playlet-ci"+suffix)
        cache = yaml.safe_load((config/"image-cache.yaml").read_text())
        cache["metadata"]["name"] += suffix
        apply(cache)
        initialize_profile(tenant, secret, yaml.safe_load((config/"ci.yaml").read_text()), yaml.safe_load((config/"review-model.yaml").read_text()), name)
        install_runner(name, secret, cache["metadata"]["name"], config)
    for name in names:
        kubectl("rollout", "status", "deploy/" + name, "--timeout=15m")
    set_workspace_default()


def install_runner(name, secret, cache_name, config, *, grace_seconds=660):
    meta = {"name": name, "namespace": NAMESPACE}
    labels = {"app": name}
    spec = pod_spec({"secret": {"secretName": secret, "defaultMode": 0o440}},
                    {"persistentVolumeClaim": {"claimName": cache_name}}, grace_seconds)
    apply({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": meta, "spec": {"replicas": 1,
           "strategy": {"type": "Recreate"}, "selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels, "annotations": {"brokkr.io/gateway-config": hashlib.sha256(json.dumps(gateway_config(config), sort_keys=True).encode()).hexdigest()}}, "spec": spec}}})


if __name__ == "__main__":
    install()
