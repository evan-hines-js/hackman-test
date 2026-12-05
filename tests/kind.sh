#!/usr/bin/env bash
# Test the actual kubelet -> Playlet -> containerd path on a disposable node.
set -euo pipefail
binary=${1:?pass a Linux playlet-cri binary for this Docker host architecture}
[[ -f "$binary" ]] || exit 2
binary="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
cd "$(dirname "$0")/.."
scratch=$(mktemp -d)
export KUBECONFIG="$scratch/kubeconfig"
cluster="playlet-test-$(date +%s)-$$"
node="$cluster-control-plane"
clean() {
    code=$?
    if (( code != 0 )); then
        [[ ! -f "$scratch/exec.log" ]] || cat "$scratch/exec.log" >&2
        kubectl -n playlet-demo get events --sort-by=.lastTimestamp >&2 || true
        docker exec "$node" journalctl -u playlet-cri -n 15 --no-pager >&2 || true
    fi
    if [[ -n "${forward_pid:-}" ]]; then kill "$forward_pid" 2>/dev/null || true; fi
    kind delete cluster --name "$cluster" --kubeconfig "$KUBECONFIG"
    rm -rf "$scratch"
}
trap clean EXIT
cri() { docker exec "$node" crictl -r unix:///run/playlet/cri.sock -i unix:///run/playlet/cri.sock "$@"; }
k() { kubectl -n playlet-demo "$@"; }
wait_for() {
    for ((n=0; n<90; n++)); do
        if "$@"; then return 0; fi
        sleep 1
    done
    echo "Timed out waiting for $*" >&2
    return 1
}
kind create cluster --name "$cluster" --kubeconfig "$KUBECONFIG" --config tests/kind.yaml \
    --image kindest/node@sha256:452d707d4862f52530247495d180205e029056831160e22870e37e3f6c1ac31f --wait 150s
docker cp "$binary" "$node:/usr/local/bin/playlet-cri"
docker cp examples/opencode/node.json "$node:/etc/playlet.json"
docker cp deploy/playlet-cri.service "$node:/etc/systemd/system/"
docker exec "$node" systemctl daemon-reload
docker exec "$node" systemctl start playlet-cri
cri version | grep -Eq 'RuntimeName: +playlet'
docker exec "$node" sed -i 's|^containerRuntimeEndpoint: .*|containerRuntimeEndpoint: unix:///run/playlet/cri.sock|' /var/lib/kubelet/config.yaml
docker exec "$node" systemctl restart kubelet
node_uses_playlet() { [[ $(kubectl get node "$node" -o jsonpath='{.status.nodeInfo.containerRuntimeVersion}') == playlet://* ]]; }
wait_for node_uses_playlet
kubectl apply -f examples/opencode/deployment.yaml
k rollout status deployment/opencode --timeout=300s
container_id() { k get pod -l app=opencode -o jsonpath='{.items[0].status.containerStatuses[0].containerID}'; }
before=$(container_id)
[[ -n "$before" ]]
cri inspect "${before#*://}" | jq -e '.status.state == "CONTAINER_RUNNING"' >/dev/null
cri images -o json | jq -e 'any(.images[].repoDigests[]; startswith("ghcr.io/anomalyco/opencode@"))' >/dev/null

# Exercise the backend streaming URL returned through CRI with a real HTTP request.
k port-forward --address=127.0.0.1 deployment/opencode :4096 >"$scratch/forward.log" 2>&1 &
forward_pid=$!
healthy() {
    local port
    port=$(sed -n 's/^Forwarding from 127.0.0.1:\([0-9]*\) ->.*/\1/p' "$scratch/forward.log" | head -1)
    [[ -n "$port" ]] && curl --noproxy '*' -fsS --max-time 3 "http://127.0.0.1:$port/global/health" | jq -e '.healthy == true'
}
wait_for healthy

# Restart the endpoint abruptly. Containerd must retain ownership, including
# the original handler used for subsequent admission and debug checks.
previous=$(docker exec "$node" systemctl show -p MainPID --value playlet-cri)
docker exec "$node" kill -KILL "$previous"
recovered() {
    local current
    current=$(docker exec "$node" systemctl show -p MainPID --value playlet-cri)
    [[ "$current" != "$previous" && "$current" != 0 ]] && cri inspect "${before#*://}" | jq -e '.status.state == "CONTAINER_RUNNING"' >/dev/null
}
wait_for recovered
[[ "$(container_id)" == "$before" ]]
wait_for healthy
# The upgraded kubectl exec stream can mask the runtime status. Check the
# gRPC denial directly, including the message available to node operators.
if cri exec --sync "${before#*://}" opencode --version >"$scratch/exec.log" 2>&1; then exit 1; fi
grep -q 'PermissionDenied.*out-of-band exec' "$scratch/exec.log"

# Use the same template to exercise a permitted finite workload and a denied argv.
k get deploy opencode -o json | jq '{
    apiVersion:"batch/v1", kind:"Job", metadata:{name:"version"},
    spec:{backoffLimit:0, template:{spec:.spec.template.spec}}
} | .spec.template.spec.restartPolicy="Never" | .spec.template.spec.containers[0].args=["--version"]' | k apply -f -
k wait --for=condition=complete job/version --timeout=120s
k logs job/version | grep -Eq '^[0-9]+\.[0-9]+\.'
k get deploy opencode -o json | jq '{apiVersion:"v1",kind:"Pod",metadata:{name:"denied"},spec:.spec.template.spec} | .spec.containers[0].command=["sh"]' | k apply -f -
denied() { k get events --field-selector involvedObject.name=denied -o json | jq -e 'any(.items[]; .message | contains("Playlet did not admit this image and argument vector"))' >/dev/null; }
wait_for denied

# Confirm repeated teardown through the CRI API on a sandbox outside kubelet reconciliation.
docker exec -i "$node" sh -c 'cat > /tmp/playlet-sandbox.json' <<'JSON'
{"metadata":{"name":"cleanup","namespace":"playlet-demo","uid":"cleanup-test","attempt":1},"linux":{"cgroup_parent":"kubepods.slice"},"log_directory":"/tmp"}
JSON
pod=$(cri runp --runtime playlet /tmp/playlet-sandbox.json)
cri stopp "$pod"
cri stopp "$pod"
cri rmp "$pod"
cri pods -o json | jq -e --arg id "$pod" 'all(.items[]; .id != $id)' >/dev/null
echo "Passed OpenCode HTTP, Job exit, policy denial, restart and repeated teardown."
