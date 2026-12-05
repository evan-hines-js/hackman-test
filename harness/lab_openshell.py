"""Install the workflow listener next to a loopback-only OpenShell VM gateway."""
import base64
import hashlib
import json
import os

import yaml

from conformance import Tenant
from lab_deploy import MANIFESTS, ORIGIN
from lab_krun import identity_secret
from lab_load import apply
from lab_run import NAMESPACE, kubectl

NAME = "openshell-vm"
IMAGE = "10.0.0.206:5443/brokkr/openshell-worker@sha256:7e545c5255fd7e9536124897386e2525b5f74ec9054b11d4b1b0a9687b9b83bc"
LISTENER = "10.0.0.206:5443/brokkr/openshell-worker@sha256:3cf4147ccf43923031b9c0456556e52c8db29026357ea9a901f8e784af22845c"
ARCHIVE = "10.0.0.206:5443/brokkr/openshell-worker@sha256:55775f7367777235f0e60719cf2efa32175e373839ce23ffe783766367ee8df8"
GUEST = "/usr/local/share/brokkr/agent-rootfs.tar.gz"
ENDPOINT = "http://127.0.0.1:17670"


def environment(values):
    return [{"name": key, "value": value} for key, value in values.items()]


def initialize_profile(tenant, secret, policy, model, name, *, service, workflow_steps):
    raw = kubectl("get", "secret", secret, "-o", r"jsonpath={.data.identity\.json}", capture_output=True).stdout
    agent = json.loads(base64.b64decode(raw))["client"]
    path = "/sandbox-policies"
    current = tenant.call(path)
    registry = current["governance"]
    if agent in registry["agents"]:
        labels = registry["agents"][agent]["labels"]
        if "name" not in labels:
            labels["name"] = name
            tenant.call(path, "PUT", current)
        return
    policy.setdefault("network_policies", {})["review_model"] = model["network_policy"]
    registry["agents"][agent] = {
        "labels": {"env": "lab", "name": name},
        "sandbox": {"source": {"rootfs_archive": "agent-rootfs.tar.gz"}, "workflow_steps": workflow_steps,
                    "tasks": {service: {"program": "/usr/local/bin/node", "args": ["/opt/brokkr/agent.mjs"], "output": "report"}},
                    "policy": policy, "approval_mode": "manual", "environment": {"OPENCODE_CONFIG_CONTENT": json.dumps(model["opencode"], separators=(",", ":"))}},
    }
    if current["revision"] is None:
        registry["policies"]["lab-approval"] = {"selector": {"env": "lab"}, "requires": {"/approval_mode": "manual"}}
    tenant.call(path, "PUT", current)


def set_workspace_default():
    secret = json.loads(kubectl("get","secret","brokkr-config","-o","json",capture_output=True).stdout)
    config = json.loads(base64.b64decode(secret["data"]["config.json"]))
    org = config["organizations"]["octo"]
    if org.get("default_runner_pool") == "openshell-ci":
        return
    org["default_runner_pool"] = "openshell-ci"
    patch = [{"op":"test","path":"/metadata/resourceVersion","value":secret["metadata"]["resourceVersion"]},
             {"op":"replace","path":"/data/config.json","value":base64.b64encode(json.dumps(config).encode()).decode()}]
    kubectl("patch","secret","brokkr-config","--type=json","--patch-file=/dev/stdin",input=json.dumps(patch),capture_output=True)
    kubectl("rollout","restart","deploy/brokkr")
    kubectl("rollout","status","deploy/brokkr","--timeout=180s")


def install():
    os.environ["BROKKR_URL"] = ORIGIN
    raw = kubectl("get", "secret", "brokkr-config", "-o", r"jsonpath={.data.config\.json}", capture_output=True).stdout
    admin = json.loads(base64.b64decode(raw))["organizations"]["octo"]["admin_token"]
    tenant = Tenant("octo", admin, pool="openshell-ci")
    config = MANIFESTS/"openshell"
    kubectl("apply", "-f", str(config/"model.yaml"))
    apply({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":NAME,"namespace":NAMESPACE},
           "data":{"gateway.toml":(config/"gateway.toml").read_text()}})
    names = [NAME, NAME+"-2", NAME+"-3"]
    for index, name in enumerate(names, 1):
        suffix = "" if index == 1 else f"-{index}"
        secret = identity_secret(tenant, "openshell-ci"+suffix)
        cache = yaml.safe_load((config/"image-cache.yaml").read_text())
        cache["metadata"]["name"] += suffix
        apply(cache)
        initialize_profile(tenant, secret, yaml.safe_load((config/"ci.yaml").read_text()), yaml.safe_load((config/"review-model.yaml").read_text()), name, service="review-change", workflow_steps=True)
        install_runner(name, secret, cache["metadata"]["name"], config)
    for name in names:
        kubectl("rollout", "status", "deploy/" + name, "--timeout=15m")
    set_workspace_default()


