"""Install and publish the synthetic Git-backed search catalog in the Hackman lab."""
import base64
import json
from pathlib import Path
import secrets
import subprocess

from conformance import api
from lab_deploy import ORIGIN
from lab_keycloak import stored
from lab_review_demo import BOT, optional
from lab_run import checkout_origin, KUBE

REPO = "northline-knowledge"
FILES = Path(__file__).resolve().parents[1] / "deploy/lab/knowledge"


def basic(username, secret):
    return "Basic " + base64.b64encode(username.encode() + b":" + secret).decode()


def install(forge):
    owner = basic("octo", stored("checkout-fixture-owner", "password"))
    repo = forge + "/repos/octo/" + REPO
    if not optional(repo, owner):
        api(forge + "/user/repos", "POST", {"name": REPO, "auto_init": True, "private": True}, owner)
    operator = stored("brokkr-demo-operator", "username").decode()
    for name in [BOT, operator]:
        if optional(forge + "/users/" + name, owner):
            api(repo + "/collaborators/" + name, "PUT", {"permission": "read"}, owner)
    for file in sorted(FILES.rglob("*")):
        if file.is_file():
            url = repo + "/contents/" + file.relative_to(FILES).as_posix()
            if not optional(url, owner):
                api(url, "POST", {"branch": "main", "message": "Add " + file.name,
                                  "content": base64.b64encode(file.read_bytes()).decode()}, owner)
    commit = api(repo + "/branches/main", auth=owner)["commit"]["id"]
    config = json.loads(stored("brokkr-config", "config.json"))
    admin = "Bearer " + config["organizations"]["octo"]["admin_token"]
    prefix = ORIGIN + "/api/orgs/octo"
    full = "octo/" + REPO
    rows = api(prefix + "/connections", auth=admin)["connections"]
    connection = next((r["id"] for r in rows if r.get("repository") == full), None)
    if not connection:
        account = basic(BOT, stored("brokkr-review-bot", "password"))
        token = api(forge + "/users/" + BOT + "/tokens", "POST", {
            "name": "hackman-knowledge-" + secrets.token_hex(4), "scopes": ["read:repository"]}, account)
        connection = api(prefix + "/repositories", "POST", {"repository": full,
                         "origin": checkout_origin(), "api_token": token["sha1"],
                         "webhook_secret": secrets.token_urlsafe(40)}, admin)["id"]
    state = api(prefix + "/knowledge", auth=admin)
    revision = {"connection": connection, "commit": commit}
    if state["catalog"]["publication"] != revision:
        api(prefix + "/knowledge", "PUT", {"revision": state["revision"], "repository": revision}, admin)
    print("Published", full, commit)


if __name__ == "__main__":
    with subprocess.Popen([*KUBE, "port-forward", "--address=127.0.0.1", "svc/checkout-git", ":3000"],
                          stdout=subprocess.PIPE, text=True) as tunnel:
        try:
            port = tunnel.stdout.readline().split("127.0.0.1:")[1].split()[0]
            install(f"http://127.0.0.1:{port}/api/v1")
        finally:
            tunnel.terminate()
