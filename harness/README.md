# Stock Actions conformance

`make conformance CASES="00000 00020 00040"` starts suite-scoped stock runners, submits the unmodified echo, dependency and marketplace workflows, and checks their actual job results, step order and logs. `make conformance` runs the complete upstream inventory and reports each failure. `python3 harness/conformance.py --list` checks the YAML inventory against the original expected results without starting Docker. The Rust tests exercise the API and actor separately.

For a self-contained local broker, `make local-test CASES="00000 00020 00024 00040"` builds the Rust service, starts PostgreSQL and Redpanda, and builds the runner image from the upstream Dockerfile. `make local-up` starts just the durable services. `BROKKR_PORT` selects the host-side port (4080 by default). The runner resolves `http://brokkr` on its Compose network. The storage network is private to the control plane. Generated test credentials live in `harness/.state`, and `make local-down` preserves the volumes for restart.

`make local-s3` adds MinIO on the storage network, registers a stock runner, and runs `actions/upload-artifact@v4` and `actions/download-artifact@v4` in separate jobs. It then uses MinIO’s client to fetch the producing job’s content-addressed archive and compare the stored file with the run ID. This fixture uses the GitHub server context. The upstream `00070` fixture separately exercises a Gitea server context.

For an independently provisioned broker, use an `octo` organization on a broker that supports suite-scoped runner pools. The upstream fixtures assert literal repository and owner names. Build the image using the pinned upstream Dockerfile in `../brokkr/brokkr/harness`. Set `BROKKR_URL` to the broker origin reachable by the runner on the scheme's default port, and `BROKKR_ADMIN_TOKEN` to the bootstrap credential for the test organization. `BROKKR_ADMIN_URL` can select a separate host-side address. `BROKKR_RUNNER_NETWORK` and `BROKKR_RUNNER_IMAGE` select an existing Docker network and an alternate image tag.

| Cases | Additional setup |
| --- | --- |
| `00023` | The driver kills its own disposable runner, then waits for the real lease timer. |
| `00024` | Set `BROKKR_TEST_BROKER_CONTAINER` to a **disposable** control-plane container backed by Kafka and PostgreSQL. The driver restarts this container during a job. |
| `00025`, `00043` | The driver creates and removes the fixture's repository settings. The test requires those names to be unused. |
| `00027` | Supply `BROKKR_SECOND_ORG` and `BROKKR_SECOND_ADMIN_TOKEN` for another empty test organization. |
| `00050`, `00051` | Configure the broker's RSA signing key for OIDC and provenance. |
| `00060`, `00061`, `00063` | Seed the upstream checkout fixture in Gitea under `octo/checkout-demo` with its README, composite action and Docker action. Configure its checkout credential in the broker and set `BROKKR_TEST_GIT_ORIGIN` and `BROKKR_TEST_GIT_SHA`. |
| `00062`, `00063` | Set `BROKKR_TEST_DOCKER_HOST` to a dedicated Docker daemon reachable by the runner and `BROKKR_TEST_WORK_VOLUME` to the named volume shared at `/home/runner/_work` with that daemon. |

`expected.json` is a JSON transcription of the 35 literal `.expected.exs` maps in the upstream conformance directory. Case `00052` exercises the original Brokkr no-op contract for `actions/attest-build-provenance@v1`. Signing declared build subjects is covered separately by `00051`. On non-GitHub forges, case `00070` uses the bundled v4 upload and download clients. These retain the upstream ZIP format and target Hackman’s Results service, including when checkout uses Gitea. The client bundles remove the upstream hostname check for GHES. Their upstream revisions and reproducible packaging procedure are in `harness/package_actions.py`. Explicit Git SHA references always resolve to their upstream code.

To watch the upstream GitHub Actions runner in the Pledge lab, run `make lab-run` on a host with lab network access and Docker Buildx configured to push to the lab registry. The launcher uses the lab's `pledge` kubeconfig context, builds amd64 images, pins both images by their returned registry digests and creates a disposable pod in `brokkr-lab`. The broker uses Brando's in-memory adapter for this demonstration. Its listener is private to the pod. The launcher opens the submitted run through a loopback port-forward, then registers the upstream runner and checks the downloaded JavaScript action's actual step log for `Hello, Hackman!`. Ctrl-C closes the tunnel and removes this launch's pod and secret. `python3 -B harness/lab_run.py --render` prints the pod manifest offline.

For the same live runner demonstration using the durable local Compose stack, run `make local-view`. Both launchers open a read-only browser session scoped to the demonstration organization and expiring after 30 minutes.

