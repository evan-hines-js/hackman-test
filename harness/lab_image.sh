#!/usr/bin/env bash
# Export an amd64 OCI archive to the lab host which trusts the build registry.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
revision=$(cat "$root/pledge.rev")
playlet_revision=$(cat "$root/playlet.rev")
source_dir=$(mktemp -d)
trap 'rm -rf "$source_dir"' EXIT
mkdir "$source_dir/pledge" "$source_dir/playlet"
git -C "$root/../pledge" archive "$revision" Cargo.toml Cargo.lock crates .dockerignore | tar -x -C "$source_dir/pledge"
git -C "$root/../playlet" archive "$playlet_revision" | tar -x -C "$source_dir/playlet"
docker buildx build --platform linux/amd64 --label "com.pledgeclaims.brokkr.pledge-revision=$revision" --label "org.opencontainers.image.playlet-revision=$playlet_revision" --build-context "pledge=$source_dir/pledge" --build-context "playlet=$source_dir/playlet" --output type=oci,dest=- -f "$root/harness/stack/Dockerfile" "$root" |
  ssh -o BatchMode=yes root@10.0.0.97 'set -eu
    dir=$(mktemp -d /tmp/brokkr-publish.XXXXXXXX)
    trap '\''rm -rf "$dir"'\'' EXIT
    cat > "$dir/image.tar"
    skopeo copy --all --preserve-digests --dest-cert-dir /etc/docker/certs.d/10.0.0.206:5443 --digestfile "$dir/digest" oci-archive:"$dir/image.tar" docker://10.0.0.206:5443/brokkr/server:lab >&2
    printf "10.0.0.206:5443/brokkr/server@"
    cat "$dir/digest"'
