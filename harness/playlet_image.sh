#!/usr/bin/env bash
# Build from the workspace containing the broker and standalone Playlet.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
stage=${1:?usage: playlet_image.sh BUILD_DIRECTORY REGISTRY_IMAGE}
tag=${2:?supply a registry image tag}
mkdir -p "$stage"
stage=$(realpath "$stage")
layer=$(mktemp -d "$stage/layer.XXXXXXXX")
trap 'rm -rf "$layer"' EXIT
mkdir -p "$layer/usr/local/bin" "$layer/usr/local/share/playlet"
(cd "$root" && cargo build --locked -p brokkr-worker)
bash "$root/harness/package_linux_binary.sh" "${CARGO_TARGET_DIR:-$root/target}/debug/brokkr-worker" "$layer"
bash "$root/harness/playlet_guest.sh" "$layer/usr/local/share/playlet/agent-rootfs.tar.gz"
tar -czf "$stage/worker-layer.tgz" -C "$layer" usr opt
# This base provides the gateway-matched OpenShell client. The listener has no KVM device.
base=10.0.0.206:5443/brokkr/openshell-worker@sha256:539ee674f3d9e5864a688bde302df92199635b0099cc46636654fab925492f4e
crane append --platform linux/amd64 -b "$base" -f "$stage/worker-layer.tgz" -t "$tag"
crane digest "$tag" > "$stage/image.digest"
