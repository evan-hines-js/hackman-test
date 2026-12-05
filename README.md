# Hackman

Hackman runs finite workloads in policy-governed sandboxes. Niro tracks workflow dependencies. Hackman leases ready jobs to eligible workers, provisions OpenShell, runs the approved executable, records outputs, and removes the sandbox. Brando persists the control plane. A customer executable has no dependency on Brando, Niro, or an AI model.

## Run a task

The worker profile selects the sandbox source and the commands it can run. For example, these fields in a profile's `sandbox` section enable a Java report generator. The operator supplies the image digest and the native OpenShell `policy` for the filesystem and network access it needs.

```yaml
source:
  image: registry.example.com/ledger@sha256:<digest>
tasks:
  quarterly-report:
    program: /usr/bin/java
    args: ["-jar", "/opt/ledger/report.jar"]
    output: text
```

Submit the following workflow as the `workflow` string in an authenticated `POST /api/orgs/{org}/runs`. A workflow consisting entirely of named tasks can omit `event`. An optional `X-Brokkr-Runner-Pool` header selects the OpenShell pool. Use the returned run ID to retrieve status and outputs.

```yaml
name: Quarterly report
jobs:
  report:
    timeout-minutes: 15
    task:
      service: quarterly-report
      input: {quarter: 4}
```

The guest receives `{"task_id":"<job UUID>","input":{"quarter":4}}` on stdin. The ID stays stable across redelivery so an executable can deduplicate external writes. The profile sets a fixed argv and selects a digest-pinned OCI image, gateway template, or packaged rootfs archive. Images must support OpenShell sandbox execution and provide `/bin/sleep` for the sandbox lifetime. The executable's stdout becomes the `result` output on exit zero. For named outputs, set `output: report` and write `{"status":"success","outputs":{"file":"report.csv"}}`. A handled failure can return `{"status":"failure","message":"Missing ledger for Q4","outputs":{"partial":"October totals"}}` on exit zero. Each output value is a string bounded to 64 KiB.

To pass a result into another task, declare `needs: report` on that job and `context: {job: report, output: file}` inside its `task`. Hackman includes the selected value as `context` alongside the new input. Published skill groups can contribute an optional `instructions` string. Executables implement the input contract they need. OpenShell profiles explicitly opt into Actions step execution with `workflow_steps: true`.

## Search workspace

The Northline Construction demo uses the named `knowledge-search` task to investigate project records, client contacts, and signed contracts. The profile maps this task to the bundled OpenCode executable.

Open **Search** to ask an OpenShell agent a question across the organization’s published knowledge sources. Each submission creates an independent job in the organization's search queue with a 30-minute execution limit. The Northline lab has four search workers and four shared model inference slots. Open its link to follow progress, inspect the answer and read the evidence captured when the job was submitted. **Queued and running** shows outstanding work. **All searches** includes completed, cancelled and failed jobs. **Platform** manages sandbox profiles, connections and workers. **Security** manages sandbox requirements and approved exceptions.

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

## Run locally

Cargo reads Brando, Niro and Ford from the sibling `../pledge` checkout. Use the commit recorded in `pledge.rev` for local Cargo and Compose builds. The lab image builder exports that revision directly from the sibling Git repository. The development server runs a real Brando partition owner against in-memory storage. Restarting the process clears the development data.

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
* `POST /api/orgs/{org}/runs/{id}/cancel` cancels the process and queues a cancellation message for the runner. The run endpoint returns job outcomes, outputs, step timelines and completed logs.
* Gitea connections live under `organizations.ORG.git_connections.ID` and accept `origin`, `webhook_secret` and an optional read-only `api_token`. Pushes arrive at `/webhooks/git_repo/{org}/{id}`. Repository dispatch uses the same path with `/dispatches`. The server verifies the raw request signature, selects workflows at the resolved SHA and evaluates their event filters. Use a stable delivery ID for retried pushes or an `Idempotency-Key` for dispatches.
* Runner variables, secrets and checkout credentials come from `organizations.ORG.repositories["ORG/REPO"]` under `vars`, `secrets` and `checkout_token`. Keep the config in an operator-controlled file. The Gitea API credential and runner checkout credential have independent scopes.
* An optional `oidc_key_file` points to an RSA private key in PKCS#8 DER format. Jobs with `id-token: write` can exchange their job bearer for a five-minute RS256 token during their lease. Discovery and JWKS are served at `/.well-known/openid-configuration` and `/oidc/jwks`.

