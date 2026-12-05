"""Start one native listener on the machine that owns the hypervisor."""
from contextlib import contextmanager
import json
import os
import signal
import subprocess


@contextmanager
def local(tenant, token):
    env = {key: os.environ[key] for key in
           ("PATH", "HOME", "BROKKR_VM", "BROKKR_GUEST_IMAGE", "BROKKR_GUEST_NETWORK",
            "BROKKR_GUEST_GIT_MIRROR", "BROKKR_KRUN_LIBRARY_PATH") if key in os.environ}
    env.update(BROKKR_URL=tenant.origin, BROKKR_ORG=tenant.org)
    process = subprocess.Popen([os.environ.get("BROKKR_WORKER", "brokkr-worker")], env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
                               start_new_session=True)
    try:
        process.stdin.write(token + "\n")
        process.stdin.close()
        yield process
    finally:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait()
        process.stdout.close()


def pod_spec(image, origin, org, secret, *, persistent=False):
    key = "identity.json" if persistent else "registration"
    file = "/var/run/brokkr/" + key
    env = {"BROKKR_URL": origin, "BROKKR_ORG": org, "BROKKR_GUEST_NETWORK": "inet",
           "BROKKR_GUEST_IMAGE": "/usr/local/share/brokkr/root.qcow2",
           "BROKKR_VM": "/usr/local/bin/brokkr-vm", "BROKKR_KRUN_LIBRARY_PATH": "/usr/local/lib"}
    if persistent:
        env["BROKKR_RUNNER_IDENTITY"] = file
        command = ["brokkr-worker"]
    else:
        command = ["sh", "-ec", 'exec brokkr-worker < "$1"', "enroll", file]
    container = {"name": "runner", "image": image, "command": command,
                 "env": [{"name": k, "value": v} for k, v in env.items()],
                 "securityContext": {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True,
                                     "capabilities": {"drop": ["ALL"]}},
                 "resources": {"requests": {"cpu": "250m", "memory": "384Mi"},
                               "limits": {"devic.es/brokkr-kvm": "1", "memory": "1400Mi"}},
                 "volumeMounts": [{"name": "scratch", "mountPath": "/tmp"},
                                  {"name": "auth", "mountPath": "/var/run/brokkr", "readOnly": True}]}
    return {"restartPolicy": "Always" if persistent else "Never", "terminationGracePeriodSeconds": 3,
            "automountServiceAccountToken": False,
            "securityContext": {"seccompProfile": {"type": "RuntimeDefault"}, "runAsNonRoot": True,
                                "runAsUser": 65532, "fsGroup": 65532, "supplementalGroups": [993]},
            "volumes": [{"name": "scratch", "emptyDir": {"sizeLimit": "3Gi"}},
                        {"name": "auth", "secret": {"secretName": secret, "defaultMode": 0o440}}],
            "containers": [container]}


@contextmanager
def runner(tenant, bad_token):
    token = "invalid-test-token" if bad_token else tenant.registration()
    if os.getenv("BROKKR_KUBERNETES") != "1" or os.getenv("BROKKR_WORKER"):
        with local(tenant, token) as process:
            yield process
        return
    from uuid import uuid4
    from lab_run import NAMESPACE, kubectl
    image = os.getenv("BROKKR_KRUN_IMAGE") or kubectl(
        "get", "configmap", "krun-image", "-o", "jsonpath={.data.image}", capture_output=True).stdout
    name = "krun-" + uuid4().hex[:12]
    meta = {"name": name, "namespace": NAMESPACE, "labels": {"app": "conformance-runner", "brokkr.io/backend": "libkrun"}}
    secret = {"apiVersion": "v1", "kind": "Secret", "metadata": meta, "stringData": {"registration": token}}
    pod = {"apiVersion": "v1", "kind": "Pod", "metadata": meta,
           "spec": pod_spec(image, tenant.origin, tenant.org, name)}
    kubectl("create", "-f", "-", input=json.dumps(secret), capture_output=True)
    try:
        kubectl("create", "-f", "-", input=json.dumps(pod), capture_output=True)
        try:
            yield name
        finally:
            kubectl("delete", "pod", name, "--ignore-not-found", "--wait=true", "--timeout=45s", stdout=-3)
    finally:
        kubectl("delete", "secret", name, "--ignore-not-found", stdout=-3)
