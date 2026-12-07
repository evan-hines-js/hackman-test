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

`expected.json` is a JSON transcription of the 35 literal `.expected.exs` maps in the upstream conformance directory. The expanded inventory adds action resolution, workflow commands, cache, services, concurrency and reusable workflows. The [coverage guide](reference/README.md) lists the reference suites, qualification commands and known gaps. Fixture `00047` executes pinned releases of actions/github-script on Node 20 and Node 24 and checks their outputs. Case `00052` exercises the original Brokkr no-op contract for `actions/attest-build-provenance@v1`. Signing declared build subjects is covered separately by `00051`. On non-GitHub forges, case `00070` uses the bundled v4 upload and download clients. These retain the upstream ZIP format and target Hackman’s Results service, including when checkout uses Gitea. The client bundles remove the upstream hostname check for GHES. Their upstream revisions and reproducible packaging procedure are in `harness/package_actions.py`. Explicit Git SHA references always resolve to their upstream code.

To watch the upstream GitHub Actions runner in the Pledge lab, run `make lab-run` on a host with lab network access and Docker Buildx configured to push to the lab registry. The launcher uses the lab's `pledge` kubeconfig context, builds amd64 images, pins both images by their returned registry digests and creates a disposable pod in `brokkr-lab`. The broker uses Brando's in-memory adapter for this demonstration. Its listener is private to the pod. The launcher opens the submitted run through a loopback port-forward, then registers the upstream runner and checks the downloaded JavaScript action's actual step log for `Hello, Hackman!`. Ctrl-C closes the tunnel and removes this launch's pod and secret. `python3 -B harness/lab_run.py --render` prints the pod manifest offline.

For the same live runner demonstration using the durable local Compose stack, run `make local-view`. Both launchers open a read-only browser session scoped to the demonstration organization and expiring after 30 minutes.

## Lab workspace runner

Run `python3 -B harness/lab_worker.py` to enroll the stock runner for the `octo` workspace. Kubernetes keeps one `workspace-runner` replica online and mounts its enrolled identity on restart. The registration token is used only during enrollment. The worker accepts `self-hosted` jobs and also advertises `workspace`. It has no Docker daemon.

By default the full suite starts two general-purpose listeners and one listener for Docker fixtures per backend. Set `BROKKR_SUITE_GENERAL_RUNNERS` to change general capacity. A selected subset starts only the runner types it needs. Each pool admits parallel fixtures up to its eligible listener count and removes its listeners after the suite. Cases that change repository settings or restart the broker run alone. The registration-rejection, lost-runner and cross-tenant checks create temporary runners for the behavior they exercise. The comparison times the parallel fixtures from first start to last finish in each pool. Worker loss, broker restart and fixtures that mutate shared repository settings run sequentially and have a separate timing row. The total includes both phases and waits between them.

The driver sets `X-Brokkr-Runner-Pool` when requesting a registration token and submitting a workflow. The authenticated registration binds the runner to that pool. Jobs require both the same pool and matching workflow labels. Each suite gets new pool names, so the workspace runner stays available. The broker-restart fixture briefly restarts the shared control plane.

## Continuous lab load

`python3 -B harness/lab_load.py` installs the wave controller and ten stock load runners in `brokkr-lab`. The public conformance page shows live admission, completions, backlog, submission p95, retries, unexpected fixture results and the last 12 drained waves. Each wave shuffles 10, 15 or 20 copies of each load-eligible workflow in rotation. A full inventory qualification gates the start of each wave. Registration rejection, explicit cancellation, lost runners, broker restart, wire authentication and cross-tenant isolation run in qualification. The load driver checks the workflows' expected jobs, steps and logs. Its secret and variable fixtures use the dedicated `octo/load-fixtures` settings scope.

The controller runs up to eight submissions at once. It measures admission through the in-cluster Hackman service and counts jobs from terminal workflows. Jobs per second includes submission and drain time and excludes the 15-second inter-wave gap. Submission p95 covers acknowledged HTTP calls. A workflow that intentionally fails and matches its assertions counts as an expected result. Progress and idempotency keys persist on the `load-waves` volume so restarting the controller resumes its wave. To pause submissions, scale the `load-waves` deployment to zero. Its accepted work continues on the load runners. Restore its replica to one to resume.


