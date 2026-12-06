# Hackman model studio

Hackman is an API-first editor for Niro BPMN processes and CMMN cases. The UI uses Askama templates, bpmn-js and cmmn-js. The Rust binary embeds the browser assets. Niro owns compilation, deployment, job dispatch, task ownership, messages, parallel joins and case execution. Playlet is a registered worker for sandboxed service tasks.

## Run locally

Keep Pledge checked out at `../pledge` for the Niro and Brando Rust dependencies. From the repository root run

```sh
npm ci --prefix crates/hackman
cargo run --locked -p hackman
```

Open [the local studio](http://127.0.0.1:4178). On macOS, use `open http://127.0.0.1:4178`.

- **Request triage** offers an execution path picker and a request text field. The sandboxed path shows its worker availability. Custom inputs accept a JSON object with `text` and `route`. Use `native` to count words, `human` to open a review, or `agent` to dispatch to the configured sandbox. Open an execution to see its diagram, activity, variables and pending actions.
- **Parallel review** opens a human review and a message wait concurrently. Complete the review and deliver the message to release the join.
- **Document review** opens a CMMN case with a human task. Case process tasks can reference a published BPMN process.
- **Import workflow** accepts pasted GitHub Actions YAML and files in YAML, BPMN XML or CMMN XML format. You can also drop files on the canvas. Click an imported job to inspect its steps and configuration. The GHA crate expands its supported matrices and translates dependencies into Niro BPMN. Each job retains its steps and settings in the exported XML. Imported jobs run when you launch a publication and a profile admits a `gha-job` worker. Webhook triggers require an external event source. Unsupported workflow syntax produces an import error.

In **Executions**, open a run to read **Task output** or download it as JSON. Each result is associated with its task. The API exposes those writes as `run.events[].outputs` and the current process state as `run.variables` on `GET /api/runs/{id}`.

The local host runs Niro's Brando actors over in-memory ports. Runs, open reviews and timers last for the lifetime of that host. SQLite keeps drafts and published diagrams across restarts in `.hackman/`. Execution views use the diagram revision that was launched. Set `HACKMAN_DATA` to choose the directory and `HACKMAN_PORT` to choose the loopback port.

### Register and run code

The code API accepts source for runtimes configured by the operator. The demo exposes `python-script` in a dedicated Playlet profile. Its Python process reads workflow variables as JSON on stdin. Each invocation gets a fresh OpenShell sandbox with a 30-second script deadline and no configured outbound endpoints.

| Request | Result |
| --- | --- |
| `GET /api/code` | Admitted runtimes and version metadata. Use `?name=payroll/check` to list one program’s revisions. |
| `POST /api/code` | Register `{name,runtime,source}`. Returns an immutable version with an integer `id`, a handle such as `payroll/check@1`, and publication state. Repeating the current registration returns its existing version. |
| `GET /api/code/{id}` | Read that exact revision, including its source. |
| `POST /api/code/{id}/tests` | Test the revision with `{"variables":{...}}`. The returned `id` identifies a normal Niro execution. |
| `POST /api/code/{id}/publish` | Make that exact version available in the modeler. Repeating publication is safe. |

For example, run the following against a local studio with a code profile configured. For the authenticated lab, set `STUDIO_URL=https://hacksman.demo.faultdomain.io` and use your operator credentials with curl.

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

In a BPMN model select a service task, choose **Worker to run → python-script**, choose **Code version**, and publish the model. API clients can write the same binding as BPMN documentation with `textFormat="application/vnd.playlet.code-ref"` and the full handle as its text. The studio validates the runtime and published revision and pins them for each run it launches. Changing the selection affects later model publications. Engine-initiated child processes and timer starts do not yet establish these bindings. Code registration uses the same workspace authentication as model publication.

Configure a code worker with `HACKMAN_CODE_GOVERNANCE` and optionally `HACKMAN_CODE_PROFILE` (default `code`). The [lab code profile](deploy/lab/code-governance.yaml) defines the interpreter, guest entry point, filesystem and network policy. A new script on an admitted runtime requires no host or worker restart.

### Run a container image

Drag a **Sandbox task** into a BPMN model, select **oci-image** under **Worker to run**, and choose **Register image**. Enter a name and image reference. Leave **Command override** blank to use the image’s ENTRYPOINT and CMD, or enter a complete argv array such as `["/bin/cat"]`. **Publish and select** binds the new immutable version to that task. Publish the diagram to use it in new runs.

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

**Worker requirements** lists job types referenced by service tasks. Select a task to set **Worker to run** and **Task instructions**. For a code worker, select the published **Code version**. The Playlet worker profile configures the sandbox image, executable and providers.

### Sandboxed agent

The example [governance file](crates/hackman/agent/governance.json) registers the `agent-review` job. Configure the OpenShell `studio-opencode` template with OpenCode, an admitted model provider, and the [review executable](crates/hackman/agent/review) at `/opt/studio/review`. Set `HACKMAN_GOVERNANCE` to the file when starting the studio. The input envelope contains the task instructions and launch variables. OpenCode uses the model configured in the image. A missing worker surfaces as a Niro incident on the execution. Additional sandbox job types come from the same operator-owned profile.

### JSON API

| Operation | Request |
| --- | --- |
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

`make check` runs formatting, Clippy, Rust tests, workflow simulations and the Playwright suite. `make check-ui` runs the browser suite alone. It starts an isolated host with a temporary workspace and a scripted OpenShell gateway. Supply an installed Chrome via `CHROME=/path/to/chrome` or install Chromium with `cd crates/hackman && npx playwright-core install chromium`. The suite exercises both diagram editors, file import/export, validation and conflict recovery, as well as native, sandboxed, case, human and parked execution paths.

## Playlet

Any BPMN service task can select an admitted OpenShell worker under **Worker to run**. The lab offers ordinary Python code through `python-script` and an OpenCode agent through `agent-review`. A native Rust handler runs in the host. To run its logic in OpenShell, package it as a guest executable and register the corresponding Playlet job type. Human reviews and parked waits are Niro state transitions.

Playlet is a Rust library for executing Niro service tasks in OpenShell sandboxes. Niro owns scheduling, workflow state, incidents and replay. Playlet admits each task against an operator-owned worker profile, runs its executable, collects the guest report and requests sandbox deletion.

## Register a worker

Place the Pledge checkout at `../pledge` at the revision in `pledge.rev`. The host supplies the Niro engine, worker registry and authenticated tenant space.

1. Construct a `Playlet` with the governance configuration, profile name, timeout and OpenShell CLI path. Register it in Niro’s `Workers` for the profile’s service job types.
2. Bind each service node’s input with `playlet::Binding::new(&node)?.input(&value)`. The guest receives `task_id` and `input` as JSON on stdin. The admitted profile selects the image, executable, arguments, environment and providers.
3. A text workload publishes stdout as its result. A structured workload writes a report such as `{"status":"success","outputs":{"result":"done"}}`. A failure report can retain partial outputs. A BPMN gateway can route the result to a success or failure branch.

The [document review workflow](examples/document-review.bpmn) combines a native Niro task, a Playlet conversion task and human review. Its [integration test](crates/playlet/tests/mixed_workflow.rs) shows registration, dispatch and replay.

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

Open **Executions**, select a run, and choose **Download execution log**. The authenticated endpoint `GET /api/runs/{id}/log` returns JSON Lines containing Niro facts and worker service, task, attempt, duration and outcome. Task output includes each eligibility decision. Finished execution views saved in the audit database survive restarts. The active engine is an in-memory Niro host. Choose **Request triage → Run → Run sandboxed agent** to run an actual OpenCode workload in a VM.
