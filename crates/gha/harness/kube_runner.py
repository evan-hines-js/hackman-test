"""Disposable upstream Actions runners in the isolated Hacksman lab namespace."""
from contextlib import contextmanager
import json
import time
from uuid import uuid4

from lab_run import NAMESPACE, kubectl

IMAGE="ghcr.io/actions/actions-runner:2.335.0@sha256:3f06bf70688f9d314884d5bde3e7403eaea257d9a5120a635f4b7788d3411bf2"


@contextmanager
def runner(tenant, *, bad_token=False, dind=False):
    name="runner-"+uuid4().hex[:12]
    reg="invalid-brokkr-test-token" if bad_token else tenant.registration()
    meta={"name":name,"namespace":NAMESPACE,"labels":{"app":"conformance-runner","brokkr.io/session":name}}
    secret={"apiVersion":"v1","kind":"Secret","metadata":meta,"stringData":{"registration":reg}}
    script='''set -eu
cd /home/runner
./config.sh --unattended --url "$BROKKR_URL" --token "$RUNNER_TOKEN" --name "$RUNNER_NAME" --labels harness --disableupdate
unset RUNNER_TOKEN
exec ./run.sh'''
    worker={"name":"runner","image":IMAGE,"command":["bash","-ec",script],
            "env":[{"name":"BROKKR_URL","value":tenant.origin+"/"+tenant.org},
                   {"name":"RUNNER_NAME","value":name},
                   {"name":"RUNNER_TOKEN","valueFrom":{"secretKeyRef":{"name":name,"key":"registration"}}}],
            "securityContext":{"allowPrivilegeEscalation":False,"capabilities":{"drop":["ALL"]}},
            "resources":{"requests":{"cpu":"100m","memory":"192Mi"},"limits":{"memory":"1536Mi"}}}
    spec={"restartPolicy":"Never","nodeSelector":{"pledge.io/workers":"true","kubernetes.io/arch":"amd64"},
          "automountServiceAccountToken":False,"containers":[worker],"terminationGracePeriodSeconds":2}
    if dind:
        enable_docker(spec, worker)
    pod={"apiVersion":"v1","kind":"Pod","metadata":meta,"spec":spec}
    kubectl("create","-f","-",input=json.dumps(secret),stdout=-3)
    try:
        kubectl("create","-f","-",input=json.dumps(pod),stdout=-3)
        try:
            yield name
        finally:
            kubectl("delete","pod",name,"--ignore-not-found","--wait=true","--timeout=45s",stdout=-3)
    finally:
        kubectl("delete","secret",name,"--ignore-not-found",stdout=-3)


def enable_docker(spec, worker):
    mounts=[{"name":"work","mountPath":"/home/runner/_work"},{"name":"docker-socket","mountPath":"/runner-docker"}]
    spec["securityContext"]={"fsGroup":1001}
    spec.setdefault("volumes", []).extend({"name":n,"emptyDir":{}} for n in ("work","docker-socket"))
    worker.setdefault("volumeMounts", []).extend(mounts)
    worker["env"].append({"name":"DOCKER_HOST","value":"unix:///runner-docker/docker.sock"})
    command = worker.get("args") or worker["command"]
    command[-1]="for i in {1..90}; do docker info >/dev/null 2>&1 && break; sleep 1; done\n"+command[-1]
    spec["containers"].append({"name":"dind","image":"docker:27-dind","command":["dockerd"],
        "args":["--host=unix:///runner-docker/docker.sock","--group=1001","--storage-driver=overlay2"],
        "securityContext":{"privileged":True},"volumeMounts":mounts,
        "resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"memory":"1Gi"}}})


def wait_exit(name):
    until=time.monotonic()+150
    while time.monotonic()<until:
        pod=json.loads(kubectl("get","pod",name,"-o","json",capture_output=True).stdout)
        for c in pod.get("status",{}).get("containerStatuses",[]):
            if c["name"]=="runner" and "terminated" in c["state"]:
                return int(c["state"]["terminated"]["exitCode"])
        time.sleep(1)
    raise TimeoutError("runner did not exit")


def kill(name):
    kubectl("delete","pod",name,"--grace-period=0","--force","--wait=true",stdout=-3)


def restart():
    kubectl("rollout","restart","deployment/brokkr",stdout=-3)
    kubectl("rollout","status","deployment/brokkr","--timeout=120s",stdout=-3)
