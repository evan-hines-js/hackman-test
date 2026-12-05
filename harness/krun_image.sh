#!/usr/bin/env bash
# Package the Linux runner and its guest disk on the amd64 lab builder.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
stage=${1:?usage: krun_image.sh BUILD_DIRECTORY REGISTRY_IMAGE}
tag=${2:?supply a registry image tag}
stage=$(realpath "$stage")
mkdir -p "$stage"
cd "$stage"
if [[ ! -d libkrun ]]; then git clone --depth=1 --branch v1.19.8 https://github.com/libkrun/libkrun libkrun; fi
test "$(git -C libkrun rev-parse HEAD)" = c4d283c233bc0ae1993c289ec2a1b4da2242f1f8
make -C libkrun -j4 BLK=1
if [[ ! -f fw.tgz ]]; then
  curl -fsSL https://github.com/libkrun/libkrunfw/releases/download/v5.6.4/libkrunfw-x86_64.tgz -o fw.tgz
fi
echo "25a5554137dcc11dd71246627264f67539154ee783aa8450acfa79139e802e64  fw.tgz" | sha256sum -c
mkdir -p fw
tar -xzf fw.tgz -C fw
layer=$(mktemp -d "$stage/layer.XXXXXXXX")
trap 'rm -rf "$layer"' EXIT
bin="$layer/usr/local/bin"
lib="$layer/usr/local/lib"
mkdir -p "$bin" "$lib" "$layer/usr/local/share/brokkr" "$layer/etc/ssl/certs"
(cd "$root" && cargo build --locked -p brokkr-worker)
install -s "${CARGO_TARGET_DIR:-$root/target}/debug/brokkr-worker" "$bin/"
cc -O2 -Wall -Werror -Ilibkrun/include "$root/crates/worker/vm/launch.c" -Llibkrun/target/release -lkrun -Wl,-rpath,/usr/local/lib -o "$bin/brokkr-vm"
install -s libkrun/target/release/libkrun.so.1.19.8 "$lib/"
ln -s libkrun.so.1.19.8 "$lib/libkrun.so.1"
cp -a fw/lib/x86_64-linux-gnu/libkrunfw.so* "$lib/"
cp /etc/ssl/certs/ca-certificates.crt "$layer/etc/ssl/certs/"
"$root/harness/krun_guest.sh" "$layer/usr/local/share/brokkr/guest.ext4"
# Only this trusted template is ever opened as QCOW2. Its backing is packaged read-only.
bytes=$(stat -c %s "$layer/usr/local/share/brokkr/guest.ext4")
qemu-img create -q -u -f qcow2 -F raw -b /usr/local/share/brokkr/guest.ext4 "$layer/usr/local/share/brokkr/root.qcow2" "$bytes"
chmod 444 "$layer/usr/local/share/brokkr/"{guest.ext4,root.qcow2}
tar -czf "$stage/worker-layer.tgz" -C "$layer" .
base=debian@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
crane append --platform linux/amd64 -b "$base" -f "$stage/worker-layer.tgz" -t "$tag" -o "$stage/worker.tar"
skopeo copy --dest-cert-dir "/etc/docker/certs.d/${tag%%/*}" --digestfile "$stage/image.digest" docker-archive:"$stage/worker.tar" docker://"$tag"
