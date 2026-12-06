import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import workflow_fuzz as fuzz


class WorkflowFuzzTest(unittest.TestCase):
    def test_seed_replays_every_production_and_dependencies_are_acyclic(self):
        seen = set()
        for seed in range(50):
            trace = {}
            doc = fuzz.workflow(seed, lambda k, j: trace.update({k: j}))
            self.assertEqual(fuzz.workflow(seed), doc)
            self.assertEqual(trace, doc["jobs"])
            earlier = set()
            for name, job in trace.items():
                self.assertIn(job.get("needs"), earlier | {None})
                earlier.add(name)
                seen.update(step["name"] for step in job["steps"])
        self.assertIn("Matrix value", seen)
        self.assertIn("Read dependency", seen)

    def test_stock_log_prefixes_and_command_echo_are_excluded(self):
        raw = '2026-12-05T02:29:47.3705522Z echo "BROKKR_FUZZ output=v1"\n2026-12-05T02:29:47.4617432Z BROKKR_FUZZ output=v1\n'
        self.assertEqual(fuzz.MARKER.findall(raw), fuzz.MARKER.findall("BROKKR_FUZZ output=v1\n"))
        self.assertEqual(fuzz.MARKER.findall(raw), ["output=v1"])

    def test_pair_uses_identical_workflow_and_independent_pools_and_keys(self):
        sent = []
        run = {"status": "completed", "conclusion": "success", "jobs": []}
        def api(path, **kwargs):
            if kwargs:
                sent.append(kwargs)
                return {"run_id": str(len(sent))}
            return run
        with patch.object(fuzz, "call", api):
            pair = fuzz.compare(fuzz.workflow(12), "sample")
        self.assertTrue(pair["match"])
        self.assertEqual(sent[0]["data"], sent[1]["data"])
        self.assertEqual({s["headers"]["X-Brokkr-Runner-Pool"] for s in sent}, set(fuzz.POOLS.values()))
        self.assertNotEqual(sent[0]["headers"]["Idempotency-Key"], sent[1]["headers"]["Idempotency-Key"])

    def test_invalid_actions_context_never_reaches_a_runner(self):
        doc = fuzz.workflow(7)
        doc["jobs"]["job0"]["steps"][0]["run"] = "echo ${{ niro.activity }}"
        with patch.object(fuzz, "call") as api:
            with self.assertRaisesRegex(fuzz.InvalidWorkflow, "niro"):
                fuzz.compare(doc, "invalid")
            api.assert_not_called()

    def test_both_backends_must_pass(self):
        with TemporaryDirectory() as tmp:
            gates = {key: Path(tmp, key) for key in fuzz.POOLS}
            def write(key, outcome):
                gates[key].write_text(json.dumps({"backend": key, "cases": [{"name": "echo", "state": outcome}]}))
            with patch.object(fuzz, "GATES", gates):
                write("stock", "Passed")
                self.assertFalse(fuzz.ready({"echo"}))
                write("playlet", "Failed")
                self.assertFalse(fuzz.ready({"echo"}))
                write("playlet", "Passed")
                self.assertTrue(fuzz.ready({"echo"}))

    def test_shrink_replays_discrepancy_and_removes_unrelated_jobs(self):
        doc = fuzz.workflow(0)
        def compare(d):
            step = {"name": "Produce", "conclusion": "success", "output": ["value"]}
            def view(value):
                return {"conclusion": "success", "jobs": [{"name": "job0", "conclusion": "success",
                        "steps": [{**step, "output": [value]}]}]}
            return {"results": {"stock": view("one"), "playlet": view("two")}}
        reduced = fuzz.minimize(doc, compare(doc), compare)
        self.assertTrue(reduced["reproduced"])
        self.assertEqual(list(reduced["workflow"]["jobs"]), ["job0"])
        self.assertEqual(len(reduced["workflow"]["jobs"]["job0"]["steps"]), 1)
