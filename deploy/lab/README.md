# Hackman lab

The public HTTPS host is `hacksman.demo.faultdomain.io`. The UI, Niro engine and Playlet adapter run in the studio process. Its gateway sidecar provisions KVM guests. A separate model service accepts inference requests from that pod. A CronJob submits the latest published Month's End model for the current and previous payroll months daily through the same HTTPS runs API as the UI.

Select the lab with `export KUBECONFIG="$HOME/.config/pledge/lab/pledge-kubeconfig.yaml"`. Apply the manifests with `kubectl apply -k deploy/lab` after provisioning the `playlet-lab` namespace and these two Secrets there.

| Secret | File key | Contents |
| --- | --- | --- |
| hackman-login | htpasswd | Nginx-compatible password hash for the operator account |
| months-end-trigger | netrc | curl netrc credentials for the public host |

The lab Mac keeps the operator's password in `~/.config/pledge/lab/hackman/operator-password`. Use `tr -d '\n' < "$HOME/.config/pledge/lab/hackman/operator-password" | pbcopy` to paste it into the browser. The HTTP gateway terminates authentication before forwarding to the loopback-only studio.

To build a new studio image, run `npm ci --prefix crates/hackman` and `cargo build --locked -p hackman` on Linux amd64 with the pinned Pledge checkout next to this repository. The build host needs Go, crane and an OpenSSH client. The studio image includes the client for attaching to the canonical OpenShell process, the registry client, the archive writer, and the static guest launcher. The registry CA in this overlay authenticates the lab registry. Set `HACKMAN_BINARY`, `IMAGE_DESTINATION`, and `REGISTRY_CERT_DIR`, then run `deploy/lab/build-image.sh`. Set the studio image in `worker.yaml` to the digest it returns. Finish or export active runs before a rollout. The studio's Niro host uses in-memory execution history.

For live task logs run `kubectl -n playlet-lab logs deployment/hackman -c studio --timestamps`. Filter on the run UUID from the UI. The sample Slack deliveries are recorded in the persistent demo outbox.

The service image catalog pins the OpenCode image and the Python image containing `/app/builtins.py`. Build the latter from the repository root with `docker build -f deploy/lab/services.Dockerfile --platform linux/amd64 .`. When an operator updates an image digest, Hackman publishes new versioned handles. The original job names on existing diagrams resolve to these packaged images.
