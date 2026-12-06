"""Run-scoped build artifact API and a read-only browser for published releases."""
import hashlib
import hmac
import html
import json
import os
import re
import subprocess
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit
from urllib.request import Request, urlopen
from urllib.error import URLError

BUCKET = "lab/java-releases"
FILES = {"release-label.jar": "application/java-archive", "trivy.json": "application/json", "scan.html": "text/html"}
PREFIX = "/build-artifacts/"
RUN = re.compile(r"[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}")
LIMIT = 16 * 1024 * 1024
KEY = os.environ["ARTIFACT_SIGNING_KEY"].encode()
os.environ["MC_HOST_lab"] = "http://%s:%s@java-minio:9000" % (os.environ["MINIO_ROOT_USER"], os.environ["MINIO_ROOT_PASSWORD"])

def mc(*args, data=None):
    p = subprocess.run(["/tools/mc", "--config-dir", "/tmp/mc", *args], input=data, capture_output=True, timeout=90)
    if p.returncode:
        if b"does not exist" in p.stderr or b"not exist" in p.stderr:
            raise FileNotFoundError
        raise RuntimeError("Object storage request failed")
    return p.stdout

def get(run, name):
    return mc("cat", f"{BUCKET}/{run}/{name}")

def put(run, name, data):
    return mc("pipe", f"{BUCKET}/{run}/{name}", data=data)

def publish(run):
    # Pin each member by its hash. The manifest is written last so partial publications stay hidden.
    files = {name: get(run, "work/" + name) for name in FILES}
    scan = json.loads(files["trivy.json"])
    digest = hashlib.sha256(files["release-label.jar"]).hexdigest()
    if get(run, "work/scanned.sha256").decode().strip() != digest:
        raise ValueError("The scanned JAR digest differs from the release JAR")
    if not any(r.get("Type") == "jar" and r.get("Packages") for r in scan.get("Results", [])):
        raise ValueError("Trivy did not identify Java packages in the JAR")
    manifest = {}
    for name, data in files.items():
        sha = hashlib.sha256(data).hexdigest()
        put(run, "objects/" + sha, data)
        manifest[name] = {"sha256": sha, "bytes": len(data)}
    put(run, "release.json", json.dumps(manifest).encode())
    return manifest

def page(title, body):
    return (f'<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">'
            f'<title>{title}</title><style>body{{font:17px/1.6 system-ui;max-width:62rem;margin:4vw auto;padding:1rem;color:#193433}}'
            'a{color:#106453}li{margin:.6em 0}code{overflow-wrap:anywhere}</style>'
            f'<main><nav><a href="/ci/">Workflow runs</a> · <a href="/build-artifacts/">All artifacts</a></nav><h1>{title}</h1>{body}</main></html>').encode()

class Handler(BaseHTTPRequestHandler):
    def send(self, data, mime="application/json", attachment=None, sandbox=False):
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "private, no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", ("sandbox; " if sandbox else "") + "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'")
        if attachment:
            self.send_header("Content-Disposition", f'attachment; filename="{attachment}"')
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/health":
            return self.send(b'{"ok":true}')
        if not path.startswith(PREFIX):
            return self.send_error(404)
        parts = path[len(PREFIX):].strip("/").split("/")
        try:
            if parts == [""]:
                listing = mc("ls", "--json", BUCKET + "/")
                runs = [json.loads(line)["key"].rstrip("/") for line in listing.splitlines()]
                rows = []
                for run in sorted(filter(RUN.fullmatch, runs), reverse=True):
                    try:
                        get(run, "release.json")
                    except FileNotFoundError:
                        continue
                    rows.append(f'<li><a href="{PREFIX}{run}/">{run}</a></li>')
                return self.send(page("Published Java builds", "<ul>" + "".join(rows) + "</ul>" if rows else "<p>No builds have been published yet.</p>"), "text/html; charset=utf-8")
            run = parts[0]
            if not RUN.fullmatch(run) or len(parts) > 2:
                return self.send_error(404)
            manifest = json.loads(get(run, "release.json"))
            if len(parts) == 1:
                if "application/json" in self.headers.get("Accept", ""):
                    return self.send(json.dumps({"files": manifest}).encode())
                labels = {"scan.html":"View scan report", "trivy.json":"View Trivy JSON", "release-label.jar":"Download executable JAR"}
                links = "".join(f'<li><a href="{PREFIX}{run}/{n}">{labels[n]}</a> · {manifest[n]["bytes"]:,} bytes<br><code>SHA-256 {html.escape(manifest[n]["sha256"])}</code></li>' for n in labels)
                return self.send(page("Java build artifacts", f'<p><a href="/ci/builds/{run}">View CI run</a> · <a href="/executions/{run}">BPMN execution</a></p><ul>{links}</ul>'), "text/html; charset=utf-8")
            name = parts[1]
            if name not in FILES:
                return self.send_error(404)
            data = get(run, "objects/" + manifest[name]["sha256"])
            return self.send(data, FILES[name], name if name.endswith(".jar") else None, sandbox=True)
        except FileNotFoundError:
            self.send_error(404, "No published release")
        except (RuntimeError, subprocess.TimeoutExpired, URLError):
            self.send_error(503, "Object storage unavailable")

    def do_POST(self):
        # Only this exact endpoint is reachable from the Actions guest network policy.
        if self.path != "/object":
            return self.send_error(404)
        run = self.headers.get("X-Run", "")
        signature = self.headers.get("Authorization", "")
        expected = "Bearer " + hmac.new(KEY, run.encode(), hashlib.sha256).hexdigest()
        if not RUN.fullmatch(run) or not hmac.compare_digest(expected, signature):
            return self.send_error(403)
        action, name = self.headers.get("X-Action"), self.headers.get("X-File")
        try:
            size = int(self.headers.get("Content-Length", "0"))
            if not 0 <= size <= LIMIT:
                return self.send_error(413)
            if action == "scan" and size == 0:
                jar = get(run, "work/release-label.jar")
                with urlopen(Request("http://java-trivy:4954/scan", data=jar), timeout=200) as scan:
                    return self.send(scan.read())
            if action == "publish" and size == 0:
                return self.send(json.dumps(publish(run)).encode())
            if name not in {*FILES, "scanned.sha256"}:
                return self.send_error(400)
            if action == "put" and size:
                data = self.rfile.read(size)
                if len(data) != size:
                    return self.send_error(400)
                put(run, "work/" + name, data)
                return self.send(b'{"stored":true}')
            if action == "get" and size == 0:
                return self.send(get(run, "work/" + name), "application/octet-stream")
            self.send_error(400)
        except FileNotFoundError:
            self.send_error(404)
        except ValueError as error:
            self.send_error(400, str(error))
        except (RuntimeError, subprocess.TimeoutExpired, URLError):
            self.send_error(503, "Object storage unavailable")

if __name__ == "__main__":
    mc("mb", "--ignore-existing", BUCKET)
    ThreadingHTTPServer(("0.0.0.0", 8083), Handler).serve_forever()
