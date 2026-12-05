import json
from pathlib import Path
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from concurrent.futures import ThreadPoolExecutor

import load_wave as load


class WaveTest(unittest.TestCase):
    def setUp(self):
        self.specs = json.loads(Path(__file__).with_name("expected.json").read_text())

    def test_shuffled_inventory_and_qualification(self):
        cases = [{"name": n, "state": "Passed"} for n in self.specs]
        self.assertTrue(load.qualified(cases, self.specs))
        cases[-1]["state"] = "Queued"
        self.assertFalse(load.qualified(cases, self.specs))
        self.assertFalse(load.qualified(cases[:-1], self.specs))
        eligible = {n for n, s in self.specs.items() if load.CONTROL_CASES.isdisjoint(s)}
        for n, copies in enumerate([10, 15, 20, 10], 1):
            wave = load.new_wave(n, self.specs, {})
            names = [r["name"] for r in wave["items"]]
            self.assertEqual(set(names), eligible)
            self.assertTrue(all(names.count(name) == copies for name in eligible))

    def test_admission_retry_preserves_identity_and_counts_pressure(self):
        w = load.new_wave(1, self.specs, {})
        w["items"] = [{"name": "00000_echo"}]
        root = Path(__file__).resolve().parents[1] / "conformance"
        with patch.object(load,"ROOT",root), patch.object(load,"call",side_effect=[
                HTTPError("test",429,"busy",{},None), {"run_id":"r"}]) as api, ThreadPoolExecutor(1) as workers:
            for expected in [True,False]:
                self.assertEqual(load.batch(workers,{"wave":w},[0],load.submit,self.specs),expected)
        self.assertEqual(api.call_args_list[0],api.call_args_list[1])
        stats = load.summary(w)
        self.assertEqual((stats["retry_count"],stats["throttled"],stats["accepted"],stats["backlog"]),(1,1,1,1))

    def test_restart_finishes_persisted_wave_before_next_wave_and_gap(self):
        import tempfile
        from contextlib import ExitStack
        from unittest.mock import Mock
        with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
            root = Path(tmp)
            specs = {"echo":{"expect":{}}}
            (root/"expected.json").write_text(json.dumps(specs))
            (root/"git.json").write_text("{}")
            (root/"suite").write_text(json.dumps({"cases":[{"name":"echo","state":"Passed"}]}))
            statefile = root/"state"
            wave = load.new_wave(1,specs,{})
            wave.update(started=100,items=[{"name":"echo","id":"original","accepted":100,"ms":2}])
            statefile.write_text(json.dumps({"wave":wave,"history":[]}))
            clock = [105]
            for key,val in [("ROOT",root),("STATE",statefile),("SUITE",root/"suite")]:
                stack.enter_context(patch.object(load,key,val))
            stack.enter_context(patch.object(load.time,"time",lambda:clock[0]))
            stack.enter_context(patch.object(load.time,"monotonic",lambda:clock[0]))
            stack.enter_context(patch.object(load.time,"sleep",lambda duration:clock.__setitem__(0,clock[0]+duration)))
            stack.enter_context(patch.object(load,"completed",return_value=[0]))
            stack.enter_context(patch.object(load,"check",return_value={"done":105,"jobs":1,"ok":True}))
            stack.enter_context(patch("builtins.print"))
            submit = stack.enter_context(patch.object(load,"submit",Mock(side_effect=AssertionError("resubmitted accepted run"))))
            class NextWave(Exception):
                pass
            def second(number, *_):
                self.assertEqual(number,2)
                history = json.loads(statefile.read_text())["history"]
                self.assertEqual(history[0]["finished"],1)
                self.assertEqual(clock[0]-history[0]["ended"],15)
                raise NextWave
            stack.enter_context(patch.object(load,"new_wave",second))
            with self.assertRaises(NextWave):
                load.drive()
            submit.assert_not_called()
