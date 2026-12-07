"""Import the test inputs and oracles from a clean, pinned languageservices checkout."""
import json
from pathlib import Path
import subprocess
import sys

REVISION = "8e5973b4c9a14ebd526a44799823ac168dbcd291"
HERE = Path(__file__).resolve().parent


def write(name, value):
    (HERE / name).write_text(json.dumps(value, ensure_ascii=False, separators=(",", ":")) + "\n")


def main(source):
    # Read blobs from Git so local edits or untracked files cannot change the oracle.
    def git(*args):
        return subprocess.check_output(["git", "-C", source, *args], text=True)

    def files(directory):
        for name in git("ls-tree", "--name-only", REVISION + ":" + directory).splitlines():
            yield name, git("show", f"{REVISION}:{directory}/{name}")

    schema = json.loads(git("show", REVISION + ":workflow-parser/src/workflow-v1.0.json"))
    definitions = schema["definitions"]
    events = {}
    for event, definition in definitions["on-mapping-strict"]["mapping"]["properties"].items():
        activity = definitions.get(definition + "-activity-type", {})
        events[event] = activity.get("allowed-values", [])
    write("events.json", events)
    workflows = []
    for name, body in files("workflow-parser/testdata/reader"):
        docs = body.split("\n---\n")
        expected = json.loads(docs[-1])
        if len(docs) % 2 != 1:
            raise ValueError(f"malformed multi-document reader case {name}")
        workflows.append({"name": name, "workflow": docs[1], "settings": docs[0],
                          "sources": dict(zip(docs[2:-1:2], docs[3:-1:2])),
                          "accept": not expected.get("errors")})
    (HERE / "workflows.jsonl").write_text(
        "".join(json.dumps(case, ensure_ascii=False) + "\n" for case in workflows))
    expressions = {name: json.loads(body) for name, body in files("expressions/testdata") if name.endswith(".json")}
    write("expressions.json", expressions)
    (HERE / "LICENSE").write_text(git("show", REVISION + ":LICENSE"))


if __name__ == "__main__":
    main(sys.argv[1])
