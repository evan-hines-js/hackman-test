# Hackman

Hackman runs and supervises sandboxed agents on OpenShell. Niro coordinates the stages of each assignment and Brando stores their state. Knowledge search and pull request review are example applications of the same runtime.

## Repository CI and integration status

The runner accepts signed GitHub and Gitea webhooks, resolves workflows at the pushed commit, and exposes job results and step logs. In the companion Studio, set `HACKMAN_REPOSITORY_CI_ORIGIN` to the runner service, then open **CI → Repositories** to connect the repository and obtain its webhook URL. The [repository push qualification](harness/README.md#repository-push-qualification) exercises an actual signed Gitea delivery through to the runner log.

As of December 7, 2026, the runner lives on `hackman/gha-runner` and the CI interface on [hackman/ci-studio](https://github.com/evan-hines-js/hackman-test/tree/hackman/ci-studio). On GitHub, `hackman-test/main` contains the hosted reference workflows and has independent Git history. The local development `main` at `a28de50` is an ancestor of both application branches. Both workflows already match the copies on the runner branch.

For integration, first reconcile the two Playlet branches: the runner pins `sandbox-command-sessions` at `617a314`, while Studio pins `fix/image-task-framing` at `5ebb898`. Playlet PR #1 merged the earlier `394bc8d` command-session revision. Resolve the guest launcher and launcher-test conflicts and validate both command sessions and framed image tasks before updating the two `playlet.rev` files to the same tested revision. Then integrate the runner and Studio on a branch based on Hackman’s `main`, preserving the hosted workflows and both sets of workspace crates, build targets and tests. The two application branches have diverged at the workspace root.

The December 7 sweep and follow-up checks verified 68/68 stock fixtures and 64/68 Playlet fixtures. The four outstanding Playlet cases need Docker inside the job sandbox. See the [qualification results](REVIEW_LOG.md#single-vm-qualification-on-december-7-2026) for the full-run counts and individual rechecks.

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

## Run locally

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

## Verification

`make check` runs formatting, Clippy with warnings as errors, workspace tests and the engine boundary guard. The Ford worlds explore a default of 32 seeds each. For a larger or targeted run, use the same seed controls as Pledge.

```sh
BRANDO_SIM_FIRST_SEED=256 BRANDO_SIM_SEEDS=256 cargo test --locked -p brokkr-engine --test workflow_world --test queue_world --test artifact_world
```

The live smoke test registers a disposable stock runner and checks that a public JavaScript action's greeting lands in the finished step log. It requires Docker, network access to GitHub, a reachable broker and a dedicated test organization. Build the pinned runner image with `docker build -t brokkr-stock-runner:2.335.0 ../brokkr/brokkr/harness`, then run `harness/stock-runner.sh` with `BROKKR_URL` and `BROKKR_ADMIN_TOKEN`. Set `BROKKR_ADMIN_URL` if the test driver reaches the server through a different origin. The harness defaults to organization `octo`.

The full live driver is documented in [harness/README.md](harness/README.md).

The [design](docs/design.md) records the migration boundary and the remaining conformance work.
