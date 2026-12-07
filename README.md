# Hackman

Hackman opens in CI. Upload a GitHub Actions workflow, publish it, and follow its jobs and step logs in Workflow runs. Each run links to its BPMN execution. The BPMN studio also supports authoring processes and CMMN cases. The UI uses Askama templates, bpmn-js and cmmn-js. The Rust binary embeds the browser assets. Niro owns compilation, deployment, job dispatch, task ownership, messages, parallel joins and case execution. Playlet is a registered worker for sandboxed service tasks.

## Run Studio locally

Keep Pledge at `../pledge` and [Playlet](https://github.com/evan-hines-js/playlet) at `../playlet`, using the commits in `pledge.rev` and `playlet.rev`. From the repository root run

```sh
npm ci --prefix crates/hackman
cargo run --locked -p hackman
```

For repository-backed CI, set `HACKMAN_REPOSITORY_CI_ORIGIN` to the public URL of the runner service before starting Hackman (for example, `http://localhost:4000`). In **CI → Repositories**, register a GitHub or Gitea repository and install the signed push webhook shown by the form. A matching push runs the workflow from `.github/workflows` at the pushed commit. **Repository runs** opens those jobs and their logs using your repository workspace session.

**CI → Runner conformance** compares the repository runner with the stock GitHub Actions runner. The completed December 7 paired run passed 64 of 68 Playlet fixtures and all 68 stock fixtures. The remaining cases cover Docker commands, local and registry Docker actions, and job containers with services. The repository runner shares one sandbox across the steps of a job. Workflows launched from Studio’s upload path use the per-step sandbox and checkpoint behavior described below.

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

## Studio verification

`make check` runs formatting, Clippy, Rust tests, workflow simulations and the Playwright suite. `make check-ui` runs the browser suite alone. It starts an isolated host with a temporary workspace and a scripted OpenShell gateway. Supply an installed Chrome via `CHROME=/path/to/chrome` or install Chromium with `cd crates/hackman && npx playwright-core install chromium`. The suite exercises both diagram editors, file import/export, validation and conflict recovery, along with sandboxed image tasks, case handling, human decisions and parked execution paths.

## Playlet

Hackman registers one image worker implementation. Older job names resolve to packaged images so previously published models use the same execution path. The guest performs the work and the host persists delivery receipts in the demo outbox. Niro owns human reviews and parked waits.

Playlet is a Rust library for executing Niro service tasks in OpenShell sandboxes. Niro owns scheduling, workflow state, incidents and replay. Playlet admits each task against an operator-owned worker profile, runs its executable, collects the guest report and requests sandbox deletion.

## Register a worker

Place the standalone Playlet checkout at `../playlet` and the Pledge checkout at `../pledge` at the revision in `pledge.rev`. The host supplies the Niro engine, worker registry and authenticated tenant space. Set `OPENSHELL_GATEWAY_ENDPOINT` to the registered gateway URL when enabling a worker. Set `OPENSHELL_WORKSPACE` if its workspace differs from `default`.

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

## Repository CI and integration status

The runner accepts signed GitHub and Gitea webhooks, resolves workflows at the pushed commit, and exposes job results and step logs. In the companion Studio, set `HACKMAN_REPOSITORY_CI_ORIGIN` to the runner service, then open **CI → Repositories** to connect the repository and obtain its webhook URL. The [repository push qualification](harness/README.md#repository-push-qualification) exercises an actual signed Gitea delivery through to the runner log.

The runner, Studio and hosted reference workflows share this workspace. Both applications use the Playlet revision recorded in `playlet.rev`.

The [qualification results](REVIEW_LOG.md#single-vm-qualification-on-december-7-2026) record both completed batches and the earlier individual rechecks.

## Agent workspace

Open **Agents** to see the organization's individual agent jobs. Select a stage to see its instructions, prerequisites, assigned worker, activity, and output. The worker streams inference turns and tool completions or failures into the activity log. The **Running** filter shows jobs with a worker lease. **Queued** jobs are ready for pickup and **Waiting on a stage** jobs still have dependencies. Each selection has its own URL and updates while you are viewing it.

Owners and admins can choose **New assignment** to start one agent or arrange multiple named stages. Each stage receives the previous agent's result. A matching worker with an admitted sandbox profile must be online to execute the work. Cancelling an assignment cancels its whole workflow. Existing workflows with parallel jobs and ordinary steps also appear when they contain an agent.

## Search workspace

Open **Examples → Knowledge base** to ask an OpenShell agent a question across the organization’s published knowledge sources. Each submission creates an independent job in the organization's search queue with a 30-minute execution limit. The Northline lab has four search workers and four shared model inference slots. Open its link to follow progress, inspect the answer and read the evidence captured when the job was submitted. **Queued and running** shows outstanding work. **All searches** includes completed, cancelled and failed jobs. **Platform** manages agent profiles, connections and workers. **Security** manages sandbox requirements and approved exceptions.

Failed searches show the last stage in **Run details**. If the issue includes an `HM-…` worker reference, give it to ops. Ops can search the runner log for that exact string and use the sandbox name to inspect gateway events. For an HTTP service error, look up the reference in the Hackman server log. OpenShell profile validation identifies invalid environment keys without returning their values.

API clients submit `{"question":"Which project has a late material delivery, who needs notice, and when?"}` to `POST /api/orgs/{org}/search` with a UUID `Idempotency-Key`. Reuse the key when retrying the same request. List jobs with `GET /api/orgs/{org}/search`, optionally passing `active=true`, `limit` and the returned cursor as `before`. Fetch the result from `GET /api/orgs/{org}/runs/{id}` and its source from `GET /api/orgs/{org}/search/runs/{id}/evidence`.

### Publish a knowledge catalog

Register a repository connection, then open **Platform → Knowledge catalog** and publish a full commit SHA. The repository root contains `hackman.yaml`. The [Northline Construction catalog](deploy/lab/knowledge/hackman.yaml) uses three independent sources. Field operations live in PostgreSQL, a fictional CRM serves client accounts, and a document service reads signed contracts from Markdown. The shared project ID connects the stores. Their [Git skill](deploy/lab/knowledge/skills/northline/SKILL.md) explains the lookup order and the evidence to cite.

In the lab, run `python3 -B harness/lab_construction.py` to install the sources and their dedicated OpenShell worker. Then run `python3 -B harness/lab_knowledge.py` to seed the private Gitea catalog and publish its main commit. Ask “Which project has both a late purchase order and an inspection needing correction? Identify the client contact, notice deadline, and supporting record IDs.” Run `python3 -B harness/lab_knowledge_eval.py investigation` or `contact` to check a search against the fictional records. Pass `--run ID` to evaluate a saved job.

A skill group can reference a separate registered repository through `repository: {connection: <id>, commit: <sha>}`. Paths in `files` resolve at that commit. All entries in a group’s `selector` must match. Use `platform.<label>` for catalog labels, `agent.<label>` for the assigned agent, or `security.<policy>` with `enforced` or `excepted` for the admitted sandbox. An empty selector applies the group to every agent.

A source with `type: agent_tool` supplies a description. The agent profile supplies OpenCode’s native provider configuration and model ID. An integration engineer installs the read tools in the designated search profile and allows their endpoints in OpenShell. The demo tools expose fixed reads, with the database credential held by the connector. Live search tools return `{"records":[{"id":"…"}]}`. Agents answer in plain language. The search guest image packages `agent.mjs` and `search-budget.mjs` together in `/opt/brokkr`. Live searches default to six tool calls, configurable with HACKMAN_SEARCH_TOOL_BUDGET (0–64). A resolved answer must cite identifiable records retained with the run. The Northline demo derives its optional project filter from each store and validates incoming keys against that register. Omit the filter to compare all sites. An unresolved search continues until it exhausts that allowance, then publishes an inconclusive outcome with its draft and evidence. If the agent repeatedly makes no calls, the job records a stall and preserves its draft, reads, and unused budget. An answer can cite records as `[tool/id]`. Hackman reports failed calls and unmatched tool citations alongside the answer. Run details and Search show the actual tool responses (up to 64 KiB) and report any omitted reads. A reviewer can compare each claim with the original record.

Snapshot sources may contain inline documents or reference a named endpoint in the organization’s `knowledge_endpoints` configuration. An endpoint is either `{"file":"/absolute/path"}` or `{"https":"https://service.example/records"}` and supplies a JSON array of records with `id`, `title` and `text`. For protected HTTPS endpoints, enter the bearer token in Platform and reference its bundle name in the source’s `secret_bundle` field. Search captures up to 48 KiB of evidence per job. Only publish sources accessible to the organization’s search users.

### Pledge soak samples

The optional Pledge importer is separate from the Northline demo. To enable a soak sample, first obtain the Pledge lead's confirmation of 30 stable minutes and one takeover for that soak, plus a dedicated tenant-scoped read-only credential. On one designated lab operator host, run the importer once per five minutes during the approved soak window.

```sh
python3 -B harness/pledge_soak_search.py --origin "$PLEDGE_API_ORIGIN" \
  --tenant "$PLEDGE_TENANT" --credential-file "$PLEDGE_READ_TOKEN_FILE" --lead-confirmed-stable
```

Each invocation reserves one HTTP GET before contacting Pledge, including when a previous request failed. It publishes up to 16 attention rows to the `hackman-pledge-soak` Secret in `brokkr-lab`. The scoped claim ID, attention reason, timestamp and claim sequence are the evidence available for this sample. Register the authorized tenant’s mounted JSON file as a named file endpoint, then publish a catalog source referencing that endpoint. Jobs retain the sample captured at submission.

## Run with Docker

With Docker Desktop running and the sibling Pledge and Hackman checkouts present, `make local-up` builds the Rust service and starts PostgreSQL and a TLS-enabled Redpanda broker. The API is published on loopback port 4080. `make local-test` registers stock runners and exercises echo, job dependencies, broker restart during a job, and a public marketplace action. `make local-down` stops the containers and retains the database and broker volumes. The Compose configuration has passed validation here. The live run requires access to the Docker daemon.

## Run the runner locally

The runner uses [Playlet](https://github.com/evan-hines-js/playlet) at `../playlet`, checked out at the revision in `playlet.rev`. Cargo reads Brando, Niro and Ford from the sibling `../pledge` checkout. Use the commit recorded in `pledge.rev` for local Cargo and Compose builds. The lab image builder exports that revision directly from the sibling Git repository. The development server runs a real Brando partition owner against in-memory storage. Restarting the process clears the development data.

```sh
umask 077
jq -n --arg signing "$(openssl rand -hex 32)" --arg admin "$(openssl rand -hex 32)" \
  '{listen:"127.0.0.1:4000",public_url:"http://localhost:4000",
    signing_key:$signing,organizations:{octo:{admin_token:$admin}}}' > config.local.json
cargo run --locked -p brokkr -- dev config.local.json
```

In another terminal, submit a workflow and inspect the run.

```sh
api=http://localhost:4000/api/orgs/octo
admin=$(jq -r .organizations.octo.admin_token config.local.json)
request=$(jq -n --rawfile workflow conformance/00020_needs.yaml \
  '{workflow:$workflow,event:{name:"push",repo:"octo/demo",ref:"refs/heads/main"}}')
run=$(curl -fsS -H "Authorization: Bearer $admin" -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: local-needs-1' --data "$request" "$api/runs" | jq -er .run_id)
curl -fsS -H "Authorization: Bearer $admin" "$api/runs/$run" | jq
```

Jobs wait for a registered runner with matching labels. To inspect the actual executable BPMN without a runner or server, use `cargo run --locked -p brokkr -- compile conformance/00020_needs.yaml`.

## Services

* `serve CONFIG.json` connects to a Kafka-compatible broker and PostgreSQL. Set `BROKKR_KAFKA_BOOTSTRAP`, `BROKKR_KAFKA_CA` (CA certificate file) and `DATABASE_URL`. The default broker backend is Redpanda. Set `BROKKR_KAFKA_BACKEND=kafka` for Apache Kafka so Brando uses the correct transaction offset semantics. The default replication factor is three. Use `BROKKR_REPLICATION=1` for a single-broker test cluster. Give each replica a distinct `BROKKR_ORDINAL`. The host ensures its topics and applies the Brando and callback-store schemas at startup.
* `POST /api/orgs/{org}/registration-token` issues a short-lived token to an organization administrator. Register the runner with `config.sh --url PUBLIC_ORIGIN/org --token TOKEN`. The v2.335.0 registration client reaches the origin on its scheme's default port. Configure a reachable public origin and forward that port to the server for container runners.
  To enroll a runner in a group, an owner or admin can set `X-Brokkr-Runner-Group: org/builders` on the token request or choose the group in Runner setup. A workflow can select it with `runs-on: {group: org/builders, labels: linux}`. The runner must have both the assigned group and every requested label. Use `org/` or `ent/` to distinguish identically named groups registered in the organization.
* `POST /api/orgs/{org}/runs/{id}/cancel` cancels the process and queues a cancellation message for the runner. The run endpoint returns job outcomes, outputs, step timelines and completed logs.
* GitHub and Gitea connections live under `organizations.ORG.git_connections.ID` and accept `origin`, `webhook_secret` and an optional read-only `api_token`. Pushes arrive at `/webhooks/git_repo/{org}/{id}`. Repository dispatch uses the same path with `/dispatches`. It resolves the forge’s default branch unless the signed request specifies a branch in `ref`. The server verifies the raw request signature, selects workflows at the resolved SHA and evaluates their event filters. Each file is evaluated independently. If a file fails admission, the response reports its filename and error alongside the run IDs of valid matching workflows. Use a stable delivery ID for retried pushes or an `Idempotency-Key` for dispatches.
* To start a repository workflow manually, open **CI → Repositories**, select the repository and load a branch. Choose **Run workflow…** on a file that declares `workflow_dispatch`. The form reads the input declarations from that commit. If the branch moves before submission, reload the workflows to review the new revision.
* Reusable workflows can use `secrets: inherit` between repositories in one organization on the same forge. To allow inheritance across organizations in an enterprise, configure the verified owner memberships under `organizations.ORG.workflow_enterprises`. For example, `{"https://github.com/":{"acme":"acme-enterprise","acme-build":"acme-enterprise"}}` groups those two owners on GitHub. Each nested call passes on only the secrets its caller received.
* Runner variables, secrets and checkout credentials come from `organizations.ORG.repositories["ORG/REPO"]` under `vars`, `secrets` and `checkout_token`. Keep the config in an operator-controlled file. The Gitea API credential and runner checkout credential have independent scopes.
* An optional `oidc_key_file` points to an RSA private key in PKCS#8 DER format. Jobs with `id-token: write` can exchange their job bearer for a five-minute RS256 token during their lease. Discovery and JWKS are served at `/.well-known/openid-configuration` and `/oidc/jwks`.

## Artifact storage

By default, the broker stores artifact chunks in PostgreSQL, or in memory in development mode. To use MinIO or another S3-compatible store, add its origin to the top-level `artifact_origins` list and create the bucket. An organization administrator can then `PUT /api/orgs/{org}/artifact-storage` with `endpoint`, `bucket`, `region`, `access_key_id`, `secret_access_key` and an optional `session_token`. The broker signs path-style S3 writes and reads to `BUCKET/ORG/chunks/SHA256` and verifies the returned bytes. The stock action uses the normal Results and Azure block-blob endpoints on the broker.

Each new artifact pins its destination when created. Repeating the PUT for the same endpoint and bucket rotates credentials. `GET` lists destinations and the active selection. `DELETE` switches future artifacts back to internal storage. `DELETE /api/orgs/{org}/artifact-storage/{id}` removes a connection once its artifacts have expired or been deleted.

## Operator access

Open `/repositories` to connect a repository on an allowed GitHub or Gitea origin. From the repository, **Workflow runs** shows its runs with branch or tag, commit, status and step logs. Choose the branch and workflow file to start a run. The repository owner must match the selected Hackman organization. The registration form supplies a URL and secret for enabling signed push webhooks on the forge. Use `/runners` to enroll a stock GitHub Actions runner, and `/runs` to follow job progress and logs.

The lab runs its own Hackman Keycloak realm. The same `operator` account opens Hackman and [Gitea](https://gitea.demo.faultdomain.io/user/oauth2/Hackman). The generated password is stored in the `brokkr-demo-operator` Secret in `brokkr-lab`. Visit [the Hackman workspace](https://brokkr.demo.faultdomain.io/reviews) and choose **Continue with Keycloak**. The lab operator has the admin role in `octo`. To provision this client on a new lab, run `python3 -B harness/lab_keycloak.py` after creating the Hackman config Secret and before starting the server. For another installation, configure `keycloak.issuer`, `client_id`, `client_secret` and `subjects`. Each immutable Keycloak subject maps to organization roles, for example `{"<subject UUID>":{"octo":"admin"}}`. Register `PUBLIC_ORIGIN/auth/keycloak/callback` as the exact redirect for a confidential authorization-code client with S256 PKCE.

Set `github.client_id` and `github.client_secret` to enable GitHub sign-in. Use `PUBLIC_ORIGIN/auth/github/callback` as the OAuth callback. A preconfigured organization also needs its numeric `github_id` to accept provider identities. Visit `/runs` to select an organization, follow step logs, cancel a run or download its pinned BPMN. The dashboard shows Git connections, webhook URLs and recent runs. A tenant-scoped server-sent event refreshes the visible page when a run, step log or Git connection changes. Durable replicas exchange notices through PostgreSQL, and browsers reconcile periodically after missed notifications. The same BPMN is available through `GET /api/orgs/{org}/runs/{id}/bpmn`.

The organization API accepts repository-scoped overrides for secrets and variables. Use `PUT /api/orgs/{org}/secrets/{name}?repo=ORG/REPO` or the corresponding `variables` endpoint with a JSON object containing `value`. For a deployment environment, include both `repo` and `environment`, for example `?repo=octo/demo&environment=production`. The same scope applies to listing, updating and deleting a setting. Environment names are case-insensitive. Successful builds that declare `subjects` can publish signed provenance at `GET /api/orgs/{org}/runs/{id}/provenance` when the RSA signing key is configured.

## Runner verification

`make check` runs formatting, Clippy with warnings as errors, workspace tests and the engine boundary guard. The Ford worlds explore a default of 32 seeds each. For a larger or targeted run, use the same seed controls as Pledge.

```sh
BRANDO_SIM_FIRST_SEED=256 BRANDO_SIM_SEEDS=256 cargo test --locked -p brokkr-engine --test workflow_world --test queue_world --test artifact_world
```

The live smoke test registers a disposable stock runner and checks that a public JavaScript action's greeting lands in the finished step log. It requires Docker, network access to GitHub, a reachable broker and a dedicated test organization. Build the pinned runner image with `docker build -t brokkr-stock-runner:2.335.0 ../brokkr/brokkr/harness`, then run `harness/stock-runner.sh` with `BROKKR_URL` and `BROKKR_ADMIN_TOKEN`. Set `BROKKR_ADMIN_URL` if the test driver reaches the server through a different origin. The harness defaults to organization `octo`.

The full live driver is documented in [harness/README.md](harness/README.md).

The [design](docs/design.md) records the migration boundary and the remaining conformance work.