## Artifact storage

By default, the broker stores artifact chunks in PostgreSQL, or in memory in development mode. To use MinIO or another S3-compatible store, add its origin to the top-level `artifact_origins` list and create the bucket. An organization administrator can then `PUT /api/orgs/{org}/artifact-storage` with `endpoint`, `bucket`, `region`, `access_key_id`, `secret_access_key` and an optional `session_token`. The broker signs path-style S3 writes and reads to `BUCKET/ORG/chunks/SHA256` and verifies the returned bytes. The stock action uses the normal Results and Azure block-blob endpoints on the broker.

Each new artifact pins its destination when created. Repeating the PUT for the same endpoint and bucket rotates credentials. `GET` lists destinations and the active selection. `DELETE` switches future artifacts back to internal storage. `DELETE /api/orgs/{org}/artifact-storage/{id}` removes a connection once its artifacts have expired or been deleted.

## Operator access

Open `/repositories` to connect a repository on an allowed GitHub or Gitea origin. Choose the branch and workflow file to start a run. The repository owner must match the selected Hackman organization. The registration form supplies a URL and secret for enabling signed push webhooks on the forge. Use `/runners` to enroll a stock GitHub Actions runner, and `/runs` to follow job progress and logs.

The lab runs its own Hackman Keycloak realm. The same `operator` account opens Hackman and [Gitea](https://gitea.demo.faultdomain.io/user/oauth2/Hackman). The generated password is stored in the `brokkr-demo-operator` Secret in `brokkr-lab`. Visit [the Hackman workspace](https://brokkr.demo.faultdomain.io/reviews) and choose **Continue with Keycloak**. The lab operator has the admin role in `octo`. To provision this client on a new lab, run `python3 -B harness/lab_keycloak.py` after creating the Hackman config Secret and before starting the server. For another installation, configure `keycloak.issuer`, `client_id`, `client_secret` and `subjects`. Each immutable Keycloak subject maps to organization roles, for example `{"<subject UUID>":{"octo":"admin"}}`. Register `PUBLIC_ORIGIN/auth/keycloak/callback` as the exact redirect for a confidential authorization-code client with S256 PKCE.

Set `github.client_id` and `github.client_secret` to enable GitHub sign-in. Use `PUBLIC_ORIGIN/auth/github/callback` as the OAuth callback. A preconfigured organization also needs its numeric `github_id` to accept provider identities. Visit `/runs` to select an organization, follow step logs, cancel a run or download its pinned BPMN. The dashboard shows Git connections, webhook URLs and recent runs. A tenant-scoped server-sent event refreshes the visible page when a run, step log or Git connection changes. Durable replicas exchange notices through PostgreSQL, and browsers reconcile periodically after missed notifications. The same BPMN is available through `GET /api/orgs/{org}/runs/{id}/bpmn`.

The organization API accepts repository-scoped overrides for secrets and variables. Use `PUT /api/orgs/{org}/secrets/{name}?repo=ORG/REPO` or the corresponding `variables` endpoint with a JSON object containing `value`. Successful builds that declare `subjects` can publish signed provenance at `GET /api/orgs/{org}/runs/{id}/provenance` when the RSA signing key is configured.

## Verification

`make check` runs formatting, Clippy with warnings as errors, workspace tests and the engine boundary guard. The Ford worlds explore a default of 32 seeds each. For a larger or targeted run, use the same seed controls as Pledge.

```sh
BRANDO_SIM_FIRST_SEED=256 BRANDO_SIM_SEEDS=256 cargo test --locked -p brokkr-engine --test workflow_world --test queue_world --test artifact_world
```

The live smoke test registers a disposable stock runner and checks that a public JavaScript action's greeting lands in the finished step log. It requires Docker, network access to GitHub, a reachable broker and a dedicated test organization. Build the pinned runner image with `docker build -t brokkr-stock-runner:2.335.0 ../brokkr/brokkr/harness`, then run `harness/stock-runner.sh` with `BROKKR_URL` and `BROKKR_ADMIN_TOKEN`. Set `BROKKR_ADMIN_URL` if the test driver reaches the server through a different origin. The harness defaults to organization `octo`.

The full live driver is documented in [harness/README.md](harness/README.md).

The [design](docs/design.md) records the migration boundary and the remaining conformance work.
