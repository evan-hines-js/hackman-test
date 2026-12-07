# Engineering review

## 2026-12-04 · Brando control-plane foundation

The migration target is the Brokkr application at `f4fcb72`. The sibling Pledge checkout used for the Brando, Niro and Ford crates was at `7ac13db12`. This workspace has no Git metadata.

The review found that chaining typed Brando queries replaced the previous reader registration. That surfaced as a runner authentication failure or a poll timeout on the HTTP path, while the direct actor world passed. The queue now exposes one discriminated query. The HTTP scenario checks registration, redelivery, tenant isolation, action resolution, log attribution and duplicate completion.

Lease expiry initially erased the owner of an outstanding cancellation. A runner now has a durable stop message until acknowledgement. A regression replays the actor after expiry, submits a late completion and acknowledges the queued stop. A separate partition-host test replaces the owner after two pollers compete for one lease.

The workflow world compares Niro with an independently evaluated graph. It varies dependency shape, completion order, failure and replay. Process identity includes the expanded job content. The BPMN export carries escaped job display names, and the queue pins the first resolved action revision for each run. All 35 input fixtures were compared byte for byte with the original corpus.

The socket-free tests cover the production router and Brando host. The environment denied TCP listener creation, Docker socket access and local PostgreSQL shared-memory initialization. The unmodified runner, external Gitea server and Kafka/PostgreSQL failover still need live conformance runs. The runnable stock-runner smoke test checks the original public action's output. The [design](docs/design.md) lists the remaining product surfaces.

## Stock-runner surface and recovery

The operator and runner endpoints now exercise compiled BPMN export, OAuth challenge rejection, Cedar role changes, revoked credentials, sealed settings, live step logs, artifact block commits and signed DSSE provenance. The artifact Ford world compares finalized contents with an independent byte model. The host recovery case starts at the submission HTTP endpoint, races two actor claims, restarts the partition owner, compares the original and redelivered runner messages, and sends a duplicate completion using the original job bearer. It checks the terminal result and preserved outputs through the HTTP API. The host case uses the in-memory broker and state adapters.

The corpus driver reads the original expected run, job and step assertions. A wire regression exposed a step conclusion that was still labeled `succeeded` in the operator API. The API now maps the runner result to `success` using the same conversion as job completion. The original live runner gate still requires Docker access and a listening control plane.

## Typed BPMN and artifact storage

The workflow compiler now builds a Niro model in Rust, compiles it with the SDK and exports canonical BPMN through the SDK writer. All 35 exported corpus definitions were recompiled and compared with their in-memory definitions. A legacy document produced by the previous binary checks definition identity across the change. Socket-free HTTP coverage exercises artifact destination pinning, credential rotation, internal storage fallback and connection permissions. The SigV4 tests compare both S3 operations against independently derived signatures. A live S3 endpoint remains to be exercised.

## Local verification

The full `make check` gate passed with `BRANDO_SIM_SEEDS=256` for each of the two Ford worlds. The CLI also exported the two-job fixture as an executable BPMN process with service tasks named `first` and `second`.

```text
test bpmn_readiness_matches_dependencies_under_reordered_completions ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.87s

     Running tests/workflows.rs (/private/tmp/brokkr-rs-target/debug/deps/workflows-a7a5288d0360c007)

running 6 tests
test a_dependency_waits_for_every_matrix_sibling ... ok
test exported_bpmn_names_the_jobs_and_escapes_their_display_names ... ok
test changing_only_the_script_changes_the_deployment_digest ... ok
test a_failed_matrix_branch_skips_release_even_after_replay ... ok
test a_matrix_join_opens_release_once_and_cancellation_withdraws_it ... ok
test every_legacy_workflow_plans_without_a_runner ... ok

test result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.03s

   Doc-tests brokkr

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests brokkr_engine

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

/Library/Developer/CommandLineTools/usr/bin/make guard
bash -n harness/stock-runner.sh
```

## 2026-12-04 · Lab redeploy on Pledge f7c895547

Brokkr registers its queue with Brando's multi-kind host, uses wall time for the existing job leases, and declares the broker's transaction offset semantics. The lab build exports the commit in `pledge.rev`. The registry image label and the running deployment identify the same revision. The packaged image digest is `sha256:f46082519060024ed0df31997f2070736df2a95333481e6c4d9abba2a5f72d7b`. The pinned workspace passed `make check`, including 26 Rust tests.

Two successful public echo runs used separate upstream runner 2.335.0 pods on pledge-2 with the image already cached. The previous deployment took 33.40 seconds and the rebuilt deployment took 29.66 seconds. Listening to assignment took 5.68 and 5.26 seconds respectively. The job timeline spanned 0.52 and 0.34 seconds. These are individual measurements. The separate cold-image run spent 25.13 seconds pulling the runner before it started.

