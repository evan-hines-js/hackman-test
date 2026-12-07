# GitHub Actions conformance

| Check | What it verifies | How to run |
| --- | --- | --- |
| Workflow admission | For each of 195 upstream workflow-reader fixtures, resolve the entry YAML and bundled reusable workflows, apply the supplied parser limits and permission policy, then compile the jobs. Compare acceptance or rejection to the upstream reader verdict. | `cargo test --locked -p brokkr-engine --test github_reference` |
| Event selection | Match each of the 37 event names in the pinned schema against every other name in scalar, list and mapping form. Check positive and negative filters for 137 event activities, plus push branch, tag and path filters and pull-request base branches. | Same Rust test |
| Expressions | Exercise lexing, parsing, evaluation, error stage, message and result type/value using the exact expressions library installed for the guest. The reference marks five of the 1,020 vectors as skipped on TypeScript. | `make expression-conformance` |
| Runner qualification | Submit each workflow through the broker on both the GitHub stock runner and the playlet runner. Compare the jobs, steps, conclusions and logs to [expected.json](../expected.json). Some tests require a seeded Git repository, Docker or the configured results service. | **CI → Runner conformance → Run conformance**, on a deployment containing this inventory, or `python3 -B harness/lab_suite.py --backend both` |
| Cloud Run workflow import | Hackman's translator imports Google's pinned buildpacks example and preserves the runner label, OIDC permission, six action references and their order in the eight-step job. | In the Hackman repository, run `cargo test --locked -p gha --test published_workflow`. |
| Hackman upload and execution | Import the published JavaScript fixture through the browser, publish, run and check the three step results and per-step logs before and after reload. The test archives its imported model after use. | From the Hackman crate, run `node tests/ci-actions-conformance.mjs URL /path/to/conformance/00047_published_javascript.yaml`. Supply a Playwright storage-state file with `HACKMAN_STORAGE_STATE` if the deployment requires sign-in. |

## GitHub-hosted comparison

The [manually dispatched workflow](../../.github/workflows/actions-hosted-conformance.yml) runs published JavaScript actions on hosted Linux, macOS and Windows, checks an OIDC token's audience and repository binding, checks the absence of OIDC access on unprivileged jobs, and calls the same reusable workflow with explicit, inherited and omitted secrets. The final job checks that the expected outputs reached the caller.

To run it, install the two checked-in workflow files in a disposable GitHub repository, set its repository secret `ACTIONS_CONFORMANCE_CANARY` to any nonempty test string, and dispatch **GitHub-hosted Actions conformance**. The reusable workflow returns only whether the canary was present. The hosted test is manual and uses that repository's runner minutes.

## What the runner cases exercise

The [workflow fixtures](../../conformance/) cover published JavaScript actions on Node 20 and 24, branch and commit references, local actions, published subdirectory actions, nested composites, Docker actions, registry images, action inputs and outputs, missing actions, and the order and state handoff of JavaScript pre, main and post hooks. Workflow cases cover step conditions, outcomes, file commands, environment and workspace boundaries, job dependencies and outputs, matrix include/exclude, cancellation, concurrency replacement, timeouts, typed dispatch inputs, checkout, artifact and cache round trips, services, OIDC and both local and repository-qualified reusable workflows. Each runtime fixture has its own expected result. A planned workflow still needs to pass its runner assertions.

## Known differences

The default Rust regression tests require an exact match with the checked-in discrepancy lists. A newly fixed case also changes the list and must be reviewed. The release check, `make reference-conformance`, uses the upstream verdict unless a GitHub-hosted execution establishes a different current result. Each such [hosted verdict](hosted-admission.json) pins the input hash and links the execution. The check still executes the fixture and requires the current verdict. The default regression test also tracks all differences from the original upstream corpus.

The pinned reader marks a scalar anchor as invalid in `errors-anchor-tag.yml`. Hosted GitHub Actions accepted the same syntax, including an unused scalar anchor, and executed both scalar and mapping aliases. Case 92 checks the resulting workspace contents on the lab runners. The raw reader comparison continues to report this difference. [Hosted execution](https://github.com/evan-hines-js/hackman-test/actions/runs/47726568800) · [GitHub documentation on YAML anchors](https://docs.github.com/en/actions/reference/workflows-and-actions/reusing-workflow-configurations#yaml-anchors-and-aliases)

Hosted GitHub rejected both `concurrency.yml` and `misc-jobs.yml` because jobs omit both steps and a reusable workflow. The separate `job-concurrency.yml` fixture dispatched its independent build and failed on the invalid evaluated deadline in another job. Case 96 exercises that job-level failure. [Concurrency validation](https://github.com/evan-hines-js/hackman-test/actions/runs/47740331967) · [Jobs validation](https://github.com/evan-hines-js/hackman-test/actions/runs/47741833932) · [Independent build](https://github.com/evan-hines-js/hackman-test/actions/runs/47740333543)

- [Workflow acceptance differences](admission-gaps.txt) identify valid cases the planner rejects and invalid cases it accepts. The reader comparison checks its verdict for the supplied workflow sources. It does not compare the complete expanded workflow or diagnostics.
- [Filter differences](filter-gaps.txt) identify event payloads that currently select the wrong workflow.
- The workflow admission test requires every runtime fixture to compile. Paired runner qualification then checks the resulting job and step behavior.
- The stock and playlet comparisons both use the Brokkr broker. The hosted workflow exercises additional platform and token behavior. The Gitea push check registers a disposable repository, installs a signed webhook and verifies the resulting job log against the pushed commit. Hosted GitHub webhook delivery, cron delivery, protected-environment approvals and private cross-repository reusable workflow access still need dedicated service-level tests.

## Updating the reference

The source of the reader fixtures, expression vectors and event names is GitHub's [languageservices repository at the pinned revision](https://github.com/actions/languageservices/tree/8e5973b4c9a14ebd526a44799823ac168dbcd291). Its MIT license is included here. The harness reads committed blobs and derives event activity types from the same revision's schema.

Regenerate the data with `python3 harness/reference/sync.py /path/to/languageservices`. Review any change of upstream revision separately from changes to the product's observed discrepancies.
