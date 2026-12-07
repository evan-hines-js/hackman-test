import unittest
from pathlib import Path
from conformance import match


class PlayletPoolTest(unittest.TestCase):
    def test_disposable_worker_shares_only_gateway_base_images(self):
        import json
        from types import SimpleNamespace
        from unittest.mock import patch
        from playlet_runner import kubernetes

        tenant = SimpleNamespace(origin="http://broker", org="octo")
        with patch.dict("os.environ", BROKKR_QUALIFICATION_IMAGE_CACHE_CLAIM="test-images"), \
             patch("lab_run.kubectl") as kube:
            with kubernetes(tenant, "test-registration"):
                spec = json.loads(kube.call_args.kwargs["input"])["spec"]
        volume = next(v for v in spec["volumes"] if "persistentVolumeClaim" in v)
        self.assertEqual(volume["persistentVolumeClaim"]["claimName"], "test-images")
        mounts = [(c["name"], m["mountPath"], m.get("readOnly")) for c in spec["initContainers"] + spec["containers"]
                  for m in c["volumeMounts"] if m["name"] == volume["name"]]
        self.assertEqual(mounts, [("seed-images", "/seed", True)])
        self.assertIn({"name": "state", "emptyDir": {}}, spec["volumes"])

    def test_vm_identity_matches_the_gateway_primary_identity(self):
        from playlet_pool import gateway_config, pod_spec

        directory = Path(__file__).resolve().parents[1] / "deploy/lab/openshell"
        config = gateway_config(directory)["gateway.toml"].splitlines()
        pod = pod_spec({"emptyDir": {}}, {"emptyDir": {}}, 30)["securityContext"]
        self.assertIn(f"sandbox_uid = {pod['runAsUser']}", config)
        self.assertIn(f"sandbox_gid = {pod['runAsGroup']}", config)
        self.assertTrue(pod["runAsNonRoot"])


class RunObservationTest(unittest.TestCase):
    def test_polling_the_same_run_recovers_from_transport_timeouts(self):
        import socket
        import ssl
        from urllib.error import HTTPError, URLError
        from unittest.mock import Mock, patch
        from conformance import Tenant

        tenant = object.__new__(Tenant)
        tenant.observe = None
        done = {"status": "completed", "conclusion": "success"}
        tenant.call = Mock(side_effect=[URLError(socket.timeout()), URLError(ssl.SSLEOFError()), ConnectionResetError(),
                                        HTTPError("/run", 502, "upstream unavailable", {}, None), done])
        with patch("conformance.time.sleep"):
            self.assertEqual(tenant.wait("/run"), done)
        self.assertEqual([call.args for call in tenant.call.call_args_list], [("/run",)] * 5)
        tenant.call = Mock(side_effect=URLError("invalid transport configuration"))
        with self.assertRaises(URLError):
            tenant.wait("/run")
        tenant.call = Mock(side_effect=HTTPError("/run", 401, "unauthorized", {}, None))
        with self.assertRaises(HTTPError):
            tenant.wait("/run")


class MatcherTest(unittest.TestCase):
    def test_cleanup_marker_requires_execution_and_success(self):
        spec = {"run": {"conclusion": "success"}, "logs_contain": ["cleanup finished"]}
        run = {"conclusion": "success", "jobs": [{"steps": [
            {"log": None}, {"log": "cleanup finished"}
        ]}]}
        match(run, spec)
        run["conclusion"] = "failure"
        with self.assertRaises(AssertionError):
            match(run, spec)
        run["conclusion"] = "success"
        run["jobs"][0]["steps"].pop()
        with self.assertRaises(AssertionError):
            match(run, spec)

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
    def test_busy_general_runner_does_not_start_a_second_timer_or_block_docker(self):
        from contextlib import nullcontext
        from threading import Event
        from unittest.mock import patch
        import conformance

        docker_started = Event()
        first_finished = Event()
        specs = {"first": {}, "second": {}, "container": {"needs_docker": True}}

        def check(tenant, name, spec):
            if name == "container":
                docker_started.set()
            elif name == "first":
                self.assertTrue(docker_started.wait(3))
                first_finished.set()
            else:
                self.assertTrue(first_finished.is_set())

        with patch.dict(conformance.os.environ, BROKKR_URL="http://localhost",
                        BROKKR_ADMIN_TOKEN="test", BROKKR_SUITE_GENERAL_RUNNERS="1"), \
             patch.object(conformance.Tenant, "runner", return_value=nullcontext(None)), \
             patch.object(conformance, "wait_ready"), patch.object(conformance, "check_case", check):
            self.assertEqual(conformance.run_suite(list(specs), specs, None), 0)

    def test_single_workflow_uses_available_job_slots(self):
        from contextlib import nullcontext
        from unittest.mock import patch
        import conformance

        specs = {"fanout": {"expect": {"jobs": ["first", "second", "third", "fourth"]}}}
        with patch.dict(conformance.os.environ, BROKKR_URL="http://localhost",
                        BROKKR_ADMIN_TOKEN="test", BROKKR_SUITE_GENERAL_RUNNERS="3"), \
             patch.object(conformance.Tenant, "runner", return_value=nullcontext(None)), \
             patch.object(conformance, "wait_ready") as ready, \
             patch.object(conformance, "check_case"), patch("builtins.print"):
            self.assertEqual(conformance.run_suite(list(specs), specs, None), 0)
        self.assertEqual(ready.call_count, 3)

    def test_report_follows_scheduler_phases_for_all_exclusive_fixtures(self):
        from contextlib import nullcontext
        from unittest.mock import Mock, patch
        import conformance

        specs = {"restart": {"restart_scheduler_after": 2}, "ordinary": {},
                 "loss": {"kill_runner_after": 1}, "secret": {"secrets": {}},
                 "vars": {"variables": {}}, "supersede": {"supersede_running": True},
                 "cancel": {"cancel_after": 3}, "isolation": {"cross_tenant": True},
                 "wire": {"expect_unauthorized_wire": True}, "registration": {"expect_registration_rejected": True}}
        report = Mock()
        with patch.dict(conformance.os.environ, BROKKR_URL="http://localhost", BROKKR_ADMIN_TOKEN="test"), \
             patch.object(conformance.Tenant, "runner", return_value=nullcontext(None)), \
             patch.object(conformance, "wait_ready"), patch.object(conformance, "check_case"), patch("builtins.print"):
            self.assertEqual(conformance.run_suite(list(specs), specs, report), 0)
        self.assertEqual([c.args for c in report.begin.call_args_list], [
            ("ordinary", "parallel"), ("restart", "sequential"), ("loss", "sequential"),
            ("secret", "sequential"), ("vars", "sequential"), ("supersede", "sequential"),
            ("cancel", "sequential"), ("isolation", "sequential"), ("wire", "sequential"),
            ("registration", "sequential"),
        ])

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
