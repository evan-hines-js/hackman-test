"""Connect the lab Gitea to the dedicated Hackman realm."""
import json
import secrets
import subprocess
from urllib import parse, request

from conformance import api
from lab_deploy import ensure_secret
from lab_keycloak import ISSUER, stored
from lab_run import KUBE, kubectl

FORGE = "https://gitea.demo.faultdomain.io"
SOURCE = "Hackman"


def reconcile():
    ensure_secret("gitea-oidc", {"client-secret": secrets.token_urlsafe(32).encode()})
    secret = stored("gitea-oidc", "client-secret").decode()
    client = {"clientId": "gitea", "protocol": "openid-connect", "enabled": True,
              "publicClient": False, "standardFlowEnabled": True, "directAccessGrantsEnabled": False,
              "secret": secret, "redirectUris": [f"{FORGE}/user/oauth2/{SOURCE}/callback"]}
    with subprocess.Popen([*KUBE, "port-forward", "--address=127.0.0.1", "svc/brokkr-identity", ":8080"],
                          stdout=subprocess.PIPE, text=True) as tunnel:
        try:
            port = tunnel.stdout.readline().split("127.0.0.1:")[1].split()[0]
            base = f"http://127.0.0.1:{port}/identity"
            form = parse.urlencode({"username": "admin", "password": stored("brokkr-identity-admin", "password").decode(),
                                    "grant_type": "password", "client_id": "admin-cli"}).encode()
            with request.urlopen(base+"/realms/master/protocol/openid-connect/token", data=form, timeout=20) as result:
                auth = "Bearer "+json.load(result)["access_token"]
            path = base+"/admin/realms/brokkr/clients"
            clients = api(path+"?clientId=gitea", auth=auth)
            if clients:
                api(path+"/"+clients[0]["id"], "PUT", client, auth)
            else:
                api(path, "POST", client, auth)
        finally:
            tunnel.terminate()
    command = ("exec", "-i", "deploy/checkout-git", "--", "su", "git", "-s", "/bin/sh", "-c")
    sources = kubectl(*command, "gitea admin auth list", capture_output=True).stdout.splitlines()
    ids = [row.split()[0] for row in sources if len(row.split()) > 1 and row.split()[1] == SOURCE]
    action = "update-oauth --id "+str(int(ids[0])) if ids else "add-oauth"
    kubectl(*command, f'read -r secret; gitea admin auth {action} --name {SOURCE} --provider openidConnect '
            f'--key gitea --secret "$secret" --auto-discover-url {ISSUER}/.well-known/openid-configuration '
            '--scopes email --scopes profile', input=secret+"\n", capture_output=True)
    print("Gitea sign-in configured.")


if __name__ == "__main__":
    reconcile()