def install_runner(name, secret, cache_name, config, *, grace_seconds=660):
    meta = {"name": name, "namespace": NAMESPACE}
    labels = {"app": name}
    security = {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}}
    gateway = {"name": "gateway", "image": IMAGE, "securityContext": security,
               "command": ["/bin/sh", "-ec", """mkdir -p /state/vm /staging/archives
chmod 700 /staging/archives
cp /config/gateway.toml /state/gateway.toml && chmod 600 /state/gateway.toml
if [ ! -f /state/tls/jwt/signing.pem ]; then
  openshell-gateway generate-certs --output-dir /state/tls --server-san localhost --server-san host.openshell.internal >/dev/null
fi
exec openshell-gateway --config /state/gateway.toml --bind-address 127.0.0.1 --db-url 'sqlite:/state/gateway.db?mode=rwc' --port 17670 --compute-driver vm --disable-tls"""],
               "env": environment({"HOME": "/state", "OPENSHELL_GATEWAY_ENDPOINT": ENDPOINT}),
               "resources": {"requests": {"cpu": "250m", "memory": "512Mi"}, "limits": {"devic.es/brokkr-kvm": "1", "memory": "5Gi"}},
               "volumeMounts": [{"name": "state", "mountPath": "/state"}, {"name": "gateway-tmp", "mountPath": "/tmp"},
                                {"name": "config", "mountPath": "/config", "readOnly": True}]}
    gateway["readinessProbe"] = {"exec": {"command": ["openshell", "sandbox", "list"]}, "periodSeconds": 5, "timeoutSeconds": 4}
    listener = {"name": "runner", "image": LISTENER, "securityContext": security, "command": ["/bin/sh", "-ec", "until openshell sandbox list >/dev/null 2>&1; do sleep 1; done; exec brokkr-worker"],
                "env": environment({"HOME": "/tmp", "BROKKR_RUNNER_IDENTITY": "/identity/identity.json",
                                    "OPENSHELL_GATEWAY_ENDPOINT": ENDPOINT}),
                "volumeMounts": [{"name": "listener-tmp", "mountPath": "/tmp"}, {"name": "identity", "mountPath": "/identity", "readOnly": True}]}
    staging = {"name": "staging", "mountPath": "/staging"}
    gateway["volumeMounts"].append(staging)
    listener["volumeMounts"].extend([staging, {"name": "rootfs", "mountPath": "/usr/local/share/brokkr", "readOnly": True}])
    extract = {"name": "install-rootfs", "image": ARCHIVE, "securityContext": security,
               "command": ["cp", GUEST, "/out/agent-rootfs.tar.gz"],
               "volumeMounts": [{"name": "rootfs", "mountPath": "/out"}]}
    # Kubernetes shuts down restartable init containers after the listener has drained.
    gateway["restartPolicy"] = "Always"
    gateway["startupProbe"] = {**gateway["readinessProbe"], "failureThreshold": 36}
    spec = {"terminationGracePeriodSeconds": grace_seconds, "initContainers": [extract, gateway], "automountServiceAccountToken": False, "securityContext": {"runAsNonRoot": True, "runAsUser": 65532,
            "fsGroup": 65532, "supplementalGroups": [993], "seccompProfile": {"type": "RuntimeDefault"}},
            "containers": [listener], "volumes": [{"name":"state","persistentVolumeClaim":{"claimName":cache_name}}, {"name":"staging","emptyDir":{}}, {"name":"rootfs","emptyDir":{}},
            {"name": "gateway-tmp", "emptyDir": {"sizeLimit": "2Gi"}}, {"name": "listener-tmp", "emptyDir": {}},
            {"name": "identity", "secret": {"secretName": secret, "defaultMode": 0o440}}, {"name": "config", "configMap": {"name": NAME}}]}
    apply({"apiVersion": "apps/v1", "kind": "Deployment", "metadata": meta, "spec": {"replicas": 1,
           "strategy": {"type": "Recreate"}, "selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels, "annotations": {"brokkr.io/gateway-config": hashlib.sha256((config/"gateway.toml").read_bytes()).hexdigest()}}, "spec": spec}}})


if __name__ == "__main__":
    install()
