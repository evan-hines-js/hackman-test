import base64
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pledge_soak_search as soak


class PledgeSampleTests(unittest.TestCase):
    def test_one_read_has_a_tenant_and_identifies_search(self):
        for origin in ["http://example.org", "https://person@example.org", "https://example.org/path"]:
            with self.assertRaises(ValueError):
                soak.insights_request(origin, "acme", "test")
        req = soak.insights_request("https://example.org", "acme", "test")
        self.assertEqual(req.get_method(), "GET")
        self.assertEqual(req.full_url, "https://example.org/tenants/acme/insights?limit=16")
        self.assertEqual(req.get_header("X-pledge-tenant"), "acme")
        self.assertEqual(req.get_header("User-agent"), "hackman-search/0.1")
        self.assertEqual(req.get_header("Authorization"), "Bearer test")
        self.assertIsNone(soak.NoRedirect().redirect_request(req, None, 302, "", {}, "/other"))

    def test_one_reservation_survives_process_restart(self):
        with TemporaryDirectory() as folder:
            state = Path(folder) / "state"
            self.assertTrue(soak.reserve(state, 100))
            self.assertFalse(soak.reserve(state, 399))
            self.assertTrue(soak.reserve(state, 400))

    def test_only_scoped_claim_facts_reach_the_workspace(self):
        row = {"claim_id": "acme--case.2", "reason": "judgment_stale", "sequence": 7,
               "since": "2026-03-05T16:01:03Z", "receipt": "sensitive", "action": "sensitive"}
        raw = {"attention": {"rows": [row, dict(row, sequence=9), {"claim_id": None}]},
               "integrations": ["sensitive"]}
        snapshot = soak.project(raw, "acme", "capture-time")
        self.assertEqual(snapshot, [{"id": "acme--case.2", "title": "Operator attention",
                                    "text": "Pledge soak sample for acme, captured capture-time.\n"
                                    "2026-03-05T16:01:03Z judgment stale (claim sequence 7).\n"
                                    "2026-03-05T16:01:03Z judgment stale (claim sequence 9)."}])
        with patch.object(soak, "kubectl") as kubectl:
            soak.publish("acme", snapshot)
            manifest = json.loads(kubectl.call_args.kwargs["input"])
            self.assertEqual(manifest["metadata"]["namespace"], "brokkr-lab")
            result = base64.b64decode(manifest["data"]["acme.json"])
            self.assertNotIn(b"sensitive", result)
            self.assertEqual(json.loads(result), snapshot)
        with self.assertRaises(ValueError):
            soak.project(raw, "other", "capture-time")
        with self.assertRaises(ValueError):
            soak.project({"attention": {"rows": [row] * 17}}, "acme", "capture-time")