## Embedded Linux runner

The managed listener submits an admitted workflow or agent task to Playlet. The OpenShell gateway owns KVM and enforces the operator's policy. The same pod specification provisions disposable conformance runners and persistent listeners. The GitHub stock runner provides the reference implementation.

If a job calls an HTTPS service signed by a private CA, set `BROKKR_SUPERVISOR_CA_FILE` to its public PEM CA bundle when installing the OpenShell workers or qualification controller. This installs the CA on the VM network supervisor. The sandbox network policy must also allow the service. The broker client and stock runners need their own normal TLS trust for a privately signed broker.

Build the listener and its guest on the amd64 lab builder with `harness/playlet_image.sh BUILD_DIRECTORY REGISTRY_TAG`. Pin the resulting digest in `harness/playlet_pool.py`. Install qualification with `python3 harness/install_qualification.py`. Run `python3 harness/lab_playlet_load.py` to install the load and recovery pools.

The two qualifications share a batch ID, synchronize after listener setup, run their fixtures independently and coordinate a single restart of the broker for the recovery case. After both suites pass, the load controller submits identical shuffled waves to separate pools and waits for both to drain before the 15-second pause. The controller preserves any previously submitted stock wave across the upgrade.

The workflow fuzzer builds seeded workflows with dependencies, matrices, outputs, failure conditions and environment overrides. Before either submission, actionlint validates the exact GitHub Actions source, including reduced reproducers. Both runners receive identical bytes. A generator error stops the campaign and appears on the conformance page. Local replay and the harness unit tests require actionlint on PATH. It compares job and step conclusions, outputs and emitted markers, and saves both observations and a reduced reproducer on a mismatch. Print a generated workflow with `python3 harness/workflow_fuzz.py --seed 0`. The conformance page shows the current source, paired run links and the most recent 30 completed comparisons.

Every ten minutes the recovery controller checks both qualifications and trials worker loss on its two dedicated pools. It chooses a seeded idle or running fault point and records the interrupted run's conclusion and the replacement worker's time to complete a probe. Its Kubernetes role can delete only the two named chaos pods.

## Run a paired qualification from Hackman

Open **CI → Runner conformance → Run conformance**. The controller runs the entire checked-in inventory with the paired harness, including the published JavaScript action fixture. On the single-VM demo each backend has one general listener and one listener assigned to container fixtures. A general case can overlap a container case on the same backend. The registration, isolation and lost-runner fixtures create short-lived test identities. Each fixture shows elapsed wall time from harness start for that fixture through its assertions. This can include broker scheduling, sandbox startup, job execution and result polling. Each phase spans its first fixture start through its last finish, so overlapping fixture times do not add up to the phase duration. The overall time also includes runner setup and teardown. A second start during a run returns the active comparison. Refreshing the page reads the latest run from its persistent volume.

The service runs inside the dedicated `brokkr-lab` namespace behind Hackman's authenticated gateway. Provision the broker with `harness/lab_deploy.py <pool-aware-server-image>` using the lab HTTPS origin, seed `harness/lab_forge.py --internal-only`, apply `deploy/lab/kvm.yaml`, then run `python3 harness/install_qualification.py`. The controller image uses `harness/stack/qualification.Dockerfile`; the installer packages the current inventory and harness together. The recovery fixture restarts the broker in this namespace.

### Repository push qualification

Run `python3 harness/forge_push.py` against a disposable Gitea installation with a listening Hackman runner. Set `BROKKR_URL`, `BROKKR_ORG`, and `BROKKR_ADMIN_TOKEN` for the broker. Set `GITEA_API` to the forge API URL ending in `/api/v1`, `GITEA_AUTH` to its authorization header value, and `BROKKR_TEST_GIT_ORIGIN` to the forge URL configured in Hackman. Use a Gitea account with the same name as the Hackman organization and permission to manage test repositories and hooks.

Gitea must be able to deliver to the webhook URL returned by Hackman. When the forge uses cluster-local routing, `BROKKR_WEBHOOK_ORIGIN` selects its internal broker origin. The check creates a public fixture repository on the test forge, installs a signed push webhook, commits a workflow and checks the runner's log for the repository and full SHA. It removes the repository and connection after execution.
