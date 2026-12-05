"""Configure the Brokkr browser client and bind the lab operator's Keycloak subject."""
import base64
import json
import subprocess
from urllib import parse, request

from lab_run import KUBE, kubectl

HOST = "https://login.demo.pledgeclaims.com"
REALM = "pledge-demo"
CLIENT = "brokkr-workspace"
CALLBACK = "https://brokkr.demo.pledgeclaims.com/auth/keycloak/callback"


def secret(namespace, name):
    cmd = [*KUBE[:-2], "--namespace", namespace, "get", "secret", name, "-o", "json"]
    return json.loads(subprocess.check_output(cmd))["data"]


def reconcile():
    credentials = secret("claims", "keycloak-operator-admin")
    form = parse.urlencode({
        "grant_type": "client_credentials",
        "client_id": base64.b64decode(credentials["client-id"]).decode(),
        "client_secret": base64.b64decode(credentials["client-secret"]).decode(),
    }).encode()
    with request.urlopen(HOST + "/realms/master/protocol/openid-connect/token", data=form, timeout=20) as reply:
        token = json.load(reply)["access_token"]

    def admin(path, method="GET", data=None):
        req = request.Request(HOST + "/admin/realms/" + REALM + path, method=method,
                              data=json.dumps(data).encode() if data is not None else None,
                              headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with request.urlopen(req, timeout=20) as reply:
            raw = reply.read()
            return json.loads(raw) if raw else None

    clients = admin("/clients?clientId=" + CLIENT)
    settings = dict(clientId=CLIENT, name="Brokkr workspace", protocol="openid-connect",
                    enabled=True, publicClient=False, standardFlowEnabled=True, implicitFlowEnabled=False,
                    directAccessGrantsEnabled=False, serviceAccountsEnabled=False,
                    redirectUris=[CALLBACK], webOrigins=[], attributes={"pkce.code.challenge.method": "S256"})
    if not clients:
        admin("/clients", "POST", settings)
        clients = admin("/clients?clientId=" + CLIENT)
    client = clients[0]
    settings["attributes"] = {**client.get("attributes", {}), **settings["attributes"]}
    if any(client.get(k) != v for k, v in settings.items()):
        admin("/clients/" + client["id"], "PUT", {**client, **settings})
    client_secret = admin("/clients/" + client["id"] + "/client-secret")["value"]
    username = base64.b64decode(secret("monitoring", "grafana-operator")["username"]).decode()
    users = admin("/users?" + parse.urlencode({"username": username, "exact": "true"}))
    if len(users) != 1 or not users[0]["enabled"]:
        raise ValueError("Expected the existing active lab operator in Keycloak")
    obj = json.loads(kubectl("get", "secret", "brokkr-config", "-o", "json", capture_output=True).stdout)
    original = obj["data"]["config.json"]
    cfg = json.loads(base64.b64decode(original))
    ext = cfg.setdefault("keycloak", {})
    ext.update(issuer=HOST + "/realms/" + REALM, client_id=CLIENT, client_secret=client_secret)
    ext.setdefault("subjects", {}).setdefault(users[0]["id"], {})["octo"] = "admin"
    origins = cfg.setdefault("git_origins", [])
    for origin in ["https://github.com", "http://checkout-git:3000"]:
        if origin not in [url.rstrip("/") for url in origins]:
            origins.append(origin)
    if cfg != json.loads(base64.b64decode(original)):
        patch = [{"op": "test", "path": "/metadata/resourceVersion", "value": obj["metadata"]["resourceVersion"]},
                 {"op": "replace", "path": "/data/config.json", "value": base64.b64encode(json.dumps(cfg).encode()).decode()}]
        kubectl("patch", "secret", "brokkr-config", "--type=json", "--patch-file=/dev/stdin",
                input=json.dumps(patch), capture_output=True)
    print("Keycloak client and octo operator grant configured.")


if __name__ == "__main__":
    reconcile()