## 2026-12-04 · Atomic runner pickup

The owner checks the runner, assigns the lease and pins the workspace in one pickup command. Submission puts each expanded job specification and the incoming event in tenant-scoped immutable storage. The listener adapter verifies the content and assembles the full runner protocol response. Already queued jobs and pinned leases from the previous format remain deliverable.

The pinned workspace passed `make check` with 27 Rust tests, including the Ford queue world. The host race used two runners, a 192 KiB script payload and a 192 KiB event payload. The winning assignment serialized to under 2 KiB. Dropping the response and replacing the partition owner produced the same signed job message. The legacy test used an inline specification and a previously sealed workspace.

The lab ran image `sha256:7fe6a5d82b92939bfe47ca69ecc0c9c4b2d199b9c54e313bc4bc6166c6594834` on Pledge `f7c895547`. A timing proxy measured time inside Brokkr for the first successful assignment request. Each sample ran the same echo assertion on a fresh upstream 2.335.0 runner in the same cluster.

| Image | Assignment HTTP time | End-to-end echo case |
| --- | ---: | ---: |
| Previous | 5.805 s | 29.02 s |
| Atomic pickup, run 1 | 0.855 s | 27.32 s |
| Atomic pickup, run 2 | 0.835 s | 26.36 s |

End-to-end time includes provisioning, registration, job execution, log and timeline callbacks, and the harness observing completion. In the second run, the successful runner session was established 12.90 s after the harness started, and the job completion callback finished 11.26 s after the assignment response.

A separate 21.15 s echo correlated runner diagnostics, the stored step timeline and HTTP timings. Provisioning and registration took 10.31 s up to the first pickup request. Pickup took 0.057 s. The runner reported all steps finished 3.44 s after delivery, with 0.116 s inside the echo step. Completion reporting took another 6.00 s, including 4.45 s when at least one Brokkr log, timeline or completion request was in flight. Harness observation and teardown took the remaining 1.35 s. The concurrent listener long poll and harness status polls are excluded from the callback figure.

Two consecutive echo submissions on one stock runner took 22.29 s and 10.24 s from submission to observing completion. The warm job spent 5.19 s in the post-step reporting phase, including 3.76 s serving Brokkr callbacks. Each worker callback queries the actor owner for the run before handling the request. Brando delivers that query and its reply through the broker. These timings include authorization, actor communication and projection writes, and do not time a Kafka transaction in isolation.

As a control, ten paired requests used one HTTPS connection to query health and export the completed echo's BPMN. The export uses the same run lookup as worker callbacks and has no log or timeline write. Median response times were 0.061 s for health and 0.793 s for the export. These separate requests establish the scale of an owner lookup under this load.

## 2026-12-04 · Stock-runner attestation and artifact compatibility

The full lab run before this change passed 33 of 35 cases. The final lab image `sha256:51395c345f40d0dcc3b297a0cfa6ce41c896fc17c94e9ecedc621f16bafef5c0` passed both previously failing cases on upstream runner 2.335.0. In `00052` the runner executed the explicit Brokkr no-op and logged `brokkr-attest-shim`. In `00070` the producer finalized its ZIP and the dependent job downloaded it and read `hello-artifact-content`. The public dashboard then reported 35 passing cases. The final run selected these two fixtures.

The non-GitHub v4 clients retain their pinned upstream ZIP and Results protocol implementations with the GHES hostname check removed for Brokkr's Results endpoint. The server pins the archive digest in the run. Artifact listing emits UTC timestamps with a Z suffix for the stock protobuf reader. The pinned workspace passed `make check`, including 28 Rust tests.

## December 6, 2026 · Docker runner qualification and hardening journal

The Playlet workflow process runs as UID 1000. The packaged Docker wrapper tried to start containerd and dockerd on its first invocation. It failed opening a lock under /run before it could execute any Docker API operation. The guest now ships the Docker client and uses the operator-provisioned engine socket.

A Linux control run used the same job executor as the Playlet guest, UID/GID 1000, and a private Docker 27 daemon on a non-default Unix socket. The daemon had its own image store and network. The four Docker fixtures passed their container-step log assertions, including the workspace README in the locally built action, a registry action's write seen by the next shell step, and DNS from the job container to its nginx service. The control preloaded the checkout fixture. It exercised the guest executor outside OpenShell and does not qualify the Playlet pool.

