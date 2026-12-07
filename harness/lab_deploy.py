"""Install Hackman's isolated durable lab services using the published server digest."""
import argparse
import base64
import json
import re
from pathlib import Path

from lab_run import checkout_origin, NAMESPACE, ROOT, kubectl
from local import STATE, initialize

ORIGIN = "https://brokkr.demo.faultdomain.io"
LAB_STATE = STATE / "cluster"
MANIFESTS = ROOT / "deploy/lab"
GENERAL_RUNNERS = 9  # Each pool also has one Docker-capable runner.



def configure_forges(cfg):
    origins = cfg.setdefault("git_origins", [])
    for origin in [checkout_origin(), "https://github.com/"]:
        if origin.rstrip("/") not in {value.rstrip("/") for value in origins}:
            origins.append(origin)


def ensure_secret(name, files):
    if kubectl("get","secret",name,"--ignore-not-found","-o","name",capture_output=True).stdout.strip():
        return
    obj = {"apiVersion":"v1","kind":"Secret","metadata":{"name":name,"namespace":NAMESPACE},
           "data":{key:base64.b64encode(value).decode() for key,value in files.items()}}
    kubectl("create","-f","-",input=json.dumps(obj))


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image",nargs="?")
    parser.add_argument("--broker-claim", help="Use a named broker volume for this lab installation")
    args=parser.parse_args()
    STATE.mkdir(mode=0o700, exist_ok=True)
    initialize(LAB_STATE)
    cfg=json.loads((LAB_STATE/"config.json").read_text())
    if not GENERAL_RUNNERS:
        cfg["organizations"]["octo"]["runner_pool_routes"] = {
            "load-general": "load-docker", "playlet-load-general": "playlet-load-docker"
        }
    cfg.update(public_url=ORIGIN,listen="0.0.0.0:8080")
    configure_forges(cfg)
    cfg["organizations"]["octo"]["repositories"]={"octo/checkout-demo":{"checkout_token":"public-conformance-fixture"}}
    cfg["organizations"]["octo"]["gitea_actions"]={"octo/checkout-demo":checkout_origin()}
    password=(LAB_STATE/"postgres.env").read_text().strip().split("=",1)[1]
    tls=LAB_STATE/"tls"
    ensure_secret("brokkr-config",{"config.json":json.dumps(cfg).encode(),"ca.crt":(tls/"ca.crt").read_bytes(),"oidc.der":(LAB_STATE/"oidc.der").read_bytes()})
    # Existing deployments keep their signing keys, grants and checkout credentials.
    if args.image:
        stored = json.loads(kubectl("get", "secret", "brokkr-config", "-o", "json", capture_output=True).stdout)
        before = base64.b64decode(stored["data"]["config.json"])
        current = json.loads(before)
        configure_forges(current)
        mirrors = current["organizations"]["octo"].setdefault("gitea_actions", {})
        repo = "octo/checkout-demo"
        mirrors.setdefault(repo, cfg["organizations"]["octo"]["gitea_actions"][repo])
        if current != json.loads(before):
            patch = {"metadata": {"resourceVersion": stored["metadata"]["resourceVersion"]},
                     "stringData": {"config.json": json.dumps(current)}}
            kubectl("patch", "secret", "brokkr-config", "--type=merge", "--patch-file=/dev/stdin",
                    input=json.dumps(patch), capture_output=True)
    ensure_secret("brokkr-storage",{"password":password.encode(),"url":f"postgres://postgres:{password}@postgres/brokkr".encode()})
    ensure_secret("redpanda-tls",{n:(tls/n).read_bytes() for n in ["ca.crt","server.crt","server.key"]})
    cm=kubectl("create","configmap","redpanda-config","--from-file="+str(ROOT/"harness/stack/redpanda.yaml"),
               "--from-file="+str(ROOT/"harness/stack/bootstrap.yaml"),"--dry-run=client","-o","json",capture_output=True).stdout
    kubectl("apply","-f","-",input=cm)
    deployment=kubectl("get","deployment","redpanda","--ignore-not-found","-o","json",capture_output=True).stdout
    claim=args.broker_claim
    if not claim and deployment:
        volumes=json.loads(deployment)["spec"]["template"]["spec"]["volumes"]
        claim=next(v["persistentVolumeClaim"]["claimName"] for v in volumes if v["name"]=="data")
    claim=claim or "broker-data"
    if not re.fullmatch(r"[a-z0-9]([a-z0-9.-]{0,61}[a-z0-9])?",claim):
        parser.error("invalid broker claim name")
    kubectl("apply","-f","-",input=(MANIFESTS/"storage.yaml").read_text().replace("broker-data",claim))
    kubectl("apply","-f",str(MANIFESTS/"edge.yaml"))
    if args.image:
        if not re.fullmatch(r"10\.0\.0\.206:5443/brokkr/server@sha256:[a-f0-9]{64}",args.image):
            parser.error("expected the lab server image pinned by digest")
        kubectl("apply","-f","-",input=(MANIFESTS/"server.yaml").read_text().replace("BROKKR_SERVER_IMAGE",args.image))


if __name__=="__main__":
    main()
