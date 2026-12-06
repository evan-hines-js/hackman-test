"""Scan one staged JAR against the Trivy databases on the scanner's persistent volume."""
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess

class Scanner(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/scan":
            return self.send_error(404)
        try:
            size = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            return self.send_error(400)
        if not 0 < size <= 16 * 1024 * 1024:
            return self.send_error(413)
        with TemporaryDirectory() as folder:
            data = self.rfile.read(size)
            if len(data) != size:
                return self.send_error(400)
            (Path(folder) / "release-label.jar").write_bytes(data)
            try:
                result = subprocess.run([
                    "/tools/trivy", "rootfs", "--cache-dir", "/cache", "--offline-scan",
                    "--no-progress", "--scanners", "vuln", "--format", "json",
                    "--list-all-pkgs", folder
                ], capture_output=True, timeout=180)
            except subprocess.TimeoutExpired:
                return self.send_error(504, "Trivy timed out")
        if result.returncode:
            self.log_error("%s", result.stderr.decode(errors="replace")[-1000:])
            return self.send_error(502, "Trivy scan failed")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(result.stdout)))
        self.end_headers()
        self.wfile.write(result.stdout)

HTTPServer(("0.0.0.0", 4954), Scanner).serve_forever()