The clean Linux guest build was also exercised in the staging cluster. Its image digest was `sha256:33f547eb75c26e00e71ede5aa15279ba4e0880749f3932b954d50dca9e2c015e`. The real `playlet.mjs workflow` entry point ran with a read-only root filesystem and all capabilities dropped. A disposable Docker service mounted the same job workspace and temporary directory and listened on a Unix socket. All four container fixtures met their expected log assertions. The test removed the pod and its volumes. Broker dispatch, OpenShell VM provisioning and checkout were outside this control.

| Scope | State | Follow-up verification |
| --- | --- | --- |
| Engine lifecycle | Pending in Playlet | Two independent jobs receive private engines. Collect their job IDs and show the first job's containers, volumes, and networks disappear on completion and cancellation. |
| Permissions | The control grants the disposable daemon container Docker's startup privileges. Workflow steps run as UID 1000. | Record the operator profile, actual daemon privilege set, socket owner, and run identity in staging. Confirm an ordinary agent profile receives no socket. |
| Workspace and egress | The control used a private Linux filesystem and tested service DNS. | Verify the VM daemon sees the admitted workspace, and that containers respect the effective outbound policy. |
| Conformance | Four guest-level Docker paths exercised. | Rerun cases 62, 63, 76 and 82 through the real broker and Playlet pool. Keep full runner qualification as the release gate. |

### Broker and VM checks

Case 75 now checks that the shell working directory, `GITHUB_WORKSPACE` and the `github.workspace` expression agree. It also checks `RUNNER_TEMP` against the `runner.temp` expression. The paired broker runs passed on stock (`8e5a4d4d-8d54-d131-919d-01fb667c8aee`) and Playlet (`00835563-0d1f-ebf1-c0d2-9459b1598739`).

Run `3a2e157f-3943-e3f8-6bef-1d5583e6620c` reached an explicitly admitted private HTTP service from a Playlet VM. Run `9528cd4f-1165-a922-f9bf-ffdae1a86ba4` read a job-specific virtiofs directory, but creating a file returned `EPERM`. Mapping the workload GID only to a supplemental group on the gateway permitted updating an existing file. Setting the gateway's primary GID to the guest GID allowed creation as well. Run `3a9e4bb5-d2e0-13ea-b5e4-2d93728aaaef` created the file from the workflow, and the gateway read back its contents. The lab configuration now derives the gateway and guest identities from the same value.

In run `d9442881-c31d-471d-a0eb-2bf76c0053e5`, the Docker CLI in a broker-assigned Playlet VM authenticated to a disposable engine with mutual TLS and pulled Alpine. The nested OCI runtime could not create its container cgroup. This failed case 62 before the container command started. The experimental engine resources were scoped to this test.

A separate staging preflight started the official Docker 27.5.1 rootless entrypoint as UID 1000 in a Kubernetes pod with a private user namespace, one CPU, 1 GiB of memory and the default seccomp profile. RootlessKit received `operation not permitted` while starting its child. The daemon never became available. This narrows where startup failed, but the log does not identify which kernel policy refused it. The test removed the pod. The private qualification bundle contains the image digest, pod UID and output in `docker-engine-control/engine-preflight-e2ea2069.json`.

The worker at `f863ede` uses Playlet `faa1fa7` to bind each attempt to its configured gateway and workspace. In staging, the Linux worker image `sha256:0624726071a6610bc7aece73726a0d619280b332336f6f356bff5ca7e6dc2d9a` passed case 83 (typed dispatch inputs, run `8efa6193-505c-726d-c882-9fd428076d10`) and case 75 (workspace and step isolation, run `e56379b8-b9e9-dc58-de25-18b7c56ae47f`). The private qualification bundle holds the report in `gateway-target-f863ede/playlet.json`. Playlet bounds the workload lifetime. Case 85 separately requires one step to time out and the following step to execute in the same job.

### Step timeout and continuation

Case 85 starts a foreground command with a one-minute step deadline. The following step checks the previous outcome, elapsed time, and a marker the command would write on natural completion. Stock passed in run `d42ba933-bddb-b41e-d8c2-85ccd338537d`. Playlet failed in run `7d7c6e91-b7dc-2fa2-01eb-9e5303725387` and supplied no successful verification record. The paired qualification receipts are in `step-scope/foreground/{stock,playlet}.json` in the private qualification bundle.

A separate diagnostic left a bounded heartbeat writer in the background. Stock started the following step with a failure outcome for the timed step, and the heartbeat continued. Keep descendant termination as a separate sandbox isolation test. The diagnostic workflow and both receipts are in `step-scope/`.

Playlet revision `394bc8d` ran two commands in the same admitted sandbox on an isolated OpenShell gateway and retained the workspace between them. The pinned Hackman worker at `2a9eb7f` passed workspace case 75 and JavaScript action main/post case 78 in the staging pool. Timeout continuation case 85 failed when OpenShell exec returned status 1. The host had no confirmed outcome from which to resume the following step. The qualification bundle holds the worker digest, the three run receipts and the gateway test log under `job-session-2a9eb7f/`.

