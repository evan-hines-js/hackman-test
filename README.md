# Playlet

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

## Verification

Run `make check` to format-check, lint and test the workspace. The lifecycle simulations dispatch through Niro with a scripted OpenShell CLI. The mixed-workflow test exercises the native, sandboxed and human steps.
