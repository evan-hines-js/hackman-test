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

**Worker requirements** lists job types referenced by service tasks. Select a task to set its **Worker job type** and **Task instructions**. The Playlet worker profile configures the sandbox image, executable and providers.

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
| Complete a review or deliver a parked message | `POST /api/runs/{id}/review` or `/signal` with the open `task` and optional `note` |

For example, this starts a review on the seeded diagram and returns its execution ID.

```sh
curl -sS http://127.0.0.1:4178/api/runs \
  -H 'Content-Type: application/json' \
  -d '{"model_id":"triage","version":1,"variables":{"route":"human","text":"Review the submittal"}}'
```

## Verification

`make check` runs formatting, Clippy, Rust tests, workflow simulations and the Playwright suite. `make check-ui` runs the browser suite alone. It starts an isolated host with a temporary workspace and a scripted OpenShell gateway. Supply an installed Chrome via `CHROME=/path/to/chrome` or install Chromium with `cd crates/hackman && npx playwright-core install chromium`. The suite exercises both diagram editors, file import/export, validation and conflict recovery, as well as native, sandboxed, case, human and parked execution paths.

## Playlet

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
| January 1 | December has closed. Reconciliation holds the accountant alert and lists the missing timesheets. |
| January 2 | Morgan has filed. All expected member-weeks reconcile. One email asks the accountant to review December for payment. |

The fixture projects submissions as of the reporting cutoff. Niro dispatches the actual workers. A transaction records each notification in the persistent demo outbox. Repeating a reconciliation returns the original receipt. The worker never initiates a payment.

Open **Executions**, select a run, and choose **Download execution log**. The authenticated endpoint `GET /api/runs/{id}/log` returns JSON Lines containing Niro facts and worker service, task, attempt, duration and outcome. Task output includes each eligibility decision. Finished execution views saved in the audit database survive restarts. The active engine is an in-memory Niro host. Choose **Request triage → Run → Run sandboxed agent** to run an actual OpenCode workload in a VM.
