import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from report_feed import retained


class RetainedReportTest(unittest.TestCase):
    def test_saved_side_isolated_and_never_reported_as_live(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            self.assertIn("No saved results", retained("waves", "stock", root)["phase"])
            (root / "waves.json").write_text(json.dumps({"version": 2,
                "stock": {"history": [{"number": 3}], "wave": None},
                "libkrun": {"history": [], "wave": None}}))
            self.assertEqual(retained("waves", "stock", root)["history"], [{"number": 3}])
            self.assertEqual(retained("waves", "libkrun", root)["history"], [])
            (root / "fuzz.json").write_text('{"phase":"Comparing","matched":4}')
            fuzz = retained("fuzz", "fuzz", root)
            self.assertIn("offline", fuzz["phase"])
            self.assertEqual((fuzz["matched"], fuzz["last_phase"]), (4, "Comparing"))
