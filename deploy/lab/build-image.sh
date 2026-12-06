#!/bin/sh
# Run on an amd64 Linux build host with skopeo, umoci and a built Hackman binary.
set -eu
: "${HACKMAN_BINARY:?Set HACKMAN_BINARY to the Linux amd64 executable}"
: "${IMAGE_DESTINATION:?Set IMAGE_DESTINATION to the registry/repository:tag}"
: "${REGISTRY_CERT_DIR:?Set REGISTRY_CERT_DIR to the registry CA directory}"
test "$(uname -m)" = x86_64
base=$(sed -n '/name: gateway$/,/image: /s/^ *image: //p' "$(dirname "$0")/worker.yaml")
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
root="$dir/layer/opt/hackman"
mkdir -p "$root/lib"
cp "$HACKMAN_BINARY" "$root/hackman"
strip "$root/hackman"
"$(dirname "$0")/package-ssh.sh" "$root/transport"
cp "$(command -v crane)" "$root/crane"
repo=$(cd "$(dirname "$0")/../.." && pwd)
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="-s -w" -o "$root/playlet-task" "$repo/crates/playlet/guest/task.go"
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="-s -w" -o "$root/playlet-image-rootfs" "$repo/crates/playlet/tools/image-rootfs.go"
ldd "$HACKMAN_BINARY" | awk '$2 == "=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}' |
  while read -r lib; do cp -L "$lib" "$root/lib/"; done
tar -C "$dir/layer" -cf "$dir/layer.tar" opt
skopeo copy --src-cert-dir "$REGISTRY_CERT_DIR" "docker://$base" "oci:$dir/base:gateway"
umoci raw add-layer --image "$dir/base:gateway" --tag studio "$dir/layer.tar"
skopeo copy --digestfile "$dir/digest" --dest-cert-dir "$REGISTRY_CERT_DIR" "oci:$dir/base:studio" "docker://$IMAGE_DESTINATION"
cat "$dir/digest"
