import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from qualification import CASES, Comparison, write_report


class ComparisonTests(unittest.TestCase):
    def test_running_comparison_is_shared_and_new_run_has_fresh_timings(self):
        with tempfile.TemporaryDirectory() as tmp, patch("qualification.threading.Thread") as thread:
            service = Comparison(Path(tmp))
            service.start()
            first = service.snapshot()
            service.start()
            thread.return_value.start.assert_called_once()
            self.assertEqual(first["id"], service.snapshot()["id"])
            self.assertEqual(first["inventory"], CASES)
            case = {"name": CASES[0], "state": "Passed", "started": 10.25, "finished": 11.5}
            write_report(Path(tmp, first["id"], "stock.json"), {"cases": [case]})
            self.assertEqual(service.snapshot()["pools"]["stock"]["cases"][0], case)
            reopened = Comparison(Path(tmp))
            self.assertEqual(reopened.snapshot()["status"], "Interrupted")
            reopened.start()
            self.assertNotEqual(reopened.snapshot()["id"], first["id"])
            self.assertEqual(reopened.snapshot()["pools"], {})

    def test_archived_results_from_another_batch_cannot_qualify_a_release(self):
        import json
        with tempfile.TemporaryDirectory() as directory:
            target = Path(directory)
            cfg = target / "config.json"
            cfg.write_text(json.dumps({"organizations": {key: {"admin_token": "test"} for key in ("acme", "octo")}}))
            service = Comparison(target)
            for pool, batch in [("stock", "previous"), ("playlet", "current")]:
                rows = [{"name": name, "batch": batch, "state": "Passed"} for name in CASES]
                write_report(target / (pool + ".json"), {"backend": pool, "cases": rows})
            with patch.dict("os.environ", BROKKR_CONFIG=str(cfg)), patch("qualification.subprocess.run") as run:
                run.return_value.returncode = 0
                service.execute({"id": "current"}, target)
            self.assertEqual(service.read()["status"], "Interrupted")


class PlayletRunnerTests(unittest.TestCase):
    def test_only_the_gateway_receives_kvm_and_only_listener_receives_identity(self):
        from playlet_pool import pod_spec
        spec = pod_spec({"secret": {"secretName": "enrollment"}}, {"emptyDir": {}}, 30)
        gateway, = spec["initContainers"]
        worker, = spec["containers"]
        self.assertEqual(gateway["resources"]["limits"]["devic.es/brokkr-kvm"], "1")
        self.assertNotIn("devic.es/brokkr-kvm", worker.get("resources", {}).get("limits", {}))
        self.assertFalse(spec["automountServiceAccountToken"])
        self.assertNotIn("identity", [v["name"] for v in gateway["volumeMounts"]])
        self.assertTrue(next(v for v in worker["volumeMounts"] if v["name"] == "identity")["readOnly"])

    def test_conflicting_profile_edits_preserve_other_workers_and_release_only_ours(self):
        import copy
        from urllib.error import HTTPError
        from playlet_runner import assign

        class Registry:
            workers = {"existing": {"labels": {"team": "other"}}}
            race = True

            def call(self, _, method="GET", data=None):
                if method == "GET":
                    return {"governance": {"workers": copy.deepcopy(self.workers)}}
                if self.race:
                    self.race = False
                    self.workers["concurrent"] = {}
                    raise HTTPError("registry", 409, "Conflict", {}, None)
                self.workers = data["governance"]["workers"]

        registry = Registry()
        with patch("playlet_runner.time.sleep"):
            assign(registry, "ours", {"labels": {"team": "ci"}})
            self.assertEqual(set(registry.workers), {"existing", "concurrent", "ours"})
            assign(registry, "ours", None)
            self.assertEqual(set(registry.workers), {"existing", "concurrent"})
