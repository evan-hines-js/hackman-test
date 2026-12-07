#!/bin/sh
# Build the host and its guest launcher together on Linux amd64.
set -eu
: "${IMAGE_DESTINATION:?Set IMAGE_DESTINATION to the registry/repository:tag}"
: "${REGISTRY_CERT_DIR:?Set REGISTRY_CERT_DIR to the registry CA directory}"
test "$(uname -m)" = x86_64
repo=$(cd "$(dirname "$0")/../.." && pwd)
playlet="$repo/../playlet"
if [ "$(git -C "$playlet" rev-parse HEAD)" != "$(cat "$repo/playlet.rev")" ]; then
  echo "Check out the revision in playlet.rev before building the studio image" >&2
  exit 1
fi
target=${CARGO_TARGET_DIR:-"$repo/target"}
mkdir -p "$target"
target=$(cd "$target" && pwd)
npm ci --prefix "$repo/crates/hackman"
(cd "$repo" && cargo build --locked --release -p hackman --target-dir "$target")
make -C "$playlet" guest-launcher CARGO_TARGET_DIR="$target"
base=$(sed -n '/name: gateway$/,/image: /s/^ *image: //p' "$(dirname "$0")/worker.yaml")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
root="$dir/layer/opt/hackman"
mkdir -p "$root/lib"
cp "$target/release/hackman" "$root/hackman"
strip "$root/hackman"
"$(dirname "$0")/package-ssh.sh" "$root/transport"
cp "$(command -v crane)" "$root/crane"
cp "$playlet/target/playlet-tools/playlet-task" "$root/playlet-task"
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="-s -w" -o "$root/playlet-image-rootfs" "$playlet/tools/image-rootfs.go"
ldd "$target/release/hackman" | awk '$2 == "=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}' |
  while read -r lib; do cp -L "$lib" "$root/lib/"; done
tar -C "$dir/layer" -cf "$dir/layer.tar" opt
skopeo copy --src-cert-dir "$REGISTRY_CERT_DIR" "docker://$base" "oci:$dir/base:gateway"
umoci raw add-layer --image "$dir/base:gateway" --tag studio "$dir/layer.tar"
skopeo copy --digestfile "$dir/digest" --dest-cert-dir "$REGISTRY_CERT_DIR" "oci:$dir/base:studio" "docker://$IMAGE_DESTINATION"
cat "$dir/digest"
