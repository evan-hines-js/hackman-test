"""The lab listener runs every managed workload through Playlet and its local OpenShell gateway."""
import json
import os
from pathlib import Path
import re
import ssl
from string import Template

NAME = "openshell-vm"
IMAGE = "10.0.0.206:5443/brokkr/openshell-worker@sha256:7e545c5255fd7e9536124897386e2525b5f74ec9054b11d4b1b0a9687b9b83bc"
LISTENER = "10.0.0.206:5443/brokkr/playlet-worker@sha256:7ada4cdf652ee531044bee1a57c19284c503e7ac6cd5889254f078839519b541"
ENDPOINT = "http://127.0.0.1:17670"
# Virtiofs creates files using the gateway process's primary user and group.
SANDBOX_ID = 65532


def gateway_config(directory):
    """The operator supplies public CA certificates for private HTTPS services."""
    toml = Template((directory / "gateway.toml.in").read_text()).substitute(sandbox_id=SANDBOX_ID)
    source = os.environ.get("BROKKR_SUPERVISOR_CA_FILE")
    if not source:
        return {"gateway.toml": toml}
    pem = Path(source).read_text()
    certificate = r"-----BEGIN CERTIFICATE-----[\sA-Za-z0-9+/=]+-----END CERTIFICATE-----"
    if not re.fullmatch(r"(?:\s*" + certificate + r")+\s*", pem):
        raise ValueError("BROKKR_SUPERVISOR_CA_FILE must contain only public PEM certificates")
    ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT).load_verify_locations(cadata=pem)
    return {"gateway.toml": toml + '\n[openshell.supervisor.network]\nadditional_ca_bundle = "/state/network-ca.pem"\n',
            "network-ca.pem": pem}


def environment(values):
    return [{"name": key, "value": value} for key, value in values.items()]



def worker_profile(policy, name, model=None):
    sandbox = {"tasks": {"workflow": entrypoint("workflow")},
               "source": {"rootfs_archive": "agent-rootfs.tar.gz"},
               "policy": policy, "approval_mode": "manual"}
    if model:
        sandbox["tasks"]["agent"] = entrypoint("agent")
        sandbox["environment"] = {"OPENCODE_CONFIG_CONTENT": json.dumps(model["opencode"], separators=(",", ":"))}
        policy.setdefault("network_policies", {})["review_model"] = model["network_policy"]
    return {"labels": {"env": "lab", "name": name}, "sandbox": sandbox}


def entrypoint(service):
    return {"program": "/usr/local/bin/node", "args": ["/opt/brokkr/playlet.mjs", service], "output": "report"}


def pod_spec(identity, state, grace_seconds):
    security = {"allowPrivilegeEscalation": False, "readOnlyRootFilesystem": True, "capabilities": {"drop": ["ALL"]}}
    gateway = {"name": "gateway", "image": IMAGE, "securityContext": security,
               "command": ["/bin/sh", "-ec", """mkdir -p /state/vm /staging/archives
chmod 700 /staging/archives
if [ -f /config/network-ca.pem ]; then
  cp /config/network-ca.pem /state/network-ca.pem
fi
cp /config/gateway.toml /state/gateway.toml && chmod 600 /state/gateway.toml
if [ ! -f /state/tls/jwt/signing.pem ]; then
  openshell-gateway generate-certs --output-dir /state/tls --server-san localhost --server-san host.openshell.internal >/dev/null
fi
exec openshell-gateway --config /state/gateway.toml --bind-address 127.0.0.1 --db-url 'sqlite:/state/gateway.db?mode=rwc' --port 17670 --compute-driver vm --disable-tls"""],
               "env": environment({"HOME": "/state", "OPENSHELL_GATEWAY_ENDPOINT": ENDPOINT}),
               "resources": {"requests": {"cpu": "250m", "memory": "512Mi"}, "limits": {"devic.es/brokkr-kvm": "1", "memory": "5Gi"}},
               "volumeMounts": [{"name": "state", "mountPath": "/state"}, {"name": "gateway-tmp", "mountPath": "/tmp"},
                                {"name": "config", "mountPath": "/config", "readOnly": True}]}
    gateway["readinessProbe"] = {"exec": {"command": ["openshell", "sandbox", "list"]}, "periodSeconds": 5, "timeoutSeconds": 4}
    listener = {"name": "runner", "image": LISTENER, "securityContext": security, "command": ["/bin/sh", "-ec", "until openshell sandbox list >/dev/null 2>&1; do sleep 1; done; exec brokkr-worker"],
                "env": environment({"HOME": "/tmp", "BROKKR_RUNNER_IDENTITY": "/identity/identity.json",
                                    "OPENSHELL_GATEWAY_ENDPOINT": ENDPOINT}),
                "volumeMounts": [{"name": "listener-tmp", "mountPath": "/tmp"}, {"name": "identity", "mountPath": "/identity", "readOnly": True}]}
    staging = {"name": "staging", "mountPath": "/staging"}
    gateway["volumeMounts"].append(staging)
    listener["volumeMounts"].append(staging)
    # Kubernetes shuts down restartable init containers after the listener has drained.
    gateway["restartPolicy"] = "Always"
    gateway["startupProbe"] = {**gateway["readinessProbe"], "failureThreshold": 36}
    spec = {"terminationGracePeriodSeconds": grace_seconds, "initContainers": [gateway], "automountServiceAccountToken": False, "securityContext": {"runAsNonRoot": True, "runAsUser": SANDBOX_ID,
            "runAsGroup": SANDBOX_ID, "fsGroup": SANDBOX_ID, "supplementalGroups": [993], "seccompProfile": {"type": "RuntimeDefault"}},
            "containers": [listener], "volumes": [{"name":"state",**state}, {"name":"staging","emptyDir":{}},
            {"name": "gateway-tmp", "emptyDir": {"sizeLimit": "2Gi"}}, {"name": "listener-tmp", "emptyDir": {}},
            {"name": "identity", **identity}, {"name": "config", "configMap": {"name": NAME}}]}
    return spec
