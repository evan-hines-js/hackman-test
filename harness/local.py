"""Start and exercise Hackman's disposable durable control plane."""
import argparse
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory

HERE = Path(__file__).resolve().parent
STATE = HERE / ".state"


def command(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def initialize(state):
    if state.exists():
        for name in ("config.json", "oidc.der", "postgres.env", "tls/server.crt", "tls/server.key", "tls/ca.crt"):
            if not (state / name).is_file():
                raise RuntimeError(f"incomplete stack configuration: {state / name}")
        return
    with TemporaryDirectory(dir=state.parent) as temp:
        root = Path(temp) / "state"
        root.mkdir(mode=0o700)
        tls = root / "tls"
        tls.mkdir()
        # Keep the CA key outside the directory mounted into Redpanda.
        ca_key = Path(temp) / "ca.key"
        csr = Path(temp) / "redpanda.csr"
        extensions = Path(temp) / "extensions"
        extensions.write_text("subjectAltName=DNS:redpanda\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n")
        command("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "365",
                "-subj", "/CN=Hackman local test CA", "-addext", "basicConstraints=critical,CA:TRUE",
                "-keyout", ca_key, "-out", tls / "ca.crt", stderr=subprocess.DEVNULL)
        command("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=redpanda",
                "-keyout", tls / "server.key", "-out", csr, stderr=subprocess.DEVNULL)
        command("openssl", "x509", "-req", "-in", csr, "-CA", tls / "ca.crt", "-CAkey", ca_key,
                "-set_serial", "2", "-days", "365", "-extfile", extensions,
                "-out", tls / "server.crt", stderr=subprocess.DEVNULL)
        rsa = Path(temp) / "oidc.pem"
        command("openssl", "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048",
                "-out", rsa, stderr=subprocess.DEVNULL)
        command("openssl", "pkcs8", "-topk8", "-nocrypt", "-outform", "DER", "-in", rsa, "-out", root / "oidc.der")
        cfg = {"listen":"0.0.0.0:80", "public_url":"http://brokkr", "signing_key":secrets.token_hex(32),
               "oidc_key_file":"/etc/brokkr/oidc.der",
               "organizations":{org:{"admin_token":secrets.token_hex(32)} for org in ("octo", "acme")}}
        (root / "config.json").write_text(json.dumps(cfg, indent=2))
        (root / "postgres.env").write_text("POSTGRES_PASSWORD=" + secrets.token_hex(32) + "\n")
        # Containers run under different UIDs. Each receives only its particular mounts.
        tls.chmod(0o755)
        for path in [root / "oidc.der", root / "config.json", *tls.iterdir()]:
            path.chmod(0o444)
        (root / "postgres.env").chmod(0o600)
        root.rename(state)


def compose(*args, s3=False, **kwargs):
    files = ["-f", HERE / "stack/compose.yaml"]
    if s3:
        files.extend(["-f", HERE / "stack/s3.yaml"])
    return command("docker", "compose", "--env-file", STATE / "postgres.env", *files, *args, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["config", "up", "test", "view", "s3", "down"])
    parser.add_argument("cases", nargs="*", help="conformance cases; defaults to echo, needs, restart and marketplace action")
    args = parser.parse_args()
    initialize(STATE)
    from s3_roundtrip import prepare, run
    if args.action in ("s3", "config"):
        prepare(STATE)
    if args.action == "config":
        compose("config", "--quiet")
        compose("config","--quiet",s3=True)
        return
    if args.action == "down":
        compose("down", s3=(STATE / "s3-config.json").exists())
        return
    compose("up", "--build", "--wait", "--wait-timeout", "240", "-d", s3=args.action == "s3")
    port = os.getenv("BROKKR_PORT", "4080")
    origin = "http://127.0.0.1:" + port
    print("Hackman is listening at", origin, flush=True)
    if args.action == "up":
        return
    # Send Docker just the two upstream runner-image inputs.
    runner = HERE.parents[1] / "brokkr/brokkr/harness"
    image = "brokkr-stock-runner:2.335.0"
    with TemporaryDirectory() as temp:
        for name in ("Dockerfile", "entrypoint.sh"):
            shutil.copy2(runner / name, Path(temp) / name)
        command("docker", "build", "-t", image, temp)
    orgs = json.loads((STATE / "config.json").read_text())["organizations"]
    broker = compose("ps", "-q", "brokkr", capture_output=True, text=True).stdout.strip()
    env = dict(os.environ, BROKKR_URL="http://brokkr", BROKKR_ADMIN_URL=origin,
               BROKKR_ADMIN_TOKEN=orgs["octo"]["admin_token"], BROKKR_RUNNER_NETWORK="brokkr-local-workers",
               BROKKR_RUNNER_IMAGE=image, BROKKR_SECOND_ORG="acme", BROKKR_SECOND_ADMIN_TOKEN=orgs["acme"]["admin_token"],
               BROKKR_TEST_BROKER_CONTAINER=broker)
    if args.action == "view":
        os.environ.update(env)
        from conformance import Tenant
        from watch_run import watch
        token = compose("exec", "-T", "brokkr", "brokkr", "view-token", "/etc/brokkr/config.json",
                        "octo", port, capture_output=True, text=True).stdout.strip()
        tenant = Tenant("octo", orgs["octo"]["admin_token"])
        name = "brokkr-view-" + secrets.token_hex(6)
        watch(tenant, origin, token, lambda: tenant.runner(name=name), name)
        return
    if args.action == "s3":
        os.environ.update(env)
        run(STATE, HERE / "stack", lambda *args, **kw: compose(*args, s3=True, **kw))
        return
    command(sys.executable, "-B", HERE / "conformance.py", *(args.cases or ["00000","00020","00024","00040"]), env=env)


if __name__ == "__main__":
    main()