## Lab workspace runner

Run `python3 -B harness/lab_worker.py` to enroll the stock runner for the `octo` workspace. Kubernetes keeps one `workspace-runner` replica online and mounts its enrolled identity on restart. The registration token is used only during enrollment. The worker accepts `self-hosted` jobs and also advertises `workspace`. It has no Docker daemon.

The full suite starts two general-purpose runners and a Docker-capable runner, waits for their listeners, and removes them when the suite ends. A selected subset starts only the runner types it needs. Up to three independent cases run concurrently. Cases that change repository settings or restart the broker run alone. The registration-rejection, lost-runner and cross-tenant checks create temporary runners for the behavior they exercise.

The driver sets `X-Brokkr-Runner-Pool` when requesting a registration token and submitting a workflow. The authenticated registration binds the runner to that pool. Jobs require both the same pool and matching workflow labels. Each suite gets new pool names, so the workspace runner stays available. The broker-restart fixture briefly restarts the shared control plane.

## Continuous lab load

`python3 -B harness/lab_load.py` installs the wave controller and four load runners in `brokkr-lab`. The public conformance page shows live admission, completions, backlog, submission p95, retries, unexpected fixture results and the last 12 drained waves. Each wave shuffles 10, 15 or 20 copies of the 29 workflow fixtures in rotation. A full 35-case qualification gates the start of each wave. Registration rejection, explicit cancellation, lost runners, broker restart, wire authentication and cross-tenant isolation run in qualification. The load driver checks the workflows' expected jobs, steps and logs. Its secret and variable fixtures use the dedicated `octo/load-fixtures` settings scope.

The controller runs up to eight submissions at once. It measures admission through the in-cluster Hackman service and counts jobs from terminal workflows. Jobs per second includes submission and drain time and excludes the 15-second inter-wave gap. Submission p95 covers acknowledged HTTP calls. A workflow that intentionally fails and matches its assertions counts as an expected result. Progress and idempotency keys persist on the `load-waves` volume so restarting the controller resumes its wave. To pause submissions, scale the `load-waves` deployment to zero. Its accepted work continues on the load runners. Restore its replica to one to resume.


## Embedded Linux runner

The lab worker uses libkrun 1.19.8, libkrunfw 5.6.4 and a pinned Debian guest containing Bash, Git, Node 20/24 and Docker. The worker opens KVM on Linux. The pod requests one device from the Hackman device plugin and holds its listener credential outside the guest. Each job boots a fresh VM with a private QCOW2 overlay, a read-only base disk and a separate read-only job assignment. Docker actions use a daemon inside that VM.

On the Linux amd64 builder, check out the sibling Pledge revision in `pledge.rev`. With Cargo, a C toolchain, Git, crane, skopeo, bsdtar, npm, Node.js, mke2fs and qemu-img installed, run:

```sh
harness/krun_image.sh /var/tmp/krun-build 10.0.0.206:5443/brokkr/krun-worker:lab
```

Reconcile the lab with the published image digest, then run both qualifications. `BROKKR_ENROLL_BIN` points to the locally built Rust worker binary for the one-time enrollment.

```sh
python3 -B harness/lab_krun.py "10.0.0.206:5443/brokkr/krun-worker@$(cat /var/tmp/krun-build/image.digest)"
python3 -B harness/lab_suite.py --backend both
```

The two qualifications share a batch ID, rendezvous at each fixture and restart the broker once for the recovery case. After both suites pass, the load controller submits identical shuffled waves to separate pools and waits for both to drain before the 15-second pause. The controller preserves any previously submitted stock wave across the upgrade.

The workflow fuzzer builds seeded workflows with dependencies, matrices, outputs, failure conditions and environment overrides. Before either submission, actionlint validates the exact GitHub Actions source, including reduced reproducers. Both runners receive identical bytes. A generator error stops the campaign and appears on the conformance page. Local replay and the harness unit tests require actionlint on PATH. It compares job and step conclusions, outputs and emitted markers, and saves both observations and a reduced reproducer on a mismatch. Print a generated workflow with `python3 harness/workflow_fuzz.py --seed 0`. The conformance page shows the current source, paired run links and the most recent 30 completed comparisons.

Every ten minutes the recovery controller checks both qualifications and trials worker loss on its two dedicated pools. It chooses a seeded idle or running fault point and records the interrupted run's conclusion and the replacement worker's time to complete a probe. Its Kubernetes role can delete only the two named chaos pods.
