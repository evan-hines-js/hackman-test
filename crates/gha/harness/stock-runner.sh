#!/usr/bin/env bash
# Against a running broker and an isolated organization, register a fresh stock
# runner and assert the action's actual output in the broker's finished log.
set -euo pipefail
: "${BROKKR_URL:?set the public broker origin accessible from the runner}"
: "${BROKKR_ADMIN_TOKEN:?set the test organization admin token}"
org=${BROKKR_ORG:-octo}
image=${BROKKR_RUNNER_IMAGE:-brokkr-stock-runner:2.335.0}
origin=${BROKKR_URL%/}
api="${BROKKR_ADMIN_URL:-$origin}/api/orgs/$org"
repo_root=$(cd "$(dirname "$0")/.." && pwd)
admin=(-H "Authorization: Bearer $BROKKR_ADMIN_TOKEN")
docker image inspect "$image" >/dev/null
token=$(curl -fsS -X POST "${admin[@]}" "$api/registration-token" | jq -er .token)
runner=$(docker run -d --rm -e "BROKKR_URL=$origin/$org" -e "RUNNER_TOKEN=$token" "$image")
cleanup() { docker stop "$runner" >/dev/null 2>&1 || true; }
trap cleanup EXIT
request=$(jq -n --arg repo "$org/demo" --rawfile workflow "$repo_root/conformance/00040_uses_action.yaml" \
    '{event:{name:"push",repo:$repo,ref:"refs/heads/main",actor:"brokkr"},workflow:$workflow}')
id=$(curl -fsS "${admin[@]}" -H 'Content-Type: application/json' --data "$request" "$api/runs" | jq -er .run_id)
for ((i=0; i<120; i++)); do
    run=$(curl -fsS "${admin[@]}" "$api/runs/$id")
    if jq -e '.status=="completed"' <<<"$run" >/dev/null; then
        jq -e '.conclusion=="success" and (.jobs[0].steps[0].log | contains("Hello, Brokkr!"))' <<<"$run"
        exit
    fi
    sleep 2
done
echo "Timed out waiting for run $id" >&2
exit 1
