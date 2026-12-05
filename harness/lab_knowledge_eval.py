"""Evaluate a single- or multi-source Northline search through the normal lab API."""
import argparse
import json
import re
import time
from urllib import error, request
from uuid import uuid4

from conformance import api
from lab_deploy import ORIGIN
from lab_keycloak import stored


CASES = {
    "superintendent": (
        "Which superintendent has the most 'problems' occur in their department?",
        {"field_projects": "PRJ-014", "field_inspections": "IN-082", "field_purchase_orders": "PO-441"},
        [r"Dana Bell"],
    ),
    "contact": (
        "Who is the designated notice contact for project PRJ-027?",
        {"crm_contacts": "CRM-246"},
        [r"Theo Lin"],
    ),
    "unknown": (
        "Did Mara Ellis acknowledge receipt of a delay notice for PRJ-014? "
        "What can the available records establish?",
        {},
        [r"not sure|cannot|can't|could not|no (?:evidence|record|proof|confirmation|acknowledg)|"
         r"(?:do|does) not (?:show|confirm|document|establish)|unclear|unknown|unconfirmed|unable"],
    ),
    "investigation": (
        "Which Northline project has both a late material delivery and an inspection needing correction? "
        "Who should the superintendent notify, and by when? Cite the field, CRM, and signed contract records.",
        {"field_purchase_orders": "PO-441", "field_inspections": "IN-082",
         "crm_contacts": "CRM-203", "docs_contracts": "DOC-714"},
        [r"Alder Street Library", r"Mara Ellis", r"(?:two|2) business days"],
    ),
}


def records(payload):
    value = json.loads(payload)
    if isinstance(value, list):
        return [row for block in value if block.get("type") == "text" for row in records(block["text"])]
    return value.get("records", [])


def evaluate(case, run_id):
    question, expected, facts = CASES[case]
    org = "octo"
    origin = ORIGIN + "/api/orgs/" + org
    token = json.loads(stored("brokkr-config", "config.json"))["organizations"][org]["admin_token"]
    auth = "Bearer " + token
    if not run_id:
        req = request.Request(origin + "/search", json.dumps({"question": question}).encode(),
                              headers={"Authorization": auth, "Content-Type": "application/json",
                                       "Idempotency-Key": str(uuid4())})
        with request.urlopen(req, timeout=25) as response:
            run_id = json.load(response)["run_id"]
    print(f"{ORIGIN}/search?org={org}&run={run_id}", flush=True)
    deadline = time.monotonic() + 2400
    while time.monotonic() < deadline:
        try:
            run = api(origin + "/runs/" + run_id, auth=auth)
            if run.get("conclusion"):
                break
        except error.HTTPError as exc:
            if exc.code != 429 and exc.code < 500:
                raise
        except (TimeoutError, error.URLError):
            pass
        time.sleep(5)
    else:
        raise TimeoutError("Search is still pending")
    job = next(j for j in run["jobs"] if j["name"] == "search")
    if job.get("conclusion") != "success":
        raise ValueError(job.get("issues") or job.get("log") or run["conclusion"])
    outputs = job["outputs"]
    answer = outputs["result"]
    expected_outcome = "inconclusive" if case == "unknown" else "resolved"
    if outputs.get("search_outcome") != expected_outcome:
        raise ValueError(f"Expected {expected_outcome}, received {outputs.get('search_outcome')}: {answer}")
    if expected_outcome == "inconclusive":
        # Evaluate the model's own claims, including any unsupported citations.
        answer = outputs.get("draft", "")
        used = outputs.get("tool_calls_used")
        if used is None or used != outputs.get("tool_call_limit"):
            raise ValueError("The inconclusive search finished before spending its tool-call budget")
    reads = json.loads(outputs.get("source_reads", "[]"))
    observed = {f"{read['tool']}/{row['id']}" for read in reads for row in records(read["output"])}
    citations = {ref.strip() for group in re.findall(r"\[([^\]]+)\]", answer) for ref in group.split(", ")}
    required = {f"{tool}/{identifier}" for tool, identifier in expected.items()}
    missing = required.difference(citations & observed)
    unsupported = {ref for ref in citations if "/" in ref and ref not in observed}
    missing_facts = [pattern for pattern in facts if not re.search(pattern, answer, re.I)]
    print(answer)
    print("Tools read:", ", ".join(sorted({read["tool"] for read in reads})))
    if missing or missing_facts or unsupported:
        raise ValueError(f"Missing supported citations {sorted(missing)}, unsupported citations "
                         f"{sorted(unsupported)}, missing expected facts {missing_facts}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("case", choices=CASES)
    parser.add_argument("--run", help="Evaluate an existing run without queuing a new search")
    args = parser.parse_args()
    evaluate(args.case, args.run)
