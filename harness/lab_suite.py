"""Run the complete upstream conformance inventory against the deployed lab."""
import json
import os
import sys

from lab_deploy import LAB_STATE, ORIGIN
from lab_report import install
from lab_run import ROOT,kubectl

def main():
    install()
    cfg=json.loads(kubectl("get","secret","brokkr-config","-o","json",capture_output=True).stdout)
    import base64
    orgs=json.loads(base64.b64decode(cfg["data"]["config.json"]))["organizations"]
    os.environ.update(BROKKR_URL=ORIGIN,BROKKR_ADMIN_URL=ORIGIN,BROKKR_KUBERNETES="1",
                      BROKKR_ADMIN_TOKEN=orgs["octo"]["admin_token"],BROKKR_SECOND_ORG="acme",
                      BROKKR_SECOND_ADMIN_TOKEN=orgs["acme"]["admin_token"],BROKKR_TEST_BROKER_CONTAINER="brokkr")
    git=LAB_STATE/"git.json"
    if git.exists():
        os.environ.update(json.loads(git.read_text()))
    os.execv(sys.executable,[sys.executable,"-B",str(ROOT/"harness/conformance.py"),*sys.argv[1:]])

if __name__=="__main__":
    main()
