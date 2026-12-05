"""Install the dedicated Hackman lab realm and bind its operator to the workspace."""
import base64
import json
import secrets
import uuid
from urllib import request

from lab_deploy import MANIFESTS, ORIGIN, ensure_secret
from lab_run import kubectl

ISSUER = ORIGIN + "/identity/realms/brokkr"
CLIENT = "brokkr-workspace"


def stored(name, key):
    secret = json.loads(kubectl("get", "secret", name, "-o", "json", capture_output=True).stdout)
    return base64.b64decode(secret["data"][key])


def reconcile():
    ensure_secret("brokkr-identity-admin", {"password": secrets.token_urlsafe(32).encode()})
    ensure_secret("brokkr-demo-operator", {"username": b"operator", "password": secrets.token_urlsafe(24).encode()})
    operator = {k: stored("brokkr-demo-operator", k).decode() for k in ("username", "password")}
    realm = {
        "realm": "brokkr", "displayName": "Hackman", "enabled": True,
        "registrationAllowed": False, "bruteForceProtected": True,
        "clients": [{"clientId": CLIENT, "protocol": "openid-connect",
                     "publicClient": False, "secret": secrets.token_urlsafe(32),
                     "standardFlowEnabled": True, "directAccessGrantsEnabled": False,
                     "redirectUris": [ORIGIN + "/auth/keycloak/callback"],
                     "attributes": {"pkce.code.challenge.method": "S256"}}],
        "users": [{"id": str(uuid.uuid4()), "username": operator["username"], "enabled": True,
                   "firstName": "Demo", "lastName": "Operator", "email": "operator@demo.faultdomain.io",
                   "emailVerified": True, "credentials": [{"type": "password", "value": operator["password"]}]}],
    }
    ensure_secret("brokkr-identity-realm", {"brokkr-realm.json": json.dumps(realm).encode()})
    realm = json.loads(stored("brokkr-identity-realm", "brokkr-realm.json"))
    kubectl("apply", "-f", str(MANIFESTS/"keycloak.yaml"))
    kubectl("rollout", "status", "deploy/brokkr-identity", "--timeout=7m")
    with request.urlopen(ISSUER + "/.well-known/openid-configuration", timeout=20) as info:
        if json.load(info)["issuer"] != ISSUER:
            raise RuntimeError("Hackman identity issuer mismatch")
    obj = json.loads(kubectl("get","secret","brokkr-config","-o","json",capture_output=True).stdout)
    current = json.loads(base64.b64decode(obj["data"]["config.json"]))
    cfg = dict(current, public_url=ORIGIN)
    cfg["keycloak"] = {"issuer": ISSUER, "client_id": CLIENT, "client_secret": realm["clients"][0]["secret"],
                       "subjects": {realm["users"][0]["id"]: {"octo":"admin"}}}
    origins = cfg.setdefault("git_origins", [])
    if "http://checkout-git:3000" not in origins:
        cfg["git_origins"] = [*origins, "http://checkout-git:3000"]
    if cfg != current:
        patch = [{"op":"test","path":"/metadata/resourceVersion","value":obj["metadata"]["resourceVersion"]},
                 {"op":"replace","path":"/data/config.json","value":base64.b64encode(json.dumps(cfg).encode()).decode()}]
        kubectl("patch","secret","brokkr-config","--type=json","--patch-file=/dev/stdin",input=json.dumps(patch),capture_output=True)
    print("Hackman identity is ready. Operator login is in brokkr-lab/brokkr-demo-operator.")


if __name__ == "__main__":
    reconcile()
