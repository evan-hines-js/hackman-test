# Hacksman, Niro and Playlet

Hacksman submits a BPMN process to Niro and shows its progress. Niro owns scheduling, workflow state, incidents and replay. Playlet is the Rust library a Niro host registers to execute approved service tasks in OpenShell.

| Crate | Responsibility |
| --- | --- |
| `hacksman` | Search control plane. Publishes a Git-backed catalog, assembles a question and its authorized inputs, and reads the resulting instance from Niro. |
| `playlet` | Implements Niro’s `Worker` interface. Admits the task against its configured worker profile, launches the executable, collects the guest report and requests sandbox deletion. |
| `gha` | Optional GitHub Actions YAML to BPMN compiler. Owns its fixtures, simulations and external runner conformance harness. It uses Playlet’s task binding with the worker feature disabled. |

## Host integration

Place the Pledge checkout at `../pledge` using the revision in `pledge.rev`. The embedding application supplies a Niro engine, its worker registry, and the authenticated tenant space.

1. Construct a `Playlet` from operator-owned governance, profile name, timeout and OpenShell CLI path. Register it in Niro’s `Workers` for the profile’s service job types. The worker checks admission on every delivery, including after an incident is resolved.
2. Give each Playlet-backed service node its input with `playlet::Binding::new(&node)?.input(&value)`. Playlet sends a JSON object containing `task_id` and `input` on stdin. The image, command, arguments, environment and provider selection come from the admitted profile. The guest can use the task ID to correlate external work.
3. A text workload publishes its stdout as the `result` output. A structured workload writes one report to stdout, such as `{"status":"success","outputs":{"result":"done"}}` or `{"status":"failure","message":"source unavailable","outputs":{"draft":"partial"}}`. The binding stores the report and a success flag in node-specific Niro variables. A BPMN gateway can route a reported failure to an error end while retaining the outputs. Hacksman’s `search.bpmn` demonstrates this.
4. Admission denial returns a refused job to Niro. Provisioning errors, failure to start the exec CLI, and invalid output after a confirmed exit return BPMN error codes. If the exec connection is lost or the CLI exits unsuccessfully, Playlet cannot distinguish a guest exit from a gateway error. It reports an uncertain outcome to Niro, as it does for a deadline or an unacknowledged deletion request. OpenShell owns physical cleanup once it accepts deletion. Use the task ID and sandbox name in the worker log to reconcile external effects before resolving the incident. Dropping an in-flight worker future requests deletion. The detached sandbox is also configured to exit at its deadline.

The [document review workflow](examples/document-review.bpmn) combines two service job types and a user task. The host registers an ordinary Niro worker for `prepare-document` and Playlet for `convert`. A successful conversion opens human review. A reported failure ends the workflow with `conversion_failed` and preserves the partial outputs.

For search, call `Catalog::publish` with a tenant-scoped Git reader and a pinned commit. `catalog::Context::resolve` selects Markdown skills for the admitted profile and prepares authorized source descriptions and snapshots. The host supplies credential resolution. The sample guest uses the model and tools installed in its image. The fictional Northline example includes PostgreSQL field operations, a CRM, and a contract store.

Call `Search::deploy` with the tenant’s engine, space and search context. Mount its `router(index_directory)` behind the host’s authentication for that space. The directory holds immutable submission IDs and questions, partitioned by space. Niro holds job progress and results. An interrupted submission can be retried using the same job ID. The UI links directly to each search and reads execution status from Niro.

## GitHub Actions

From the checkout root, `cargo run --locked -p gha -- workflow.yaml` writes BPMN to stdout. A host using the library calls `Workflow::parse`, `plan` and `Process::compile`, deploys `process.xml`, and uses `process.start(&event)` for Niro’s initial variables. Each expanded service node receives its own Actions job plan and event. Executing Actions steps requires a worker image configured for the `gha-job` service.

The external conformance harness exercises a compatible Actions broker and stock runners. It includes checks for registration, artifacts and runner loss in addition to workflow translation. List the inventory with `python3 -B crates/gha/harness/conformance.py --list`. Against a configured disposable broker, run `make conformance CASES="00000 00020 00040"` or omit `CASES` to run the suite. Supply the test broker origin and organization token through `BROKKR_URL` and `BROKKR_ADMIN_TOKEN`. Individual integration cases require the corresponding runner image, test repository or broker restart controls.

## Published qualification reports

The lab publishes both runner conformance suites, paired load waves, fuzz comparisons and worker-chaos results on [the Hacksman dashboard](https://hacksman.demo.faultdomain.io/conformance/). The load feeds return live generator observations when available. Read-only reporters serve the last persisted results and label them as saved when a generator is offline.

To install the reporting routes and readers against the existing lab services, select the lab kubeconfig and run `python3 -B crates/gha/harness/publish_reports.py`. DNS and relay routing are managed in the sibling Pledge lab repository.

## Verification

`make check` runs formatting, Clippy, Rust tests, the seeded workflow simulations, the search guest tests, Northline connector tests and the conformance harness unit tests. The lifecycle simulations dispatch through Niro’s worker interface, use a scripted OpenShell CLI, and replay the resulting BPMN transitions. `make conformance` is the separate live runner qualification.
