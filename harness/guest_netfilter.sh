#!/usr/bin/env bash
# Install Docker's matching iptables userspace into the guest without replacing its libc.
set -euo pipefail
image=${1:?extracted Docker image}
guest=${2:?guest root}
runtime="$guest/opt/brokkr/netfilter"
mkdir -p "$runtime" "$guest/usr/local/bin"
install -m755 "$image"/lib/ld-musl-*.so.1 "$runtime/loader"
install -m755 "$image/usr/sbin/xtables-nft-multi" "$runtime/"
for library in libxtables.so.12 libmnl.so.0 libnftnl.so.11; do
  install -m644 "$image/usr/lib/$library" "$runtime/$library"
done
cp -R "$image/usr/lib/xtables" "$runtime/"
for command in iptables ip6tables; do
  cat >"$guest/usr/local/bin/$command" <<'WRAPPER'
#!/bin/sh
root=/opt/brokkr/netfilter
export XTABLES_LIBDIR="$root/xtables"
exec "$root/loader" --library-path "$root" "$root/xtables-nft-multi" "${0##*/}" "$@"
WRAPPER
  chmod 755 "$guest/usr/local/bin/$command"
done
