"""Open the live run before starting its stock GitHub Actions runner."""
import json
from pathlib import Path
import re
import webbrowser

from conformance import match

CASE = "00040_uses_action"


def watch(tenant, origin, viewer_token, start_runner, runner_name):
    fixture = json.loads(Path(__file__).with_name("expected.json").read_text())[CASE]
    path = tenant.submit(CASE, fixture["event"])
    run_id = path.split("/")[-1]
    if not re.fullmatch(r"[a-zA-Z0-9-]+", run_id):
        raise ValueError("unexpected run ID")
    print(f"Live run: {origin}{path}?org={tenant.org}", flush=True)
    if not webbrowser.open(f"{origin}/view?run={run_id}#{viewer_token}"):
        print("Browser unavailable. Following the run in this terminal.", flush=True)
    with start_runner():
        result = tenant.wait(path)
        for job in result["jobs"]:
            if job.get("runner") != runner_name:
                raise AssertionError(f"Expected {runner_name} to execute the job, got {job.get('runner')}")
            print(f'Runner: {job["runner"]}', flush=True)
            for step in job["steps"]:
                print(f'{job["name"]} / {step["name"]} ({step["conclusion"]})')
                print(step["log"] or "(no output)", flush=True)
        match(result, fixture["expect"])
