"""Install continuous load waves. The controller waits for a fully passing qualification."""
import base64
import hashlib
import json
from urllib import parse

from conformance import FIXTURES, api
from kube_runner import enable_docker
from lab_deploy import LAB_STATE, MANIFESTS, ORIGIN
from lab_run import NAMESPACE, ROOT, kubectl
from lab_worker import enroll


GENERAL_RUNNERS = 9


def apply(obj):
    kubectl("apply", "-f", "-", input=json.dumps(obj), capture_output=True)


def worker(name, pool):
    identity = name + "-identity"
    enroll(identity, name + "-enroll", name, pool)
    base = json.loads(kubectl("create", "--dry-run=client", "-f", str(MANIFESTS/"runner.yaml"),
                              "-o", "json", capture_output=True).stdout)
    base["metadata"]["name"] = name
    base["spec"]["selector"]["matchLabels"]["app"] = name
    template = base["spec"]["template"]
    template["metadata"]["labels"] = {"app": name, "brokkr.io/workload": "load-runner"}
    spec = template["spec"]
    spec["volumes"][0]["secret"]["secretName"] = identity
    if pool == "load-docker":
        runner = spec["containers"][0]
        runner["env"] = []
        enable_docker(spec, runner)
    apply(base)


def main():
    cfg = json.loads(base64.b64decode(kubectl("get", "secret", "brokkr-config", "-o",
                     r"jsonpath={.data.config\.json}", capture_output=True).stdout))
    auth = "Bearer " + cfg["organizations"]["octo"]["admin_token"]
    # Mount just this tenant's API credential. Keep it out of runner containers.
    obj = {"apiVersion":"v1","kind":"Secret","metadata":{"name":"load-submit","namespace":NAMESPACE},
           "data":{"authorization":base64.b64encode(auth.encode()).decode()}}
    kubectl("apply","--server-side","--field-manager=brokkr-load","-f","-",input=json.dumps(obj),capture_output=True)
    harness = ROOT/"harness"
    data = {p.name: p.read_text() for p in [harness/"load_wave.py", harness/"paired_load.py", harness/"conformance.py", harness/"workflow_fuzz.py", harness/"worker_chaos.py",
             harness/"expected.json", LAB_STATE/"git.json", *FIXTURES.glob("*.yaml")]}
    apply({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":"load-config","namespace":NAMESPACE},"data":data})
    for spec in json.loads(data["expected.json"]).values():
        for kind in ("secrets","variables"):
            for setting in spec.get(kind,[]):
                path = "/api/orgs/octo/"+kind+"/"+setting["name"]+"?"+parse.urlencode({"repo":"octo/load-fixtures"})
                api(ORIGIN+path, "PUT", {"value":setting["value"]}, auth)
    kubectl("apply","-f",str(MANIFESTS/"forge.yaml"))
    for i in range(1, GENERAL_RUNNERS + 1):
        worker(f"load-runner-{i}","load-general")
    worker("load-docker-runner","load-docker")
    kubectl("apply","-f",str(MANIFESTS/"load.yaml"))
    digest = hashlib.sha256(json.dumps(data,sort_keys=True).encode()).hexdigest()
    patch = {"spec":{"template":{"metadata":{"annotations":{"brokkr.io/load-config":digest}}}}}
    kubectl("patch","deployment","load-waves","--type=merge","-p",json.dumps(patch))
    kubectl("rollout","status","deployment/load-waves","--timeout=180s")


if __name__ == "__main__":
    main()
