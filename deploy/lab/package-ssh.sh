#!/bin/sh
# Package the client for OpenShell's main-process attachment, including the
# matching dynamic loader so the host distro and the studio base can differ.
set -eu
dest=$1
mkdir -p "$dest/lib"
cp "$(command -v ssh)" "$dest/client"
ldd "$dest/client" | awk '$2 == "=>" && $3 ~ /^\// {print $3} $1 ~ /^\// {print $1}' |
  while read -r library; do cp -L "$library" "$dest/lib/"; done
cat >"$dest/ssh" <<'WRAPPER'
#!/bin/sh
dir=$(dirname "$0")
exec "$dir/lib/ld-linux-x86-64.so.2" --library-path "$dir/lib" "$dir/client" "$@"
WRAPPER
chmod 755 "$dest/ssh"