The managed worker now bounds each Playlet command at the shorter of the numeric step deadline and the job limit. Worker tests cover overflow, a zero deadline and a step without a deadline. Resuming after confirmed step termination still requires runtime qualification.

A broker-assigned Playlet VM ran the rootless Docker prerequisite check as UID 1000 in run `013f6803-55c9-fcf4-4bcf-fde868c28f45`. The guest had the Docker CLI. It lacked dockerd, RootlessKit, the subordinate ID helpers and usable subordinate ID allocations. Creating a user namespace returned EPERM even though the guest reported a nonzero namespace limit. Reading the cgroup controllers file also returned EACCES. The probe used the existing operator profile. These results establish two prerequisites for an in-guest daemon and leave a separate rootless engine VM as a candidate. The receipt is in `docker-engine-control/playlet-guest-rootless-prerequisites.json`.

A dedicated Linux VM started a private Docker daemon as UID 501. Docker reported rootless mode and the built-in seccomp profile. An Alpine container wrote a file owned by UID 501 into the shared workspace, resolved an nginx service through its job-network alias and fetched its home page. The control removed the service and network, stopped the daemon and removed its private storage. The private bundle contains the executable control and its output under `docker-engine-control/rootless-vm-control.{sh,log}`. Qualifying this topology still requires broker-assigned Playlet jobs exercising the Docker fixtures, effective egress policy and cleanup on cancellation.

### Actions mapping insertion

At `0ea552e`, admission agreed with the pinned upstream corpus on 179 of 195 workflows. Staging case 91 passed on stock 2.335.0 (run `4921843e-7850-a268-d132-ca17782ceebd`) and Playlet (run `646efc9b-5003-074e-414b-a21730d1810d`). A producer wrote JSON to a job output. A dependent consumer inserted that mapping into its environment, read a workflow-level variable and overrode one value for a single step. Each pool passed both consumer assertions. The receipts and image digests are in `mapping-insert-0ea552e/` in the private qualification bundle.

### Job status functions and YAML anchors

The broker at `2bd2135` passed case 80 on stock (run `23a3971f-b215-f62b-dd77-dab1223f9bdc`) and Playlet (run `850d37ff-7139-d410-0248-94281c4c3b50`). Each run failed the build, skipped its dependent deploy job and ran the inspection job guarded by `fromJSON(toJSON(always()))`. The inspection verified both predecessor conclusions. Receipts are under `nested-guard-2bd2135/`.

