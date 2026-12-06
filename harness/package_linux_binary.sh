#!/usr/bin/env bash
# Package a trusted amd64 build with the loader and libraries against which it linked.
set -euo pipefail
binary=${1:?built Linux executable}
layer=${2:?OCI layer directory}
name=$(basename "$binary")
dest="/opt/brokkr/runtime/$name"
mkdir -p "$layer$dest/lib" "$layer/usr/local/bin"
install -s "$binary" "$layer$dest/$name"
loader=$(readelf -l "$binary" | sed -n 's/.*Requesting program interpreter: \(.*\)]/\1/p')
test -x "$loader"
install -m755 "$loader" "$layer$dest/loader"
deps=$(ldd "$binary")
while read -r lib; do install -m755 "$lib" "$layer$dest/lib/"; done < <(awk '$2 == "=>" && $3 ~ /^\// {print $3}' <<< "$deps")
cat > "$layer/usr/local/bin/$name" <<ENTRY
#!/bin/sh
exec "$dest/loader" --library-path "$dest/lib" "$dest/$name" "\$@"
ENTRY
chmod 755 "$layer/usr/local/bin/$name"
