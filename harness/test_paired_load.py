import json
from pathlib import Path
import unittest

import paired_load


class PairedLoadTest(unittest.TestCase):
    def test_migration_preserves_inflight_stock_and_both_new_pools_share_a_wave(self):
        legacy = {"history": [], "wave": {"number": 2, "key": "submitted", "items": [{"id": "existing"}]}}
        state = paired_load.open_state(legacy)
        self.assertEqual(state["stock"]["wave"]["items"][0]["id"], "existing")
        self.assertIsNone(state["playlet"]["wave"])
        specs = json.loads(Path(__file__).with_name("expected.json").read_text())
        paired_load.begin(state, specs, {})
        stock, native = (state[k]["wave"] for k in paired_load.BACKENDS)
        self.assertEqual(stock["started"], native["started"])
        self.assertEqual(stock["items"], native["items"])
        self.assertNotEqual(stock["key"], native["key"])
        self.assertEqual((stock["backend"], native["backend"]), paired_load.BACKENDS)
        self.assertEqual(paired_load.open_state(state), state)
