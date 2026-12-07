# Hackman

Hackman opens in CI. Upload a GitHub Actions workflow, publish it, and follow its jobs and step logs in Workflow runs. Each run links to its BPMN execution. The BPMN studio also supports authoring processes and CMMN cases. The UI uses Askama templates, bpmn-js and cmmn-js. The Rust binary embeds the browser assets. Niro owns compilation, deployment, job dispatch, task ownership, messages, parallel joins and case execution. Playlet is a registered worker for sandboxed service tasks.

## Run locally

Keep Pledge at `../pledge` and [Playlet](https://github.com/evan-hines-js/playlet) at `../playlet`, using the commits in `pledge.rev` and `playlet.rev`. From the repository root run

```sh
npm ci --prefix crates/hackman
cargo run --locked -p hackman
```

For repository-backed CI, set `HACKMAN_REPOSITORY_CI_ORIGIN` to the public URL of the runner service before starting Hackman (for example, `http://localhost:4000`). In **CI → Repositories**, register a GitHub or Gitea repository and install the signed push webhook shown by the form. A matching push runs the workflow from `.github/workflows` at the pushed commit. **Repository runs** opens those jobs and their logs using your repository workspace session.

Studio is published on `hackman/ci-studio`. The repository webhook service and paired qualification harness are on [hackman/gha-runner](https://github.com/evan-hines-js/hackman-test/tree/hackman/gha-runner#repository-ci-and-integration-status). As of December 7, 2026, Hackman’s `main` contains the hosted reference workflows. Studio uses Playlet’s framed image-task launcher at `5ebb898`. The repository runner uses command sessions at `617a314`. Use each checkout’s own `playlet.rev` until the combined Playlet revision has been validated with both clients.

**CI → Runner conformance** compares the repository runner with the stock GitHub Actions runner. The December 7 sweep and follow-up checks verified 64 of 68 Playlet fixtures and all 68 stock fixtures. The remaining cases cover Docker commands, local and registry Docker actions, and job containers with services. The repository runner shares one sandbox across the steps of a job. Workflows launched from Studio’s upload path use the per-step sandbox and checkpoint behavior described below.

Open [Hackman CI](http://127.0.0.1:4178). Select **BPMN studio** in the sidebar to use the model editor and its examples.

- **Request triage** offers an execution path picker and a request text field. The sandboxed path shows its worker availability. Custom inputs accept a JSON object with `text` and `route`. The existing route values are `native` for the word-count image, `human` for a review, and `agent` for the OpenCode image. Open an execution to see its diagram, activity, variables and pending actions.
- **Parallel review** opens a human review and a message wait concurrently. Complete the review and deliver the message to release the join.
- **Document review** opens a CMMN case with a human task. Case process tasks can reference a published BPMN process.
- **Import workflow** accepts pasted GitHub Actions YAML and files in YAML, BPMN XML or CMMN XML format. You can also drop files on the canvas. Click an imported job to inspect its steps and configuration. The GHA crate expands its supported matrices and translates dependencies into Niro BPMN. Each job retains its steps and settings in the exported XML. Imported jobs run when you launch a publication and a profile admits a `gha-job` worker. Webhook triggers require an external event source. Unsupported workflow syntax produces an import error.

In **Executions**, open a run to read **Task output** or download it as JSON. Each result is associated with its task. The API exposes those writes as `run.events[].outputs` and the current process state as `run.variables` on `GET /api/runs/{id}`.

The local host runs Niro's Brando actors over in-memory ports. Runs, open reviews and timers last for the lifetime of that host. SQLite keeps drafts and published diagrams across restarts in `.hackman/`. Execution views use the diagram revision that was launched. Set `HACKMAN_DATA` to choose the directory and `HACKMAN_PORT` to choose the loopback port.

### Register and run code

Every executable service task runs a pinned OCI image in OpenShell. Older clients can submit Python source to the code API. Hackman binds that source to the packaged Python image and publishes an ordinary image handle. The program reads workflow variables as JSON on stdin.

| Request | Result |
| --- | --- |
| `GET /api/code` | Admitted runtimes and version metadata. Use `?name=payroll/check` to list one program’s revisions. |
| `POST /api/code` | Register `{name,runtime,source}`. Returns an immutable version with an integer `id`, a handle such as `payroll/check@1`, and publication state. Repeating the current registration returns its existing version. |
| `GET /api/code/{id}` | Read that exact revision, including its source. |
| `POST /api/code/{id}/tests` | Test the revision with `{"variables":{...}}`. The returned `id` identifies a normal Niro execution. |
| `POST /api/code/{id}/publish` | Make that exact version available in the modeler. Repeating publication is safe. |

For example, run the following against a local studio with a code profile configured. For the authenticated lab, set `STUDIO_URL=https://hackman.demo.faultdomain.io` and use your operator credentials with curl.

```sh
studio_url=${STUDIO_URL:-http://127.0.0.1:4178}
revision=$(curl --fail-with-body -sS "$studio_url/api/code" \
  --json '{"name":"payroll/check","runtime":"python-script","source":"import json, sys\ngiven = json.load(sys.stdin)\nprint(given[\"hours\"] * 2)"}' | jq -er .id)
run=$(curl --fail-with-body -sS "$studio_url/api/code/$revision/tests" \
  --json '{"variables":{"hours":20}}' | jq -er .id)
curl --fail-with-body -sS "$studio_url/api/runs/$run" | jq '.run | {status,events}'
curl --fail-with-body -sS -X POST "$studio_url/api/code/$revision/publish"
```

Open `/executions/{run-id}` for results, or download `GET /api/runs/{run-id}/log`. Python task outputs include the handle, stdout, stderr and exit code. A script failure includes a failure message. Each stream retains its first 16 KiB. Niro can branch on the task’s success variable as for other Playlet reports.

In a BPMN model select a service task, choose **Image to run**, choose the published handle, and publish the model. API clients can write the same binding as BPMN documentation with `textFormat="application/vnd.playlet.code-ref"` and the full handle as its text. The studio validates the runtime and published revision and pins them for each run it launches. Changing the selection affects later model publications. Engine-initiated child processes and timer starts do not yet establish these bindings. Code registration uses the same workspace authentication as model publication.

### Run a container image

Drag a **Service task** into a BPMN model. Choose an **Image to run** or click **Register image**. Enter a name and image reference. Leave **Command override** blank to use the image’s ENTRYPOINT and CMD, or enter a complete argv array such as `["/bin/cat"]`. **Publish and select** binds the new immutable version to that task. Publish the diagram to use it in new runs.

API clients can post `{"name":"timesheets/input","image":"busybox:1.37.0","command":["/bin/cat"]}` to `POST /api/images`. The returned version uses the same test, publish and model-binding endpoints as registered code. Registration resolves the Linux/amd64 manifest, reads its environment and working directory, and stores its digest. Each run reads that digest. The worker streams the flattened OCI filesystem into an archive with a static launcher at `/playlet-task`. OpenShell boots one VM with the platform kernel. The launcher runs as the sandbox user, passes variables on stdin, and reports stdout, stderr, and exit code. Job inputs cannot replace the pinned image.

```mermaid
flowchart LR
    Model["BPMN task with a published image handle"] --> Niro["Niro"]
    Niro --> Playlet["Playlet worker"]
    Registry["OCI registry"] -->|Filesystem at pinned digest| Playlet
    Playlet -->|Root filesystem and JSON input| VM["One OpenShell microVM · platform kernel"]
    VM -->|Exit code, stdout and stderr| Niro
    Niro --> Output["Execution output and log"]
```

The lab accepts unprivileged Linux/amd64 batch programs, including shell-free images. The runtime applies its own sandbox user, filesystem, network and time limits. A custom kernel, privileged devices, host mounts and Docker daemon access are outside this task contract. Configure registry hosts with `HACKMAN_IMAGE_REGISTRIES`, the worker profile with `HACKMAN_IMAGE_GOVERNANCE`, and the maximum expanded filesystem size with `PLAYLET_IMAGE_MAX_BYTES` (default 2 GiB). Registry access is required to stage a run. Credentials for private registries belong to the host registry client.

### Declare process requirements

Open a BPMN model and choose **Model properties → Process inputs (YAML)**. Define a JSON Schema (Draft 2020-12) describing the object a caller submits. For example

```yaml
type: object
required: [document_id]
properties:
  document_id: {type: string, minLength: 1, title: Document ID}
  expedited: {type: boolean, default: false}
```

Validate and publish. **Run** builds controls for scalar fields. **Edit as JSON** supports additional variables and nested values. The studio API validates the inputs against the selected publication before submitting the top-level process to Niro. Form defaults are launch suggestions. The schema travels in BPMN process documentation on export and import. A string choice can use `x-worker` to display worker availability.

**Worker requirements** lists job types referenced by service tasks. Select a task to select its published **Image to run**. OpenCode also provides a **Prompt** field. The Playlet worker profile configures the sandbox image, executable and providers.

### Sandboxed agent

Select the published `studio/opencode` image and enter a **Prompt**. Hackman passes the prompt and process variables to OpenCode on stdin. The lab assigns this operator-packaged image a [policy](deploy/lab/sandbox-governance.yaml) permitting access to its inference endpoint. The [service image configuration](deploy/lab/service-images.json) pins its OCI digest. A user-registered image runs with the workspace's general image policy.

### CI builds and sandbox policies

Open **CI** in the sidebar to inspect job output, skipped jobs, published artifacts and runner conformance. **View BPMN execution** opens the engine history for the same build. A service task runs when Niro dispatches its job. Select **Register image** to register a custom OCI image and command at runtime. The host resolves the digest and binds a published handle to the task.

Operators assign policies in `deploy/lab/sandbox-governance.yaml` and apply the lab deployment. Each policy's `selector` matches all specified worker labels. An empty selector matches every worker. All matching requirements apply to the final sandbox launch. Conflicting requirements refuse admission. **Security** shows each profile’s effective OpenShell JSON. Operators can assign additional constraints by label, preview their effect, and apply a new revision. The workflow author selects policies and requests exemptions under **Step security**. The Security administrator can approve a request for one published version, image and step until a specified time. A new execution checks the grant again. The deployment’s operator policy sets the outer permission limit.

**CI → Upload workflow** accepts GitHub Actions YAML. A step can also supply its request as a literal JSON string in `env.HACKMAN_SECURITY`, for example `'{"policies":["offline"]}'`. Each CI step gets a fresh sandbox. Adjacent steps share the job workspace, step outputs, and exported environment through an ephemeral checkpoint (20 MiB compressed). Put larger outputs in artifact storage.

The demo Run dialog offers named scenarios alongside the editable form. **Reset demo** starts a new delivery round for future runs. Each round has separate Mattermost receipts. Past runs and messages remain available. The Month’s End OpenCode profile can contact inference, and the payroll profile can contact the Kimai/Mattermost connector. The model drafts one message per notification step. The connector supplies recipients and dates, records the actual Mattermost post, and reuses it on retries.

### JSON API

| Operation | Request |
| --- | --- |
| List Actions builds and loaded sandbox policy assignments | `GET /api/ci/builds` or `GET /api/ci/policies` |
| Browse models and registered job types | `GET /api/library` |
| Create a draft | `POST /api/models` with `name`, `kind` (`bpmn` or `cmmn`), and optional `xml` |
| Import Actions YAML as a draft | `POST /api/import/gha` with `yaml` |
| Read a draft | `GET /api/models/{id}` |
| Save or publish | `PUT /api/models/{id}` or `POST /api/models/{id}/publish` with `edit` and `model` from the draft |
| Validate with Niro | `POST /api/validate` with `name`, `kind`, `xml` |
| Launch | `POST /api/runs` with `model_id`, published `version` and a `variables` object |
| Monitor | `GET /api/runs` or `GET /api/runs/{id}` |
| Complete a review or deliver a parked message | `POST /api/runs/{id}/review` or `/signal` with the open `task` and optional `note`. A review configured for a decision also requires `approved` (boolean) |

For example, this starts a review on the seeded diagram and returns its execution ID.

```sh
curl -sS http://127.0.0.1:4178/api/runs \
  -H 'Content-Type: application/json' \
  -d '{"model_id":"triage","version":1,"variables":{"route":"human","text":"Review the submittal"}}'
```

## Verification

`make check` runs formatting, Clippy, Rust tests, workflow simulations and the Playwright suite. `make check-ui` runs the browser suite alone. It starts an isolated host with a temporary workspace and a scripted OpenShell gateway. Supply an installed Chrome via `CHROME=/path/to/chrome` or install Chromium with `cd crates/hackman && npx playwright-core install chromium`. The suite exercises both diagram editors, file import/export, validation and conflict recovery, along with sandboxed image tasks, case handling, human decisions and parked execution paths.

## Playlet

Hackman registers one image worker implementation. Older job names resolve to packaged images so previously published models use the same execution path. The guest performs the work and the host persists delivery receipts in the demo outbox. Niro owns human reviews and parked waits.

Playlet is a Rust library for executing Niro service tasks in OpenShell sandboxes. Niro owns scheduling, workflow state, incidents and replay. Playlet admits each task against an operator-owned worker profile, runs its executable, collects the guest report and requests sandbox deletion.

## Register a worker

Place the standalone Playlet checkout at `../playlet` and the Pledge checkout at `../pledge` at the revision in `pledge.rev`. The host supplies the Niro engine, worker registry and authenticated tenant space.

1. Construct a `Playlet` with the governance configuration, profile name, timeout and OpenShell CLI path. Register it in Niro’s `Workers` for the profile’s service job types.
2. Bind each service node’s input with `playlet::Binding::new(&node)?.input(&value)`. The guest receives `task_id` and `input` as JSON on stdin. The admitted profile selects the image, executable, arguments, environment and providers.
3. A text workload publishes stdout as its result. A structured workload writes a report such as `{"status":"success","outputs":{"result":"done"}}`. A failure report can retain partial outputs. A BPMN gateway can route the result to a success or failure branch.

The standalone Niro interoperability example [document review workflow](examples/document-review.bpmn) combines a native Niro task, a Playlet conversion task and human review. Its [integration test](crates/playlet-niro/tests/mixed_workflow.rs) shows registration, dispatch and replay.

## Failure and recovery

Playlet rechecks admission on every delivery. Admission denial refuses the job. Provisioning failures and malformed output after a confirmed exit return BPMN errors. When the execution outcome or deletion acknowledgement is uncertain, Playlet reports that uncertainty to Niro. Use the task ID and sandbox name in the worker log to reconcile external effects before resolving the incident.

Dropping an in-flight worker future requests deletion. The sandbox also has a deadline. OpenShell owns physical cleanup after accepting deletion.

## Month's End

The cluster checks the current and previous payroll months daily at 9 a.m. Detroit time. Choose **Run** to evaluate a date yourself. Use December 2026 as the payroll month for these examples.

| Reporting date | Recorded outcome |
| --- | --- |
| December 25 | Friday. No weekly email is due. |
| December 27 | Four days before month end. Morgan receives a follow-up for weeks already past their Monday deadline. |
| December 28 | Monday at 09:00. Avery already filed for December 25. Morgan and Sam receive email reminders. Sam files at 09:30. |
| December 29 | The HR Slack summary names Morgan as the remaining member with overdue time. |
| January 1 | December has closed. HR reviews the missing timesheets and records follow-up. Payroll stays on hold. |
| January 2 | Morgan has filed. All expected member-weeks reconcile. The payroll reviewer chooses Approve or Hold. Approval records an email asking the accountant to review December for payment. Holding ends the check without that alert. |

The fixture projects submissions as of the reporting cutoff. Niro dispatches the actual workers. A transaction records each notification in the persistent demo outbox. Repeating a reconciliation returns the original receipt. The worker never initiates a payment.

Open **Executions**, select a run, and choose **Download execution log**. During execution, the diagram header shows the active task, worker phase, and elapsed time. **Worker calls** records each image preparation, sandbox startup, command start, and cleanup with its timestamp. The authenticated endpoint `GET /api/runs/{id}/log` returns those transitions and workflow events as JSON Lines. Task output includes each eligibility decision. Finished execution views saved in the audit database survive restarts. The active engine is an in-memory Niro host. Choose **Request triage → Run → Run sandboxed agent** to run an actual OpenCode workload in a VM.
