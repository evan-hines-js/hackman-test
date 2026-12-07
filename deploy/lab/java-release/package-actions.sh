#!/bin/sh
# Materialize the configured public action sources at image build time.
set -eu
catalog=${1:?actions.lock.json}
destination=${2:?destination}
mkdir -p "$destination/repositories"
node -e '
const fs = require("node:fs");
for (const [ref, sha] of Object.entries(JSON.parse(fs.readFileSync(process.argv[1], "utf8")))) {
  const match = /^([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)@[^\s@]+$/.exec(ref);
  if (!match || !/^[0-9a-f]{40}$/.test(sha)) throw Error("Invalid locked action: " + ref);
  console.log(match[1], sha);
}' "$catalog" > "$destination/packages"
while read -r repository sha; do
  [ ! -d "$destination/repositories/$sha" ] || continue
  curl --fail --silent --show-error --location --retry 2 "https://codeload.github.com/$repository/tar.gz/$sha" -o "$destination/archive.tgz"
  mkdir "$destination/repositories/$sha"
  tar -xzf "$destination/archive.tgz" --no-same-owner --strip-components=1 -C "$destination/repositories/$sha"
done < "$destination/packages"
rm -f "$destination/archive.tgz" "$destination/packages"
cp "$catalog" "$destination/actions.lock.json"