Case 92 wrote a file using an unused scalar anchor, appended to it using an anchored command and environment mapping, then repeated the append through aliases. GitHub-hosted Ubuntu, stock (run `a986291e-830f-2107-e3cb-77a4c10be005`) and Playlet (run `8803f4b6-e954-5f52-0eda-b66428de59f0`) all verified the exact file contents. Receipts are under `yaml-anchors/`. [Hosted run](https://github.com/evan-hines-js/hackman-test/actions/runs/47726568800)

Case 93 records a separate scheduler requirement. With one successful predecessor and one skipped predecessor, GitHub ran the job guarded by `success('built')` and skipped the job guarded by `success('built', 'skipped')`. Hackman's job expression parser rejects named arguments before either runner receives the job. The hosted checks, workflow and broker admission result are under `named-job-status/`. [Hosted run](https://github.com/evan-hines-js/hackman-test/actions/runs/47726779065)

The broker at `1b7a2f0` passed case 93 on stock (run `57e17c3b-8e21-1a6a-7f25-39e712015568`) and Playlet (run `7c0a3e2b-ec6a-f3a4-824b-78e1771c8b95`). Both ran the job requiring only the successful predecessor and skipped the job requiring both. The paired receipts and server and worker digests are under `named-job-status/` in the private qualification bundle.

At `677b8e6`, nested zero-argument success checks also pass the pinned upstream job-if fixture. The reader agrees on 180 of 195 verdicts. A simulation restarts between matrix completions and verifies that negating success opens the dependent job when either member fails. The complete local check is in `named-job-status/make-check-677b8e6.log`.

### Workflow concurrency and qualification timing

Case 86 passed on broker `69a94b5` with stock (run `275ac431-bc88-1a0e-8706-6ad7291c488c`) and Playlet (run `be146b4c-d300-d504-de09-f7b0699aaddc`). The second submission evaluated its cancellation expression against its own commit, superseded the running workflow and completed. A separate simulation submits 102 runs to one group, restarts the scheduler, and checks overflow and FIFO execution. Job-level concurrency is still open.

The first staging rollout encountered an older persisted concurrency record during replay. Qualification used fresh PostgreSQL and Redpanda instances in the same namespace. The original stores stayed available. The paired receipts, image digests, storage layout and local checks are in `workflow-concurrency-69a94b5/` in the private qualification bundle. The pinned local check passed at `c2ed779`, including HTTP 422 for conflicting concurrency settings. At `47f67aa` the timing harness reports the control-plane cases in its sequential total, separately from parallel runner time.

### Reusable workflow secret inheritance

A repository submission test serves reusable workflows from two independent HTTP forges. The broker accepted same-organization and configured same-enterprise calls. It rejected an unlisted organization, a different enterprise, two cross-forge calls, and an unauthorized nested call. The local pinned workspace check passed. The test output is under `reusable-secret-inheritance/` in the private qualification bundle. The upstream reader corpus supplies no enterprise membership for the caller and target, so those two cross-organization differences remain in the 180/195 baseline.

### Foreground command termination

Case 85 now holds a file lock in the timed foreground shell. The following step must acquire the same lock, which verifies that the first shell has exited even if its delayed write is still pending. Stock passed in run `64979f24-eb9f-bf6d-656b-aafd560c23a9`. Playlet failed in run `b0ecd9fa-d7d4-7989-9a5e-fd9e4d8a295c`.

An in-guest diagnostic received EPERM when signaling its process group. A separate 68-second silent command completed. On the same lab runtime, OpenShell CLI exec returned 124 at its three-second timeout, then the command wrote its delayed marker. Through the authenticated OpenShell supervisor channel, signaling the foreground command returned terminal status 137 and a follow-up command in the same sandbox verified the marker was absent after its scheduled write time. Playlet needs to confirm command termination before reporting a recoverable step timeout. Receipts and diagnostic output are under `step-scope/supervisor-boundary/` in the private qualification bundle.

### Dispatch inputs during job planning

Stock run `2eb2462b-9dbc-f98c-d9ec-d9346b5fd4cc` and Playlet run `508d471d-7c84-b11c-8227-96535b7d5029` passed case 83 on staging broker `874c336`. The broker bound the dispatch inputs before evaluating the job guard, job name, runner labels, timeout and failure policy. Both runners executed the job named `Check count 7` and verified its typed inputs and original event string. A replay test checks the two input combinations that skip the job. A separate stored-plan test verifies that a reusable workflow can select a runner from its own input when the caller has a different value under the same name.

The pinned workspace passed `make check`, including admission and BPMN reconstruction for all 59 runtime fixtures using their declared events. The strict upstream admission comparison still reports 15 differences across 195 fixtures. The two staging receipts, image digests and check logs are under `dispatch-job-inputs/` in the private qualification bundle.

### Confirmed step termination

Playlet commit `1fa65b4` pins the OpenShell supervisor host key from the admitted sandbox's gateway record and opens one command channel per invocation. A timeout can return control to the host after the channel reports SIGKILL or exit 137 and closes. A missing terminal reply consumes the session's ability to dispatch. Hackman records the timed-out step against its previous checkpoint and applies the usual step failure and continue-on-error rules. The next step can use the job's existing workspace.

Playlet's standalone suite exercises confirmed termination, missing receipts, caller cancellation, a foreign host key, and reuse after a confirmed stop. The Hackman guest simulation covers both values of continue-on-error and verifies the expired command is never executed a second time. Both projects passed their local checks. Logs for this candidate are in `step-scope/confirmed-timeout/` in the private qualification bundle.

Staging case 85 passed on stock 2.335.0 (run `40f9f7ee-6e91-8886-aab4-3ef73fc1a009`) and on worker `660f4b0` with Playlet `1fa65b4` (run `7effd48b-b62b-dab8-ff39-a7819f9996ee`). After the one-minute timeout the next step acquired the foreground lock, verified the late marker was absent and observed the previous step's failure. The job succeeded with continue-on-error. The paired receipts, step output and worker digest are in `step-scope/confirmed-timeout/`.

### Repository concurrency for jobs and workflows

Case 94 passed on stock 2.335.0 (run `df244447-a9de-dbac-6803-953a0b745857`) and Playlet (run `faafaeea-9bef-70bf-9694-fd25c96147b0`). A second push used the same branch and matrix target, cancelled the first deployment job and printed the second commit in its successful replacement. The harness counts this as sequential control-plane time.

Jobs join the repository's concurrency group when their dependencies open. Jobs and workflow runs share the same ordering, replacement and cancellation logic. An active job holds its place until completion or lease expiry. Simulations restart the scheduler during cancellation, acknowledge the stop, and verify the replacement still waits. A late success report from the cancelled job cannot publish its outputs or start its dependent job.

The pinned upstream admission comparison agrees on 181 of 195 fixtures. Concurrency spanning a reusable workflow call still requires group ownership for the whole call. Admission rejects that case explicitly. The paired receipts, image digests and strict comparison are under `job-concurrency/` in the private qualification bundle.

### YAML scalars across repository and direct submissions

Case 95 passed on GitHub-hosted Ubuntu, stock (run `28c645f2-32b4-700e-a282-d4dfe80c649f`) and Playlet (run `a592164b-7d28-96af-0c19-017d81b3aecc`). Each executed two jobs, distinguished YAML null from the string `null`, and checked seven environment values including rounded numbers, infinities and NaN. Both Hackman submission paths now use the same bounded YAML reader.

The pinned workspace check passed. Two upstream admission differences closed, bringing agreement to 183 of 195. The qualification receipts, image digests and workspace log are under `workflow-scalars/` in the private evidence bundle. [GitHub-hosted run](https://github.com/evan-hines-js/hackman-test/actions/runs/47737665735)

### Signed push from a live forge

The staging Gitea server pushed commit `f06bbe12e2732577388c6de638aafdf12df5f0ce` in `octo/push-check-d4edc8660a1e`. Hackman read the workflow at that SHA and ran it on the stock runner in run `6d0c36db-12a0-77f2-6297-bbb27fd0d539`. The workflow checked that the push payload matched the runner's commit. The harness independently matched the repository and commit in the step log. The receipt is in `repository-push/gitea.json`.

Enabling internal webhook delivery restarted the disposable staging forge and exposed its ephemeral storage configuration. The checkout fixture was reseeded on a persistent claim and the staging manifest's fixture SHA and read credential were refreshed. The webhook test removed its own repository and broker connection after execution.

### Job-level admission and replay

The hosted job-concurrency fixture ran its independent build while another job's evaluated cancellation deadline failed. Hackman now records the invalid deadline on that matrix member, finishes it through the scheduler, and exposes the reason in the job view. An invalid member never leases a runner. A replay simulation checks the failed member, the successful sibling, and the final workflow result across two worker-queue restores. Case 96 exercises the same path on the stock and Playlet pools. [Hosted execution](https://github.com/evan-hines-js/hackman-test/actions/runs/47740333543)

The fixed reader suite uses a single-forge fixture organization for the upstream reusable workflows. The broker's separate integration test checks trusted forge and enterprise membership for each call, including explicitly denied cross-organization inheritance. The current admission gate compares all 195 inputs and pins hosted evidence to the exact input bytes where upstream disagrees with GitHub. Six differences remain across background steps, deployment environments, runner image snapshots and numeric timeout overflow. The hosted overflow case executed all eight jobs. [Hosted overflow fixture](https://github.com/evan-hines-js/hackman-test/actions/runs/47741691952)

The pinned workspace check, strict reader report, hosted run metadata and paired runner receipts are in `job-timing/` under the qualification evidence directory. Fresh PostgreSQL and Redpanda deployments in `actions-qual-b36df280` were used for the new job state format.

### Rootless Docker provisioning

In the isolated Kubernetes qualification namespace the Docker rootless entrypoint started as UID 1000 in a private user namespace. RootlessKit's child failed at making its root mount shared. A separate node rejected child process creation. The `crun` RuntimeClass also lacked a configured handler on the tested worker. Both user namespaces mapped 65,536 IDs in total. The container-image digest, namespace maps, runtime messages and events are in `rootless-engine/` under the qualification evidence directory. The four affected Playlet Docker cases remain open.

### Repository run navigation

A Gitea push of commit `42c4d5ac074b8ae025c6d8bc315ddaf0f80141bc` produced stock run `007736d7-4fe7-1b67-d24c-6050229a461e`. Chromium opened the connected repository, selected Workflow runs, matched the revision, opened the workflow and its step log, checked the BPMN link, and navigated back to the repository's runs. The repository filter applies before pagination and shares the organization's history query. The workspace check passed. The browser, webhook, build and test receipts are under `repository-run-history/` in the qualification evidence directory.

### Independent workflow files on the same push

A malformed workflow sorted first used to abort the entire webhook. Signed push and repository dispatch now process each file at the pinned commit independently. The HTTP response retains the error status and identifies each failed file alongside the dispatched run IDs. The regression resubmits the same delivery and verifies that the matching workflow gets the same run ID.

A real Gitea repository contained malformed `.github/workflows/a-invalid.yml` before installation of the push webhook. The next push added a valid workflow at commit `2699cdd945ce1dfc45b992a182c6e055f32d49e9`. The stock runner succeeded in run `3258deba-9a5b-093e-2828-1abd77994854`. Chromium opened the run and its logged revision from the repository page. Receipts and the passing workspace check are in `isolated-webhook-workflows/` under the qualification evidence directory.

### Numeric timeouts and current GitHub syntax

GitHub-hosted run 47741691952 completed all eight jobs in the pinned `round-to-infinity.yml` fixture. The stock runner and Playlet each completed all eight jobs in qualification case 97 at the same timeout values. Stock run `565bcf23-5fd3-74c4-4964-49f1fc5b068d` and Playlet run `5013cd57-28ca-3f59-c8fc-643abafae325` both recorded the step output. The hosted execution establishes the job outcomes. Hackman's planner regression independently verifies its six-hour default job bound, finite job and step overrides, and inheritance of the job deadline when a step timeout overflows.

Both local regression and release tests now use current GitHub admission behavior for the three fixtures whose pinned reader verdict differs from hosted execution. The workspace check passed. The release gate reports five open admission differences out of 195 fixtures: background steps, two deployment environment cases and two runner snapshot cases. The reports, workspace check, image digests and all three runner results are in `numeric-timeouts/` under the qualification evidence directory.

### Repository environment settings and deployment reference

The settings API previously ignored an environment query parameter and wrote the value into the enclosing repository or organization. The settings actor now has distinct keys for each organization, repository, repository environment and knowledge endpoint. Secret encryption binds the key to the same scope used by the actor. A server round trip covers case-insensitive environments, unknown parameters, a different organization, a sibling repository, and the absence of production credentials from an ordinary runner assignment. A queue simulation rotates and deletes a production credential across replays and verifies the previously offered repository assignment. The workspace check passed.

At commit `bbbf9afaf946ade94bd9ff6887169a3ca5b72482` in the disposable repository, GitHub ran all seven jobs from the two unmodified environment reader fixtures. Run 47744845601 registered both production and staging environments, and created a deployment only for staging, where deployment was enabled. Run 47744845669 created deployments for prod and myenv. Empty and missing-input environment names completed without creating a deployment. The hosted job receipts, deployment list, environment list and local test logs are in `environment-settings/` in the qualification evidence directory. These hosted results establish expected behavior for the pending Hackman job execution cases.

### Job environments, approvals and runner delivery

GitHub's two environment fixtures are now qualification cases 98 and 99. They check the environment name, deployment flag, static URL, and step outcome for all seven jobs against the hosted behavior recorded in `environment-settings/`. The strict reader now matches 192 of 195 workflow fixtures. Background steps and the two runner image snapshot forms remain open.

Repository administrators can require review through the organization's `protected_environments` map, keyed by repository. For example, `{"octo/demo":["production"]}` requires approval for production jobs in octo/demo. The queue withholds the lease and environment settings until the job's dependencies finish and an authorized reviewer approves. Setting `deployment: false` preserves this gate. Simulations cover early approval, restart, retry and duplicate approval. HTTP tests verify unauthorized review, secret precedence, the recorded reviewer, and the signed OIDC environment subject.

The workspace check and strict reader results are in `job-environments/` under the qualification evidence directory. The real stock/Playlet comparison for these two new cases is pending. Cluster deployment is on hold at the operator's request. URL expressions that depend on completed steps, publishing deployment status to the connected forge and synchronizing that forge's protection rules remain outstanding.

### Background step delivery and stock runner qualification

Case 100 starts a background producer and a foreground consumer that must each observe the other in the same workspace. The consumer checks that the producer's step output and environment update are absent before the join. The final step checks both values and emits `BACKGROUND_JOIN_OK`. GitHub-hosted Linux passed this workflow in run 47746884459. The unmodified macOS ARM64 stock runner v2.335.0 passed the same assertions against a loopback Hackman broker. It also passed all seven jobs in the two environment cases (98 and 99).

The broker transmits background actions and script steps and emits native wait, wait-all and cancel records. GitHub run 47747973209 rejected `wait-all: false` before issuing a job. Run 47747975028 joined the producer with `wait-all: true`. Run 47747975006 accepted an uppercase reference to a lowercase ID, but the subsequent output check failed. The broker preserves the authored reference spelling.

The workspace check passes. The strict reader has two remaining discrepancies among 195 workflows, both runner-image snapshots. Playlet reports a background-step capability error before opening a sandbox until its coordinator supports the full command lifecycle. The paired runner gate remains open. Receipts and check logs are in `background-steps/` under the qualification evidence directory.

### Concurrent Playlet commands and background-step qualification

Hackman schedules separate commands in the job's admitted Playlet session. Background steps keep their private step results until an explicit join or job cleanup. Playlet confirms a cancellation on the affected SSH channel. The worker treats an unconfirmed exit as a session failure. Playlet revision 617a314 includes the supervisor and cancellation tests.

The regular workspace check runs the coordinator against the guest executable on disk. The tests cover a producer/consumer barrier, visibility of outputs and environment changes, conflicting writes, preservation of foreground PATH entries, implicit failure and explicit cancellation. A deterministic scheduler test fills ten slots and cancels a queued eleventh command before dispatch.

The separate protocol simulation compiled the original YAML of cases 98, 99 and 100 with Hackman's planner and stock-message renderer. The production coordinator ran one real guest process per command through Playlet's authenticated SSH client. A local supervisor fixture executed each command in a shared temporary workspace. All eight jobs succeeded. Case 100 passed the complete inventory assertion. The seven environment jobs matched their expected target metadata, logs and step outcomes; their broker-side review state was covered by the earlier stock run. This simulation does not exercise Kubernetes or live OpenShell provisioning.

The check logs and job receipts are in `step-coordinator/` in the qualification evidence directory. The two image-snapshot reader fixtures were also submitted unchanged at ea88a505 in the disposable GitHub repository. Both returned startup_failure with zero jobs and no diagnostic annotations. These observations do not establish image-generation behavior on an eligible pool.

### Runner image snapshot requests

All 195 workflow reader fixtures agree with the pinned upstream reader. The workspace check passes. On the unmodified stock runner, cases 101 and 102 failed the image-generation pool check before authored steps on a standard host. With the runner-side capability enabled, both jobs passed. Case 101 wrote a request for custom-image version 1.* after a successful job. Case 102 skipped the request when its condition evaluated false. These tests cover the runner handoff. Publishing a reusable VM image still requires an image-generation provider, and Playlet refuses those jobs before opening a sandbox. The four stock run receipts and snapshot request records are in the qualification bundle under image-snapshots/.

### Single-VM qualification on December 7, 2026

The paired suite runs one general listener and one Docker listener per backend on the four-vCPU demo VM. Batch `7ea73ae4f33841b681993a6c3a4fd4ba` used the previous scheduler. It could start two fixture timers for a single general listener. The current scheduler admits parallel fixtures according to their eligible pool's capacity. Timers measure wall time from the start of a fixture check through the last assertion and include waits between dependent jobs.

| Playlet fixture | Paired sweep | Focused run on the same VM | Focused broker run |
| --- | ---: | ---: | --- |
| Echo | 90.4 s | 21.8 s | `f983a975-f01e-3b31-b279-e44e9e867512` |
| Reusable workflow | 118.9 s | 36.5 s | `8f49a198-cf9b-3ff0-4719-69f8c6cfe2fc` |

The original echo spent 73.6 s preparing the base disk after download. The focused echo started on a new listener seeded from prepared images. Seeding took 13 s before fixture admission. The VM driver resolved its disk plan in 3.6 s. Sites can set `BROKKR_QUALIFICATION_IMAGE_CACHE_CLAIM` to an operator-provisioned claim containing the gateway's published bootstrap and prepared rootfs directories. The init container copies the sparse images into private ephemeral state. OpenShell publishes overlay disks by atomic rename and requires staging and destination to share a filesystem. The seed volume is read-only and only mounted during initialization.

The failed Playlet Docker rows 62, 63, 76 and 82 still require a job-scoped engine. The registry action and job-container receipts both report that the Docker client could not connect to its Unix socket. The official rootless Docker probe on this VM terminated at startup. The kernel recorded an AppArmor denial for RootlessKit in the `unprivileged_userns` profile at 06:08:24 UTC. Stock fixture 82 completed successfully in broker run `49c24cc2-8353-6bc9-eab2-66bef294fd5c` after the harness lost a status read. A fresh stock run `61fb29a8-ec6b-b5d2-d6fc-b729c43ebcd9` passed the original service DNS and content assertions in 21.1 s.

The paired batch finished all 68 fixtures per backend. The controller recorded 67 stock passes and 61 Playlet passes. The broker receipts for stock 82 and Playlet 97 and 101 subsequently matched the original fixture assertions. All eight jobs of Playlet 97 finished. A focused Playlet run of 102 (`e840b85a-bb1a-d565-f0c1-9b5c4df5f963`) also passed. Together the sweep and independent checks verify 68 stock cases and 64 Playlet cases. Cases 62, 63, 76 and 82 remain open on Playlet. The controller for subsequent batches uses the in-cluster broker address for its administrative requests and keeps following a submitted run through transient transport errors.

The next full paired batch, `321b138d30eb4247a3f5db33557202f9`, completed on the demo with 68/68 stock passes and 64/68 Playlet passes in the same sweep. Playlet failed only cases 62, 63, 76 and 82. This batch exercised the deployed feature branches before their integration into main.
