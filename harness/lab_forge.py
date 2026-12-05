"""Seed the checkout, composite and Docker action fixtures on the private lab forge."""
import base64
import json
import secrets
import subprocess
from urllib import error

from conformance import api
from lab_deploy import LAB_STATE, MANIFESTS, ensure_secret
from lab_run import KUBE, kubectl

FILES={
    ".github/workflows/workspace-check.yml":"""name: Workspace check
on: workflow_dispatch
jobs:
  verify:
    runs-on: self-hosted
    steps:
      - name: Identify repository
        run: echo "Running $GITHUB_REPOSITORY at $GITHUB_SHA"
""",
    ".github/actions/greet/action.yml":"""name: greet
description: Local composite action for conformance.
runs:
  using: composite
  steps:
    - run: echo "hello from composite ${{ github.repository }}"
      shell: bash
""",
    ".github/actions/dockeraction/action.yml":"""name: docker-action
description: Local Docker container action for conformance.
inputs:
  who:
    description: greeting target
    required: true
runs:
  using: docker
  image: Dockerfile
""",
    ".github/actions/dockeraction/Dockerfile":'''FROM alpine:3.20
ENTRYPOINT ["sh", "-c", "echo \\"docker-action hello ${INPUT_WHO}\\"; echo \\"workspace: $(cat /github/workspace/README.md)\\""]
''',
}


def main():
    kubectl("apply","-f",str(MANIFESTS/"forge.yaml"))
    kubectl("rollout","status","deploy/checkout-git","--timeout=180s")
    ensure_secret("checkout-fixture-owner",{"password":secrets.token_hex(32).encode()})
    pwd=base64.b64decode(kubectl("get","secret","checkout-fixture-owner","-o","jsonpath={.data.password}",capture_output=True).stdout).decode()
    def admin(*args,**kw):
        return kubectl("exec","-i","deploy/checkout-git","--","su","git","-s","/bin/sh","-c",*args,**kw)
    users=admin("gitea admin user list",capture_output=True).stdout
    if not any("octo" in line.split() for line in users.splitlines()):
        admin('read -r pw; gitea admin user create --username octo --password "$pw" --email octo@fixture.invalid --must-change-password=false',input=pwd+"\n",capture_output=True)
    tunnel=subprocess.Popen([*KUBE,"port-forward","--address=127.0.0.1","svc/checkout-git",":3000"],stdout=subprocess.PIPE,text=True)
    try:
        port=tunnel.stdout.readline().split("127.0.0.1:")[1].split()[0]
        base=f"http://127.0.0.1:{port}/api/v1"
        auth="Basic "+base64.b64encode(("octo:"+pwd).encode()).decode()
        repo="/repos/octo/checkout-demo"
        try: api(base+repo,auth=auth)
        except error.HTTPError as e:
            if e.code!=404: raise
            api(base+"/user/repos","POST",{"name":"checkout-demo","auto_init":True,"private":False},auth)
        for path,text in FILES.items():
            data={"message":"Seed conformance fixture","branch":"main","content":base64.b64encode(text.encode()).decode()}
            url=base+repo+"/contents/"+path
            try: current=api(url,auth=auth)
            except error.HTTPError as e:
                if e.code!=404: raise
                api(url,"POST",data,auth)
            else:
                if base64.b64decode(current["content"])!=text.encode():
                    api(url,"PUT",dict(data,sha=current["sha"]),auth)
        sha=api(base+repo+"/branches/main",auth=auth)["commit"]["id"]
        cfg=json.loads(base64.b64decode(kubectl("get","secret","brokkr-config","-o","jsonpath={.data.config\\.json}",capture_output=True).stdout))
        workspace=cfg["organizations"]["octo"]["repositories"]["octo/checkout-demo"]
        if workspace["checkout_token"]=="public-conformance-fixture":
            token=api(base+"/users/octo/tokens","POST",{"name":"brokkr-read-"+secrets.token_hex(4),"scopes":["read:repository"]},auth)["sha1"]
            workspace["checkout_token"]=token
            change={"data":{"config.json":base64.b64encode(json.dumps(cfg).encode()).decode()}}
            kubectl("patch","secret","brokkr-config","--type=merge","--patch-file=/dev/stdin",input=json.dumps(change),capture_output=True)
        (LAB_STATE/"git.json").write_text(json.dumps({"BROKKR_TEST_GIT_ORIGIN":"http://checkout-git:3000","BROKKR_TEST_GIT_SHA":sha}))
    finally:
        tunnel.terminate()
        tunnel.wait(timeout=10)


if __name__=="__main__":
    main()
