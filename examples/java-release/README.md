# Java JAR release demo

Open **Java JAR release** in Hackman Model studio, choose **Run**, and use the default inputs. Each run builds the bundled Java 17 project from source. Its run ID identifies its own MinIO objects.

| Order | Job | Evidence |
| --- | --- | --- |
| 1 | Build and test executable JAR | Maven compiles the application, runs two JUnit tests and packages the shaded JAR. The job executes the JAR and logs its SHA-256. |
| 2 | Scan packaged JAR with Trivy | The scan service reads the staged JAR and runs Trivy’s Java archive analyzer. The job checks for the bundled Commons Lang dependency and produces JSON and HTML reports. |
| 3 | Publish release to MinIO | The publisher verifies the JAR digest, writes the content-addressed files, then writes the release manifest that makes the files visible. |

The scan reports findings at every severity. The demo allows publication when the scan succeeds and identifies the bundled dependency. A failed prerequisite skips its dependent jobs. Open **Output** for the step results and **Worker calls** for provisioning and execution progress. **View published build artifacts** opens the HTML report, raw Trivy JSON, and downloadable JAR.

## Runner and storage

Importing [workflow.yaml](workflow.yaml) compiles the GitHub Actions jobs and dependencies into [java-release.bpmn](java-release.bpmn). Each job dispatches through Niro and runs the Brokkr Actions guest inside an OpenShell VM. This lab profile supports shell steps on a self-hosted runner. The Java sources and Maven dependency cache are in its pinned OCI image, so a demo run can build offline. The Trivy service maintains the vulnerability and Java databases on its own volume.

From the modeler repository root, build the worker with the Brokkr checkout supplied as a Docker build context.

```sh
docker buildx build --platform linux/amd64 \
  --build-context brokkr=../brokk-rs \
  -f deploy/lab/java-release/Workload.Dockerfile .
```

The lab runner uses the Brokkr guest from revision `ae1ec8790910ae4e2b06bc1d4412cee8e2b0a48a`. Configure its published image digest in `deploy/lab/service-images.json`. The artifact service uses the `java-minio-access` Kubernetes secret for its dedicated MinIO credentials and shares the `ARTIFACT_SIGNING_KEY` field of `java-artifact-access` with Hackman. Each job receives an artifact token scoped to its execution. The viewer uses the existing Hackman login.
