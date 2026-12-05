# Playlet

Playlet is a node-local Kubernetes CRI v1 endpoint. Point kubelet at its Unix socket and select the `playlet` RuntimeClass in a Pod template. The node policy admits an image digest and its exact command and arguments. A Deployment can run OpenCode, or a Job can run a CLI and exit.

```text
kubelet ── CRI v1 ──► Playlet ── CRI v1 ──► containerd ──► selected runtime handler
                        │
                        └── node workload policy
```

## Node setup

1. Build the Linux daemon with `cargo build --release --locked -p playlet-cri`. The build needs the pinned Rust toolchain and `protoc` on PATH.
2. Register a handler named `playlet` with the node's backing runtime. The backing runtime must report the actual handler in `PodSandboxStatus`. Select the isolation implementation appropriate for the node. The kind fixture registers runc and provides ordinary Linux container isolation. A VM boundary requires a separately installed VM-backed handler.
3. Install the binary in `/usr/local/bin/playlet-cri`, a root-managed policy in `/etc/playlet.json`, and the supplied systemd unit. Start Playlet before switching kubelet. The example policy has two entries for the pinned OpenCode image, one for the server and one for `--version`. Omitted command or args matches an empty CRI vector, which retains the image default for that field.
4. Set kubelet's effective `containerRuntimeEndpoint` to `unix:///run/playlet/cri.sock` and restart kubelet. If kubelet has a separate image service endpoint override, point it at the same socket. Verify the node reports `playlet://0.1.0`. Configure each node eligible to run these Pods.

```sh
sudo install -m 0755 target/release/playlet-cri /usr/local/bin/playlet-cri
sudo install -m 0600 examples/opencode/node.json /etc/playlet.json
sudo install -m 0644 deploy/playlet-cri.service /etc/systemd/system/playlet-cri.service
sudo systemctl daemon-reload
sudo systemctl enable --now playlet-cri
sudo crictl --runtime-endpoint unix:///run/playlet/cri.sock version
```

## Run OpenCode

On a configured cluster, the example creates a RuntimeClass, a restricted namespace and a Deployment. The server listens on Pod loopback. Use a local port-forward to reach it.

```sh
kubectl apply -f examples/opencode/deployment.yaml
kubectl -n playlet-demo rollout status deployment/opencode
kubectl -n playlet-demo port-forward deployment/opencode 4096:4096
```

In another shell, run `curl -fsS http://127.0.0.1:4096/global/health`. The demo checks the server without model credentials. For an inference session, configure the provider on the workload. Cluster users with port-forward access can reach the demo server.

## Policy boundary

The node administrator owns the sockets, handler and policy. The socket directory is private and the listener accepts only its owner. Other runtime classes pass through so kubelet can continue running system Pods. To require Playlet for a tenant, enforce `spec.runtimeClassName: playlet` through cluster admission. Apply Kubernetes Pod Security and workload admission for mounts, environment, credentials and other Pod settings. These inputs can affect what even an approved executable does.

On managed Pods the gate rejects host network, IPC or PID namespaces, privileged settings, explicit devices and added capabilities. It admits each container independently, including init containers, using the backing runtime's sandbox identity. A local image ID must resolve to an approved repository digest. Exec, exec-based probes, attach and checkpoint are denied for managed containers. Logs and port-forward use normal Kubernetes interfaces.

Creation-time policy applies to newly created containers. Restart Playlet to load an updated policy. The backing runtime owns running processes, image storage and cleanup. Restarting Playlet reconnects to those objects. Kubelet receives backend errors and explicit permission denials through the CRI API.

## Code and verification

- `crates/playlet` owns the admission rules and the `Inventory` port for sandbox, container and image identity. An additional orchestrator adapter can reuse the gate.
- `crates/playlet-cri` serves kubelet's runtime and image services and implements the inventory port against the backing CRI socket. Its protobuf is vendored from Kubernetes cri-api v0.35.0 with the upstream license.
- `cargo test --workspace --locked` runs policy simulations, privilege translation checks and socket recovery tests.
- `tests/kind.sh /absolute/path/to/linux/playlet-cri` creates and removes its own single-node cluster with a private kubeconfig. Supply a Linux binary built for the Docker node's CPU. The test requires Docker, kind, kubectl, jq, curl and registry access. It checks OpenCode over HTTP, a finite Job, denied commands, daemon restart and repeated sandbox teardown.

The protocol definitions and runtime selection are documented in the [upstream CRI v1 API](https://github.com/kubernetes/cri-api/blob/v0.35.0/pkg/apis/runtime/v1/api.proto) and [Kubernetes RuntimeClass guide](https://kubernetes.io/docs/concepts/containers/runtime-class/).
