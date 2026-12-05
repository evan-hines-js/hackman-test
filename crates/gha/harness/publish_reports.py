"""Install read-only Hacksman reports against the lab's existing qualification services."""
import hashlib
import json
from pathlib import Path

from lab_run import NAMESPACE, kubectl

ROOT = Path(__file__).resolve().parents[1]
IMAGE = "python:3.12-alpine@sha256:c5ba3deef00c7758561a0f03c26f44f10589263d40e732b8748e0d1f38f6dd89"


def apply(document):
    kubectl("apply", "-f", "-", input=json.dumps(document))


def install_reader(name, kind, claim, revision):
    labels = {"app": name}
    meta = {"name": name, "namespace": NAMESPACE}
    volumes = [{"name": "code", "configMap": {"name": "hacksman-report-code"}},
               {"name": "state", "persistentVolumeClaim": {"claimName": claim, "readOnly": True}}]
    container = {"name":"report", "image": IMAGE, "command":["python","-Bu","/code/report_feed.py"],
        "env":[{"name":"REPORT_KIND","value":kind}], "ports":[{"name":"http","containerPort":8080}],
        "securityContext":{"allowPrivilegeEscalation":False,"readOnlyRootFilesystem":True,"capabilities":{"drop":["ALL"]}},
        "volumeMounts":[{"name":"code","mountPath":"/code","readOnly":True},{"name":"state","mountPath":"/state","readOnly":True}]}
    spec = {"automountServiceAccountToken":False,
        "securityContext":{"runAsNonRoot":True,"runAsUser":65532,"runAsGroup":65532,"seccompProfile":{"type":"RuntimeDefault"}},
        "containers":[container],"volumes":volumes}
    apply({"apiVersion":"apps/v1","kind":"Deployment","metadata":meta,"spec":{"replicas":1,
        "selector":{"matchLabels":labels},"template":{"metadata":{"labels":labels,"annotations":{"hacksman.io/report-code":revision}},"spec":spec}}})
    apply({"apiVersion":"v1","kind":"Service","metadata":meta,"spec":{"selector":labels,
        "ports":[{"name":"http","port":80,"targetPort":"http"}]}})


if __name__ == "__main__":
    files = ["report_feed.py", "paired_load.py", "load_wave.py", "conformance.py"]
    code = {name:(ROOT/"harness"/name).read_text() for name in files}
    revision = hashlib.sha256(json.dumps(code, sort_keys=True).encode()).hexdigest()
    apply({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":"hacksman-report-code","namespace":NAMESPACE},
           "data":code})
    # Update only the public presentation. Test results belong to the generators.
    page = ROOT/"deploy/lab/report.html"
    apply({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":"conformance-page","namespace":NAMESPACE},
           "data":{"index.html":page.read_text()}})
    kubectl("apply","-f",str(ROOT/"deploy/lab/report.yaml"))
    install_reader("hacksman-wave-report", "waves", "load-waves", revision)
    install_reader("hacksman-fuzz-report", "fuzz", "fuzz-load-waves", revision)
    kubectl("apply","-f",str(ROOT/"deploy/lab/hacksman.yaml"))
