import unittest
from conformance import match


class MatcherTest(unittest.TestCase):
    def test_duplicate_step_names_match_positional_logs_and_regex(self):
        steps = [{"name": "build", "log": "v=12", "conclusion": "success"},
                 {"name": "build", "log": "done", "conclusion": "success"}]
        run = {"status":"completed", "jobs":[{"name":"job", "steps":steps}]}
        spec = {"run":{"status":"completed"}, "jobs":[{"name":"job","steps":[
            {"name":"build", "conclusion":"success","log_matches":[r"v=\d+"]},
            {"name":"build", "log_contains":["done"], "log_not_contains":["secret"]}]}]}
        match(run, spec)
        baseline = list(steps)
        for bad in (baseline[::-1], baseline + baseline, baseline[:1],
                    [baseline[0], dict(baseline[1], log="done secret")]):
            with self.subTest(steps=bad):
                run["jobs"][0]["steps"] = bad
                with self.assertRaises(AssertionError):
                    match(run, spec)


class SuitePoolTest(unittest.TestCase):
    def test_shared_runners_span_cases_and_are_released_after_failure(self):
        from contextlib import contextmanager
        from unittest.mock import patch
        import conformance

        active = set()
        registrations = []
        cases = {}

        @contextmanager
        def runner(tenant, *, dind=False):
            identity = len(registrations)
            registrations.append((tenant.pool, dind))
            active.add(identity)
            try:
                yield identity
            finally:
                active.remove(identity)

        def check(tenant, name, spec):
            self.assertEqual(active, {0, 1, 2})
            cases[name] = tenant.pool
            if name == "failure":
                raise AssertionError("deliberate failure")

        specs = {"one": {}, "two": {}, "docker": {"needs_docker": True}, "failure": {}}
        with patch.dict(conformance.os.environ, BROKKR_URL="http://localhost", BROKKR_ADMIN_TOKEN="test"), \
             patch.object(conformance.Tenant, "runner", runner), patch.object(conformance, "wait_ready") as ready, \
             patch.object(conformance, "check_case", check), patch("builtins.print"):
            self.assertEqual(conformance.run_suite(list(specs), specs, None), 1)
        self.assertEqual(ready.call_count, 3)
        self.assertEqual(registrations, [(cases["one"], False), (cases["two"], False), (cases["docker"], True)])
        self.assertEqual(cases["one"], cases["two"])
        self.assertNotEqual(cases["one"], cases["docker"])
        self.assertFalse(active)
