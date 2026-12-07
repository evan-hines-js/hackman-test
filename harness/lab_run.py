"""Launch Hackman and the unmodified Actions runner in a disposable Pledge lab pod."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import subprocess
import tempfile
from threading import Thread

from conformance import Tenant
from watch_run import watch

ROOT = Path(__file__).absolute().parents[1]
LAB = ROOT.parent / "pledge-lab"
NAMESPACE = "brokkr-lab"
REGISTRY = "10.0.0.206:5443"
CONFIG = "/etc/brokkr/config.json"
KUBE = ["kubectl", "--kubeconfig", str(Path.home() / ".config/pledge/lab/pledge-kubeconfig.yaml"),
        "--context", "pledge", "--namespace", NAMESPACE]


if os.environ.get("KUBERNETES_SERVICE_HOST"):
    KUBE = ["kubectl", "--namespace", NAMESPACE]


def checkout_origin():
    # VM guests resolve the cluster DNS name without a pod's namespace search suffix.
    return f"http://checkout-git.{NAMESPACE}.svc.cluster.local:3000"


def runner_metadata(name, labels):
    meta = {"name": name, "namespace": NAMESPACE, "labels": labels}
    if uid := os.environ.get("QUALIFICATION_POD_UID"):
        meta["ownerReferences"] = [{"apiVersion": "v1", "kind": "Pod", "name": os.environ["QUALIFICATION_POD"], "uid": uid}]
    return meta


def kubectl(*args, **kwargs):
    return subprocess.run([*KUBE, *args], check=True, text=True, **kwargs)


def build_image(name, context, dockerfile, extra=()):
    tag = f"{REGISTRY}/brokkr/{name}:lab"
    with tempfile.TemporaryDirectory() as tmp:
        metadata = Path(tmp) / "image.json"
        subprocess.run(["docker", "buildx", "build", "--platform", "linux/amd64", "--push",
                        "--metadata-file", str(metadata), "-t", tag, "-f", str(dockerfile),
                        *extra, str(context)], check=True)
        digest = json.loads(metadata.read_text())["containerimage.digest"]
    if not re.fullmatch("sha256:[0-9a-f]{64}", digest):
        raise ValueError("registry image digest missing")
    return tag.rsplit(":", 1)[0] + "@" + digest


def manifest(name, server, runner):
    return {
        "apiVersion":"v1", "kind":"Pod", "metadata":{"name":name, "namespace":NAMESPACE},
        "spec":{
            "nodeSelector":{"pledge.io/workers":"true", "kubernetes.io/arch":"amd64"},
            "restartPolicy":"Never", "automountServiceAccountToken":False,
            "securityContext":{"seccompProfile":{"type":"RuntimeDefault"},
                               "sysctls":[{"name":"net.ipv4.ip_unprivileged_port_start","value":"0"}]},
            "volumes":[{"name":"config","secret":{"secretName":name}}],
            "containers":[
                {"name":"broker","image":server,"args":["dev",CONFIG],
                 "securityContext":{"runAsNonRoot":True,"runAsUser":65532,"allowPrivilegeEscalation":False,
                                    "capabilities":{"drop":["ALL"]}},
                 "resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"memory":"512Mi"}},
                 "volumeMounts":[{"name":"config","mountPath":"/etc/brokkr","readOnly":True}],
                 "readinessProbe":{"exec":{"command":["curl","-fsS","http://127.0.0.1/health"]},
                                   "periodSeconds":2,"timeoutSeconds":2}},
                {"name":"github-runner","image":runner,"command":["bash","-ec"],
                 "args":["until test -f /tmp/brokkr-registration; do sleep 1; done\n"
                         "export RUNNER_TOKEN=$(cat /tmp/brokkr-registration)\n"
                         "rm /tmp/brokkr-registration\nexec /home/runner/entrypoint.sh"],
                 "env":[{"name":"BROKKR_URL","value":"http://127.0.0.1/octo"},
                        {"name":"RUNNER_NAME","value":name}],
                 "securityContext":{"allowPrivilegeEscalation":False,"capabilities":{"drop":["ALL"]}},
                 "resources":{"requests":{"cpu":"100m","memory":"256Mi"},"limits":{"memory":"1Gi"}}},
            ],
        },
    }


@contextlib.contextmanager
def created(obj):
    kubectl("create", "-f", "-", input=json.dumps(obj))
    try:
        yield
    finally:
        kubectl("delete", obj["kind"], obj["metadata"]["name"], "--ignore-not-found", "--wait=false")


@contextlib.contextmanager
def forwarding(name):
    process = subprocess.Popen([*KUBE, "port-forward", "--address=127.0.0.1", "pod/" + name, ":80"],
                               stdout=subprocess.PIPE, text=True)
    try:
        line = process.stdout.readline().strip()
        ready = re.fullmatch(r"Forwarding from 127\.0\.0\.1:(\d+) -> 80", line)
        if not ready:
            raise RuntimeError(f"port-forward failed: {line}")
        # kubectl writes a line per forwarded connection, including browser refreshes.
        def drain():
            for _ in process.stdout:
                pass
        Thread(target=drain, daemon=True).start()
        yield ready[1]
    finally:
        process.terminate()
        process.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--render", action="store_true", help="render the Pod manifest offline")
    args = parser.parse_args()
    if args.render:
        print(json.dumps(manifest("brokkr-example", REGISTRY+"/brokkr/server:lab",
                                  REGISTRY+"/brokkr/stock-runner:lab"),indent=2))
        return
    if not LAB.is_dir():
        raise RuntimeError("expected sibling pledge-lab checkout")
    kubectl("--request-timeout=5s", "get", "--raw=/readyz")
    name = "brokkr-" + secrets.token_hex(6)
    server = build_image("server", ROOT, ROOT / "harness/stack/Dockerfile",
                         ["--build-context", "pledge=" + str(ROOT.parent / "pledge"), "--build-context", "playlet=" + str(ROOT.parent / "playlet")])
    upstream = ROOT.parent / "brokkr/brokkr/harness"
    with tempfile.TemporaryDirectory() as tmp:
        for file in ["Dockerfile", "entrypoint.sh"]:
            shutil.copy2(upstream / file, Path(tmp) / file)
        runner = build_image("stock-runner", tmp, Path(tmp)/"Dockerfile")
    if not kubectl("get","namespace",NAMESPACE,"--ignore-not-found","-o","name",capture_output=True).stdout.strip():
        kubectl("create", "namespace", NAMESPACE)
    admin = secrets.token_hex(32)
    cfg = {"listen":"127.0.0.1:80","public_url":"http://127.0.0.1","signing_key":secrets.token_hex(32),
           "organizations":{"octo":{"admin_token":admin}}}
    secret = {"apiVersion":"v1","kind":"Secret","metadata":{"name":name,"namespace":NAMESPACE},
              "stringData":{"config.json":json.dumps(cfg)}}
    with created(secret), created(manifest(name, server, runner)):
        kubectl("wait","--for=condition=Ready","pod/"+name,"--timeout=300s")
        with forwarding(name) as port:
            origin = "http://127.0.0.1:" + port
            os.environ.update(BROKKR_URL="http://127.0.0.1", BROKKR_ADMIN_URL=origin)
            tenant = Tenant("octo", admin)
            token = kubectl("exec",name,"-c","broker","--","brokkr","view-token",CONFIG,"octo",port,
                            capture_output=True).stdout.strip()

            @contextlib.contextmanager
            def start_runner():
                registration = tenant.call("/registration-token","POST")["token"]
                kubectl("exec","-i",name,"-c","github-runner","--","bash","-ec",
                        "umask 077; cat > /tmp/brokkr-token; mv /tmp/brokkr-token /tmp/brokkr-registration",
                        input=registration)
                yield

            try:
                watch(tenant, origin, token, start_runner, name)
            except Exception:
                kubectl("get","pod",name,"-o","wide")
                raise
            print("Verified the stock runner's greeting. Dashboard stays open until Ctrl-C.", flush=True)
            signal.pause()


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        pass
