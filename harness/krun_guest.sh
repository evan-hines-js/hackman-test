#!/usr/bin/env bash
# Build a Linux ext4 guest for the worker host's architecture.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: krun_guest.sh OUTPUT.ext4}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
case "${BROKKR_GUEST_ARCH:-$(uname -m)}" in
  arm64|aarch64) arch=arm64; platform=arm64; hash20=73093db209e4e9e09dd7d15a47aeaab1b74833830df03efa5f942a1122c5fa71; hash24=2887a787e600588c0bac69748f8544b5627aff1e6957634225e6f59940297d7b ;;
  x64|x86_64|amd64) arch=x64; platform=amd64; hash20=df770b2a6f130ed8627c9782c988fda9669fa23898329a61a871e32f965e007d; hash24=2fc22187ff0f84142061112bb34fa8e1f5161172f0735b8aa98ba45917fa2369 ;;
  *) echo "Unsupported guest architecture" >&2; exit 1 ;;
esac
fs=$tmp/root
mkdir -p "$fs"
base=docker.io/library/buildpack-deps@sha256:c1074fbc2283024832adb97a9dab3f7717bbbb49e606cd00ccbfcdcb4ca92c8d
crane export --platform "linux/$platform" "$base" - | bsdtar -xf - -C "$fs"
mkdir -p "$fs/opt/brokkr" "$fs/usr/local/bin"
for pair in "20.20.2:$hash20" "24.23.0:$hash24"; do
  version=${pair%:*}
  curl -fsSL "https://nodejs.org/dist/v$version/node-v$version-linux-$arch.tar.xz" -o "$tmp/node.txz"
  (cd "$tmp" && echo "${pair#*:}  node.txz" | shasum -a 256 -c)
  bsdtar -xOf "$tmp/node.txz" "node-v$version-linux-$arch/bin/node" > "$fs/usr/local/bin/node${version%%.*}"
  chmod 755 "$fs/usr/local/bin/node${version%%.*}"
done
case "$platform" in
  arm64) jq_hash=6bc62f25981328edd3cfcfe6fe51b073f2d7e7710d7ef7fcdac28d4e384fc3d4 ;;
  amd64) jq_hash=020468de7539ce70ef1bceaf7cde2e8c4f2ca6c3afb84642aabc5c97d9fc2a0d ;;
esac
curl -fsSL "https://github.com/jqlang/jq/releases/download/jq-1.8.1/jq-linux-$platform" -o "$fs/usr/local/bin/jq"
(cd "$fs/usr/local/bin" && echo "$jq_hash  jq" | shasum -a 256 -c)
chmod 755 "$fs/usr/local/bin/jq"
ln -s node24 "$fs/usr/local/bin/node"
cp "$root"/crates/worker/guest/{package.json,package-lock.json,job.mjs} "$fs/opt/brokkr"
(cd "$fs/opt/brokkr" && npm ci --ignore-scripts --omit=dev --no-audit)
# Keep the Docker daemon and its Unix socket inside the job VM.
docker_base=docker.io/library/docker@sha256:aa3df78ecf320f5fafdce71c659f1629e96e9de0968305fe1de670e0ca9176ce
alpine=docker.io/library/alpine@sha256:d9e853e87e55526f6b2917df91a2115c36dd7c696a35be12163d44e6e2a4b6bc
mkdir -p "$tmp/docker" "$fs/opt/brokkr/docker"
crane export --platform "linux/$platform" "$docker_base" - | bsdtar -xf - -C "$tmp/docker" 'usr/local/bin/*'
for binary in docker dockerd docker-init docker-proxy containerd containerd-shim-runc-v2 ctr runc; do
  install -m755 "$tmp/docker/usr/local/bin/$binary" "$fs/opt/brokkr/docker/$binary"
done
# Preserve the canonical image name in the local content-addressed cache.
crane pull --platform "linux/$platform" "$alpine" "$tmp/alpine.tar"
mkdir "$tmp/alpine"
bsdtar -xf "$tmp/alpine.tar" -C "$tmp/alpine"
(cd "$tmp/alpine" && node -e 'const fs=require("fs");const m=JSON.parse(fs.readFileSync("manifest.json"));m[0].RepoTags=["alpine:3.20"];fs.writeFileSync("manifest.json",JSON.stringify(m));' && tar -cf "$fs/opt/brokkr/alpine.tar" .)
install -m755 "$root/crates/worker/guest/docker" "$fs/usr/local/bin/docker"
# Raw sparse template. The listener gives each job its own writable copy.
"${MKE2FS:-mke2fs}" -q -F -t ext4 -b 4096 -d "$fs" -L brokkr "$tmp/guest.ext4" 524288
mv "$tmp/guest.ext4" "$out"
