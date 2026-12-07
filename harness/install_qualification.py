"""Install the on-demand paired suite after lab_deploy and lab_forge."""
import hashlib
import json
import yaml
from urllib.parse import urlsplit

from playlet_pool import NAME, gateway_config

from lab_run import checkout_origin, ROOT, kubectl
from lab_deploy import LAB_STATE, ORIGIN


def config(name, files):
    rendered = kubectl("create", "configmap", name, *files, "--dry-run=client", "-o", "json", capture_output=True).stdout
    kubectl("apply", "-f", "-", input=rendered)
    return rendered


def qualification_policy(origin, checkout):
    base = yaml.safe_load((ROOT / "deploy/lab/openshell/ci.yaml").read_text())
    binaries = ["/usr/local/bin/node", "/usr/local/bin/node20", "/usr/local/bin/node24", "/usr/bin/curl",
                "/usr/bin/git", "/usr/lib/git-core/git-remote-http", "/usr/lib/git-core/git-remote-https"]
    for name, address in (("broker", origin), ("checkout", checkout)):
        url = urlsplit(address)
        if url.scheme not in ("http", "https") or not url.hostname:
            raise ValueError(f"Invalid {name} URL")
        base["network_policies"][name] = {"endpoints": [{"host": url.hostname, "port": url.port or (443 if url.scheme == "https" else 80)}],
                                          "binaries": [{"path": path} for path in binaries]}
    # The broker gives the guest a SHA-pinned tarball URL for published actions.
    base["network_policies"]["github_action_archives"] = {
        "endpoints": [{"host": "codeload.github.com", "port": 443}],
        "binaries": [{"path": "/usr/bin/curl"}],
    }
    return base


def main():
    files = ["qualification.py", "conformance.py", "expected.json", "kube_runner.py", "playlet_runner.py", "playlet_pool.py", "lab_report.py", "lab_run.py", "watch_run.py"]
    gateway = config(NAME, ["--from-literal=" + key + "=" + value
                            for key, value in gateway_config(ROOT / "deploy/lab/openshell").items()])
    policy = qualification_policy(ORIGIN, checkout_origin())
    code = config("qualification-code", ["--from-file=" + str(ROOT / "harness" / f) for f in files] +
                  ["--from-literal=qualification-policy.json=" + json.dumps(policy)])
    cases = config("qualification-cases", ["--from-file=" + str(f) for f in sorted((ROOT / "conformance").glob("*.yaml"))])
    git = json.loads((LAB_STATE / "git.json").read_text())
    fixture = config("qualification-fixture", ["--from-literal=sha=" + git["BROKKR_TEST_GIT_SHA"],
                                                  "--from-literal=origin=" + checkout_origin()])
    digest = hashlib.sha256((code + cases + fixture + gateway).encode()).hexdigest()
    manifest = (ROOT / "deploy/lab/qualification.yaml").read_text().replace(
        "metadata: {labels: {app: qualification}}", "metadata: {labels: {app: qualification}, annotations: {brokkr.io/revision: '" + digest + "'}}")
    kubectl("apply", "-f", "-", input=manifest)


if __name__ == "__main__":
    main()
