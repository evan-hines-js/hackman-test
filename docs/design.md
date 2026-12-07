# Hackman control plane

## Execution model

A workflow run owns a Niro BPMN instance. Compilation expands matrix axes and uses Niro’s `ModelBuilder` to map each job to a service task. The control plane starts the instance from `compile_model` and pins the canonical BPMN produced by `niro::write`. Later inputs reopen the pinned document, including XML persisted by the previous compiler. Parallel gateways fork and join independent paths. A conditional gateway checks the results of a job's dependencies and advances the skipped path when a dependency failed. The process identity includes the complete expanded job specification. A script-only edit changes that identity.

A Brando queue actor owns the runs and registered runners of one organization. Matching labels, assigning a job and reserving its runner happen in one decision on one partition. The small initial design trades per-organization throughput for atomic assignment. A process instance and an actor have independent lifetimes. The queue can hold several active instances.

The stock runner receives the entire job in a PipelineAgentJobRequest. It evaluates step expressions and executes scripts and remote, local or Docker action references using its normal workspace and step context. Step-level status and logs come back through timeline and log callbacks.

On submission the HTTP adapter writes the complete event and each expanded job specification to tenant-scoped immutable storage. The queue actor receives the BPMN, scheduling metadata and content references. A single pickup command checks the registered runner's labels, selects a job and commits its lease and workspace inputs together. The reply identifies the job and its content and includes the direct dependencies' results and outputs. The adapter reads and verifies the referenced bytes and constructs the stock runner message. A retry uses the same lease start and pinned inputs, including after the partition owner changes. Jobs submitted before this storage format still carry their original inline specification and event.

## As built

* The compiler pins the BPMN and job templates on submission. Niro consumes a start, completion, continuation or cancellation input. Brando records the resulting Niro changes as facts. Replay folds the recorded changes without evaluating YAML or fetching Git.
* The same partition-owner code runs behind the development and durable adapters. Kafka holds commands, committed facts, replies and parked records. PostgreSQL holds actor checkpoints, the timer index and runner timeline/log projections. Within a run, the first resolved SHA for a public action reference is recorded before the worker receives its download URL.
* The actor keys an organization by its slug. A run ID derives from the organization and submission idempotency key. Job, plan, timeline and step identifiers derive from that run and the job index. Runner and job bearers have distinct audiences. An active, permitted job receives a separate OIDC credential for its requested audience.
* A 130-second renewable lease accommodates the stock runner's renewal interval. Polls redeliver the same unacknowledged job. A cancellation or lease expiry leaves a stop message for that runner until acknowledged, including across actor replay. A terminal process cannot reopen from a late completion.
* The queue world exercises two tenants, duplicate commands, lost runners, acknowledgements and replay. A separate workflow world generates dependency graphs and compares Niro task readiness with an independent model under reordered completions, failures and cancellation. A host test races two pollers and replaces the partition owner. HTTP tests exercise the runner protocol and workload identity using the same host.

## Migration boundary

The strict reader matches all 195 pinned upstream reader fixtures. Runtime qualification exercises a separate inventory of 68 workflows and protocol cases against the stock runner and Playlet. It checks the resulting jobs, step outcomes and logs, including cases that inject runner loss or restart the broker. Covered features include job conditions, reusable workflows, matrix include/exclude, concurrency and cache round trips.

On December 7 the full paired run recorded 67 stock passes and 61 Playlet passes. Broker receipts and focused rechecks brought the verified totals to 68 and 64 respectively. Playlet still needs a job-scoped Docker engine for direct Docker commands, local Docker actions, registry actions and job containers with service DNS. The following paired batch returned 68/68 stock and 64/68 Playlet in one run. See the [qualification record](../REVIEW_LOG.md#single-vm-qualification-on-december-7-2026).

The control plane implements the artifact v4 Results protocol, signed build provenance, GitHub OAuth sign-in, Cedar roles, scoped secrets and variables, and a browser view of job progress and step logs. This runner qualification covers the checked-in fixtures. Hosted OAuth, private action downloads, organization role administration and migration from Phoenix storage have separate verification requirements.

Brando keeps the finalized artifact manifest, ordered chunk references and producer identity within the run. The content-addressed bytes live in PostgreSQL, a tenant-selected S3-compatible store, or the development memory adapter. Brando records the destination in the creation fact. A credential rotation for the same endpoint and bucket preserves existing references. The artifact world compares independent byte sequences across reordered uploads, retries, deletion, replacement and replay. Expiration hides artifacts from readers. Garbage collection of unreferenced bytes remains open.

The operator can export the exact BPMN document pinned to a run. Browser requests and API credentials resolve roles from the same directory on each request. Secret rotation preserves an acknowledged or unacknowledged job's pinned workspace during its active lease. A terminal run with declared artifact subjects creates a durable signing request. With a configured signing key, the service records the DSSE envelope for retrieval after restart.

The queue keeps bounded organization history and currently scans run items to find assignments. Large-scale cutover needs archival, an indexed ready queue and measured per-organization throughput. The service uses the Brando simulation crate's shared host supervisor configuration. A production rollout also needs recovery tests with real broker failover and PostgreSQL checkpoints.
