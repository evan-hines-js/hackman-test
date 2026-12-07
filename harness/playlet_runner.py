"""Provision a disposable Playlet runner under a profile owned by the lab operator."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import subprocess
import time
from urllib.error import HTTPError
from uuid import UUID, uuid4

from playlet_pool import pod_spec, worker_profile


def assign(tenant, client, profile):
    for attempt in range(10):
        doc = tenant.call("/sandbox-policies")
        workers = doc["governance"]["workers"]
        if profile is None:
            if workers.pop(client, None) is None:
                return
        else:
            workers[client] = profile
        try:
            tenant.call("/sandbox-policies", "PUT", doc)
            return
        except HTTPError as error:
            if error.code != 409 or attempt == 9:
                raise
            time.sleep(0.1 * (attempt + 1))


def registered(lines):
    for line in lines.splitlines():
        if line.startswith("Registered "):
            return str(UUID(line.removeprefix("Registered ")))


@contextmanager
def local(tenant, token):
    env = {k: os.environ[k] for k in ("PATH", "HOME", "OPENSHELL_GATEWAY_ENDPOINT") if k in os.environ}
    env.update(BROKKR_URL=tenant.origin, BROKKR_ORG=tenant.org)
    with subprocess.Popen([os.environ.get("BROKKR_WORKER", "brokkr-worker")], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, env=env, text=True, start_new_session=True) as process:
        try:
            process.stdin.write(token + "\n")
            process.stdin.close()
            yield process
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()


@contextmanager
def kubernetes(tenant, token):
    from lab_run import kubectl, runner_metadata
    name = "playlet-" + uuid4().hex[:12]
    meta = runner_metadata(name, {"app": "conformance-runner", "brokkr.io/backend": "playlet"})
    spec = pod_spec({"secret": {"secretName": name, "defaultMode": 0o440}}, {"emptyDir": {}}, 30)
    gateway = spec["initContainers"][0]
    if cache := os.getenv("BROKKR_QUALIFICATION_IMAGE_CACHE_CLAIM"):
        spec["volumes"].append({"name": "image-cache", "persistentVolumeClaim": {"claimName": cache}})
        # OpenShell atomically renames staged disks into the per-job VM state.
        # Seed that filesystem before startup so staging and publication share a mount.
        spec["initContainers"].insert(0, {
            "name": "seed-images", "image": gateway["image"], "securityContext": gateway["securityContext"],
            "command": ["sh", "-ec", """umask 077
mkdir -p /state/vm/images
for image in /seed/sandbox-bootstrap-rootfs-* /seed/sandbox-prepared-rootfs-*; do
  [ -d "$image" ] || continue
  cp -R --reflink=auto --sparse=always "$image" /state/vm/images/
done"""],
            "volumeMounts": [{"name": "state", "mountPath": "/state"},
                             {"name": "image-cache", "mountPath": "/seed", "readOnly": True}],
        })
    # The gateway's KVM resource request restricts placement to nodes serving the device.
    spec["nodeSelector"] = {"kubernetes.io/arch": "amd64", "pledge.io/workers": "true"}
    gateway["resources"]["requests"]["ephemeral-storage"] = "6Gi"
    spec["topologySpreadConstraints"] = [{
        "topologyKey": "kubernetes.io/hostname", "maxSkew": 2, "whenUnsatisfiable": "DoNotSchedule",
        "labelSelector": {"matchLabels": meta["labels"]},
    }]
    listener = spec["containers"][0]
    listener["command"] = ["sh", "-ec", "exec brokkr-worker < /identity/registration"]
    listener["env"] = [v for v in listener["env"] if v["name"] != "BROKKR_RUNNER_IDENTITY"]
    listener["env"].extend([{"name": "BROKKR_URL", "value": tenant.origin}, {"name": "BROKKR_ORG", "value": tenant.org}])
    spec["restartPolicy"] = "Never"
    secret = {"apiVersion": "v1", "kind": "Secret", "metadata": meta, "stringData": {"registration": token}}
    pod = {"apiVersion": "v1", "kind": "Pod", "metadata": meta, "spec": spec}
    kubectl("create", "-f", "-", input=json.dumps(secret), capture_output=True)
    try:
        kubectl("create", "-f", "-", input=json.dumps(pod), capture_output=True)
        try:
            yield name
        finally:
            kubectl("delete", "pod", name, "--ignore-not-found", "--timeout=2m", stdout=-3)
    finally:
        kubectl("delete", "secret", name, "--ignore-not-found", stdout=-3)


def identity(handle):
    if isinstance(handle, subprocess.Popen):
        if select.select([handle.stdout], [], [], 45)[0]:
            client = registered(handle.stdout.readline())
            if client:
                return client
    else:
        from lab_run import kubectl
        end = time.monotonic() + 300
        while time.monotonic() < end:
            pod = json.loads(kubectl("get", "pod", handle, "-o", "json", capture_output=True).stdout)
            states = pod.get("status", {}).get("containerStatuses", [])
            if any("terminated" in c["state"] for c in states):
                raise RuntimeError(f"{handle} exited during enrollment")
            if any("running" in c["state"] for c in states):
                client = registered(kubectl("logs", handle, "-c", "runner", capture_output=True).stdout)
                if client:
                    return client
            time.sleep(1)
    raise TimeoutError("Playlet listener did not register")


@contextmanager
def runner(tenant, bad_token):
    token = "invalid-test-token" if bad_token else tenant.registration()
    launch = kubernetes if os.getenv("BROKKR_KUBERNETES") == "1" and not os.getenv("BROKKR_WORKER") else local
    with launch(tenant, token) as handle:
        if bad_token:
            yield handle
            return
        client = identity(handle)
        policy = json.loads(Path(os.environ["BROKKR_QUALIFICATION_POLICY"]).read_text())
        assign(tenant, client, worker_profile(policy, tenant.pool))
        try:
            yield handle
        finally:
            assign(tenant, client, None)
