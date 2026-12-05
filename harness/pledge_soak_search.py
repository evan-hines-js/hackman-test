"""Publish one tenant's bounded Pledge attention sample to the Hackman lab."""
import argparse
import base64
from datetime import datetime, timezone
import fcntl
import json
from pathlib import Path
import re
import time
from urllib.parse import urlencode, urlsplit
from urllib.request import build_opener, HTTPRedirectHandler, Request

from lab_run import NAMESPACE, kubectl


LIMIT = 16
INTERVAL = 300
MAX_BYTES = 512 * 1024


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def tenant_slug(value):
    if not re.fullmatch(r"[a-z0-9]{3,16}", value) or value == "platform":
        raise ValueError("Invalid tenant slug")
    return value


def insights_request(origin, tenant, token):
    parts = urlsplit(origin)
    if (parts.scheme != "https" or not parts.hostname or parts.username is not None
            or parts.password is not None or parts.path not in ("", "/") or parts.query or parts.fragment):
        raise ValueError("Supply the HTTPS origin of the Pledge API")
    path = f"/tenants/{tenant_slug(tenant)}/insights?"
    return Request(origin.rstrip("/") + path + urlencode({"limit": LIMIT}), method="GET",
                   headers={"Accept": "application/json", "Authorization": "Bearer " + token,
                            "X-Pledge-Tenant": tenant, "User-Agent": "hackman-search/0.1"})


def project(payload, tenant, captured):
    rows = payload["attention"]["rows"]
    if not isinstance(rows, list) or len(rows) > LIMIT:
        raise ValueError("Unexpected Pledge attention page")
    claims = {}
    for row in rows:
        ident = row["claim_id"]
        if ident is None:
            continue
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}", ident) or not ident.startswith(tenant + "--"):
            raise ValueError("Unexpected claim identifier for this tenant")
        reason = row["reason"]
        since = row["since"]
        if not re.fullmatch(r"[a-z][a-z0-9_]{0,63}", reason):
            raise ValueError("Invalid attention reason")
        if not isinstance(since, str) or len(since) > 40 or datetime.fromisoformat(since.replace("Z", "+00:00")).tzinfo is None:
            raise ValueError("Invalid attention timestamp")
        sequence = row["sequence"]
        if type(sequence) is not int or not 0 <= sequence < 2**64:
            raise ValueError("Missing claim fact sequence")
        claim = claims.setdefault(ident, {"id": ident, "service": "Operator attention",
                                         "status": "Needs attention", "history": []})
        claim["history"].append([since, f"{reason.replace('_', ' ')} (claim sequence {sequence})."])
    return {"label": f"Pledge soak · {tenant} · attention sample", "captured_at": captured,
            "claims": list(claims.values())}


def reserve(state, now):
    """Reserve the request before sending it, including across concurrent starts and failures."""
    state.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with state.open("a+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        lock.seek(0)
        last = lock.read().strip()
        if last and now - float(last) < INTERVAL:
            return False
        lock.seek(0)
        lock.truncate()
        lock.write(str(now))
        lock.flush()
        return True


def publish(tenant, snapshot):
    encoded = base64.b64encode(json.dumps(snapshot).encode()).decode()
    secret = {"apiVersion": "v1", "kind": "Secret", "type": "Opaque",
              "metadata": {"name": "hackman-pledge-soak", "namespace": NAMESPACE},
              "data": {tenant + ".json": encoded}}
    kubectl("apply", "--server-side", "--field-manager=hackman-search-" + tenant, "-f", "-",
            input=json.dumps(secret), capture_output=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--origin", required=True)
    parser.add_argument("--tenant", required=True, type=tenant_slug)
    parser.add_argument("--credential-file", required=True, type=Path)
    parser.add_argument("--lead-confirmed-stable", required=True, action="store_true",
                        help="Pledge lead confirmed at least 30 stable minutes and one takeover for this soak")
    args = parser.parse_args()
    token = args.credential_file.read_text().strip()
    if not token or any(ch.isspace() for ch in token):
        raise ValueError("Invalid operator credential")
    request = insights_request(args.origin, args.tenant, token)
    state = Path.home() / ".local/state/hackman/soak-last-request"
    if not reserve(state, time.time()):
        return
    with build_opener(NoRedirect()).open(request, timeout=15) as response:
        raw = response.read(MAX_BYTES + 1)
    if len(raw) > MAX_BYTES:
        raise ValueError("Pledge response exceeds the sample limit")
    snapshot = project(json.loads(raw), args.tenant, datetime.now(timezone.utc).isoformat())
    publish(args.tenant, snapshot)


if __name__ == "__main__":
    main()
