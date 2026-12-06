# Hackman lab

The public HTTPS host is `hackman.demo.faultdomain.io`. The UI, Niro engine and Playlet adapter run in the studio process. Its gateway sidecar provisions KVM guests. The agent sends inference requests through the private inference proxy. The proxy reads the DeepSeek credential from the lab Secret and authenticates to the provider. A CronJob submits the latest published Month's End model for the current and previous payroll months daily through the same HTTPS runs API as the UI.

Select the lab with `export KUBECONFIG="$HOME/.config/pledge/lab/pledge-kubeconfig.yaml"`. Apply the manifests with `kubectl apply -k deploy/lab` after provisioning the `playlet-lab` namespace and the following Secrets there.

| Secret | File key | Contents |
| --- | --- | --- |
| hackman-login | htpasswd | Nginx-compatible password hash for the operator account |
| months-end-trigger | netrc | curl netrc credentials for the public host |
| payroll-apps | Keys listed in `payroll/apps.yaml` | Kimai and Mattermost database and application credentials |
| payroll-integrations | KIMAI_TEAM, KIMAI_TOKEN, MATTERMOST_TOKEN | Payroll team identifier, Kimai reader token and Mattermost sender token |

Share `https://hackman.demo.faultdomain.io/` for CI. The BPMN studio is available at `/models`, and each CI run links to its execution diagram. Visitors can browse models, execution output, build artifacts, conformance results and sandbox policies without signing in. Changes and job submissions use the operator login. The lab Mac keeps that password in `~/.config/pledge/lab/hackman/operator-password`. The private credentials page has its own access control.

To build a new studio image, run `npm ci --prefix crates/hackman` and `cargo build --locked -p hackman` on Linux amd64 with the standalone Playlet and pinned Pledge checkouts next to this repository. The build host needs Go, crane and an OpenSSH client. The studio image includes the client for attaching to the canonical OpenShell process, the registry client, the archive writer, and the static guest launcher. The registry CA in this overlay authenticates the lab registry. Set `HACKMAN_BINARY`, `IMAGE_DESTINATION`, and `REGISTRY_CERT_DIR`, then run `deploy/lab/build-image.sh`. Set the studio image in `worker.yaml` to the digest it returns. Finish or export active runs before a rollout. The studio's Niro host uses in-memory execution history.

For live task logs run `kubectl -n playlet-lab logs deployment/hackman -c studio --timestamps`. Filter on the run UUID from the UI. Month’s End reads the payroll team at [Kimai](https://kimai.demo.faultdomain.io) and delivers private messages through [Mattermost](https://mattermost.demo.faultdomain.io/payroll). Open the receipt in the execution output to see the original message. Repeating the same notification in a demo round returns its original receipt. In the Run dialog, pick a demo scenario to fill the usual inputs. Reset demo advances the delivery round so that the same scenario can send a fresh post.

The service image catalog pins the OpenCode, Python and payroll images. The payroll image runs `/app/payroll.py`. Build the payroll image from the repository root with `docker build -f deploy/lab/services.Dockerfile --platform linux/amd64 .`. When an operator updates an image digest, Hackman publishes new versioned handles. The original job names on existing diagrams resolve to these packaged images.
