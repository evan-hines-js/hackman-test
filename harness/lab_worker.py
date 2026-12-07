"""Enroll the lab workspace runner once and reconcile its Kubernetes Deployment."""
import base64
import json

from conformance import api
from kube_runner import IMAGE
from lab_deploy import MANIFESTS, ORIGIN
from lab_run import NAMESPACE, kubectl

IDENTITY = "workspace-runner-identity"
FILES = (".runner", ".credentials", ".credentials_rsaparams")


def enroll(identity=IDENTITY, name="workspace-runner-enroll", runner_name="octo-workspace", pool=None):
    if kubectl("get", "secret", identity, "--ignore-not-found", "-o", "name", capture_output=True).stdout.strip():
        return
    pod = {"apiVersion": "v1", "kind": "Pod", "metadata": {"name": name, "namespace": NAMESPACE},
           "spec": {"automountServiceAccountToken": False, "restartPolicy": "Never", "activeDeadlineSeconds": 240,
                    "nodeSelector": {"pledge.io/workers": "true", "kubernetes.io/arch": "amd64"},
                    "containers": [{"name": "enroll", "image": IMAGE, "command": ["sleep", "240"],
                                    "securityContext": {"runAsNonRoot": True, "runAsUser": 1001,
                                                        "allowPrivilegeEscalation": False, "capabilities": {"drop": ["ALL"]}}}]}}
    kubectl("create", "-f", "-", input=json.dumps(pod))
    try:
        kubectl("wait", "--for=condition=Ready", "pod/" + name, "--timeout=120s")
        raw = kubectl("get", "secret", "brokkr-config", "-o", r"jsonpath={.data.config\.json}", capture_output=True).stdout
        admin = json.loads(base64.b64decode(raw))["organizations"]["octo"]["admin_token"]
        grant = api(ORIGIN + "/api/orgs/octo/registration-token", "POST", auth="Bearer " + admin, pool=pool)
        if grant.get("pool") != pool:
            raise RuntimeError("Broker did not bind the runner pool")
        token = grant["token"]
        script = ('set -eu; cd /home/runner; read -r token; ./config.sh --unattended --disableupdate '
                  '--url "$1/octo" --token "$token" --name "$2" --labels "$3"')
        kubectl("exec", "-i", name, "--", "bash", "-ec", script, "enroll", ORIGIN, runner_name, pool or "workspace",
                input=token + "\n", capture_output=True)
        data = {f: kubectl("exec", name, "--", "base64", "-w0", "/home/runner/" + f,
                           capture_output=True).stdout.strip() for f in FILES}
        kubectl("create", "-f", "-", input=json.dumps({"apiVersion": "v1", "kind": "Secret",
                "metadata": {"name": identity, "namespace": NAMESPACE}, "data": data}), capture_output=True)
    finally:
        kubectl("delete", "pod", name, "--ignore-not-found", "--wait=false")


if __name__ == "__main__":
    enroll()
    kubectl("apply", "-f", str(MANIFESTS / "runner.yaml"))
    kubectl("rollout", "status", "deployment/workspace-runner", "--timeout=120s")
