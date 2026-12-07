"""Qualify signed push delivery from a disposable Gitea repository to Hackman."""
import base64
from contextlib import ExitStack
import os
import secrets
import time
from urllib.parse import urlencode, urlsplit, urlunsplit
from uuid import uuid4

from conformance import api, match


def qualify(tenant, forge_api, forge_auth, forge_origin, webhook_origin=None):
    """Uses a new repository owned by the supplied test tenant and an enrolled runner."""
    name = "push-check-" + uuid4().hex[:12]
    full_name = tenant.org + "/" + name
    repo_api = forge_api + "/repos/" + full_name
    secret = secrets.token_urlsafe(40)
    if api(forge_api + "/user", auth=forge_auth)["login"] != tenant.org:
        raise ValueError("Gitea credentials must belong to the qualification organization")
    with ExitStack() as cleanup:
        repo = api(forge_api + "/user/repos", "POST",
                   {"name": name, "auto_init": True, "private": False}, forge_auth)
        cleanup.callback(api, repo_api, "DELETE", auth=forge_auth)
        # An unrelated broken workflow must not suppress the matching workflow on push.
        api(repo_api + "/contents/.github/workflows/a-invalid.yml", "POST", {
            "branch": repo["default_branch"], "message": "Add invalid sibling workflow",
            "content": base64.b64encode(b"on: [").decode()}, forge_auth)
        connection = tenant.call("/repositories", "POST", {
            "origin": forge_origin, "repository": full_name, "webhook_secret": secret})
        cleanup.callback(tenant.call, "/connections/" + connection["id"], "DELETE")
        hook = connection["webhook"]
        if webhook_origin:
            origin = urlsplit(webhook_origin)
            hook = urlunsplit((origin.scheme, origin.netloc, urlsplit(hook).path, "", ""))
        api(repo_api + "/hooks", "POST", {"type": "gitea", "active": True, "events": ["push"],
            "config": {"url": hook, "content_type": "json", "secret": secret}}, forge_auth)
        source = """name: Verify repository push
on: push
jobs:
  verify:
    name: Pushed commit ${{ github.sha }}
    runs-on: self-hosted
    steps:
      - name: Check delivered revision
        env:
          PUSHED_REVISION: ${{ github.event.after }}
        run: |
          test "$PUSHED_REVISION" = "$GITHUB_SHA"
          test -n "$GITHUB_SHA"
          echo "Verified $GITHUB_REPOSITORY at $GITHUB_SHA"
"""
        commit = api(repo_api + "/contents/.github/workflows/repository-push.yml", "POST", {
            "branch": repo["default_branch"], "message": "Qualify signed push",
            "content": base64.b64encode(source.encode()).decode()}, forge_auth)["commit"]["sha"]
        history = "/runs?" + urlencode({"repository": full_name})
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            matches = [run for run in tenant.call(history)["runs"]
                       if run["repository"] == full_name and run["workflow"] == "Verify repository push"]
            if matches:
                break
            time.sleep(1)
        else:
            raise TimeoutError("Gitea push did not create a Hackman run for " + full_name)
        if len(matches) != 1:
            raise AssertionError("one push created multiple runs")
        if matches[0]["sha"] != commit or matches[0]["git_ref"] != "refs/heads/" + repo["default_branch"]:
            raise AssertionError("repository run history reported a different revision")
        result = tenant.wait("/runs/" + matches[0]["id"])
        match(result, {"run": {"conclusion": "success"}, "jobs": [{
            "name": "Pushed commit " + commit, "conclusion": "success",
            "steps": [{"name": "Check delivered revision", "conclusion": "success"}]}],
            "logs_contain": [f"Verified {full_name} at {commit}"]})
        job, = result["jobs"]
        return {"repository": full_name, "commit": commit, "run": matches[0]["id"],
                "job": job["name"], "conclusion": job["conclusion"]}


if __name__ == "__main__":
    import json
    from conformance import Tenant
    tenant = Tenant(os.environ["BROKKR_ORG"], os.environ["BROKKR_ADMIN_TOKEN"])
    print(json.dumps(qualify(tenant, os.environ["GITEA_API"], os.environ["GITEA_AUTH"],
                             os.environ["BROKKR_TEST_GIT_ORIGIN"], os.getenv("BROKKR_WEBHOOK_ORIGIN"))))
