"""Seed the lab's private Gitea review PR and its repository-scoped bot."""
import base64
import json
import secrets
import subprocess
from urllib import error

from conformance import api
from lab_deploy import ORIGIN, ensure_secret
from lab_keycloak import stored
from lab_run import checkout_origin, KUBE, kubectl

REPO = "brokkr-review-demo"
BOT = "brokkr-reviewer"
BRANCH = "fix/page-count"
FILE = "pagination.py"
BASE = "def page_count(items, page_size):\n    return (items + page_size - 1) // page_size\n"
CHANGE = "def page_count(items, page_size):\n    return items // page_size\n"


def optional(url, auth):
    try:
        return api(url, auth=auth)
    except error.HTTPError as e:
        if e.code != 404:
            raise
        return None


def main():
    owner_password = stored("checkout-fixture-owner","password").decode()
    ensure_secret("brokkr-review-bot", {"password":secrets.token_urlsafe(32).encode()})
    password = stored("brokkr-review-bot","password").decode()
    basic = lambda name, pw: "Basic " + base64.b64encode((name+":"+pw).encode()).decode()
    owner, bot = basic("octo", owner_password), basic(BOT,password)
    with subprocess.Popen([*KUBE,"port-forward","--address=127.0.0.1","svc/checkout-git",":3000"],stdout=subprocess.PIPE,text=True) as tunnel:
        try:
            port = tunnel.stdout.readline().split("127.0.0.1:")[1].split()[0]
            forge = f"http://127.0.0.1:{port}/api/v1"
            repo = forge+"/repos/octo/"+REPO
            if not optional(forge+"/users/"+BOT,owner):
                kubectl("exec","-i","deploy/checkout-git","--","su","git","-s","/bin/sh","-c",
                        'read -r pw; gitea admin user create --username brokkr-reviewer --email review@fixture.invalid --password "$pw" --must-change-password=false',
                        input=password+"\n",capture_output=True)
            if not optional(repo,owner):
                api(forge+"/user/repos","POST",{"name":REPO,"auto_init":True,"private":True},owner)
            api(repo+"/collaborators/"+BOT,"PUT",{"permission":"write"},owner)
            operator = stored("brokkr-demo-operator","username").decode()
            if optional(forge+"/users/"+operator,owner):
                api(repo+"/collaborators/"+operator,"PUT",{"permission":"read"},owner)
            if not optional(repo+"/contents/"+FILE,owner):
                api(repo+"/contents/"+FILE,"POST",{"message":"Calculate pagination","branch":"main","content":base64.b64encode(BASE.encode()).decode()},owner)
            if not optional(repo+"/branches/fix%2Fpage-count",owner):
                api(repo+"/branches","POST",{"old_branch_name":"main","new_branch_name":BRANCH},owner)
            current=api(repo+"/contents/"+FILE+"?ref=fix%2Fpage-count",auth=owner)
            if base64.b64decode(current["content"]).decode()==BASE:
                api(repo+"/contents/"+FILE,"PUT",{"message":"Simplify page calculation","branch":BRANCH,"sha":current["sha"],"content":base64.b64encode(CHANGE.encode()).decode()},owner)
            if not api(repo+"/pulls?state=all",auth=owner):
                api(repo+"/pulls","POST",{"title":"Simplify pagination calculation","head":BRANCH,"base":"main"},owner)
            cfg=json.loads(stored("brokkr-config","config.json"))
            admin="Bearer "+cfg["organizations"]["octo"]["admin_token"]
            prefix=ORIGIN+"/api/orgs/octo"
            rows=api(prefix+"/connections",auth=admin)["connections"]
            if not any(row["repository"]=="octo/"+REPO for row in rows):
                token=api(forge+"/users/"+BOT+"/tokens","POST",{"name":"brokkr-"+secrets.token_hex(4),"scopes":["write:repository"]},bot)["sha1"]
                api(prefix+"/repositories","POST",{"origin":checkout_origin(),"repository":"octo/"+REPO,"api_token":token,"webhook_secret":secrets.token_urlsafe(40)},admin)
            print("Gitea review fixture ready.")
        finally:
            tunnel.terminate()


if __name__=="__main__":
    main()
