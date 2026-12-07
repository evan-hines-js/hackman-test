"""Verify an Actions archive through both a stock worker and MinIO's client."""
import io
import json
import os
import re
import secrets
import zipfile
from conformance import Tenant


def prepare(state):
    config = json.loads((state / "config.json").read_text())
    config["artifact_origins"] = ["http://minio:9000"]
    path = state / "s3-config.json"
    # Replace atomically so another stack invocation cannot read a partial config.
    tmp = state / ("s3-config-" + secrets.token_hex(8))
    tmp.write_text(json.dumps(config))
    tmp.chmod(0o444)
    tmp.replace(path)
    env = state / "minio.env"
    password = secrets.token_hex(32)
    try:
        fd = os.open(env, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        password = load_password(state)
    else:
        with os.fdopen(fd, "w") as out:
            out.write("MINIO_ROOT_USER=brokkr\nMINIO_ROOT_PASSWORD=" + password + "\n")
    mc_env = state / "mc.env"
    with os.fdopen(os.open(mc_env, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as out:
        out.write("MC_HOST_local=http://brokkr:" + password + "@minio:9000\n")


def load_password(state):
    env = dict(line.split("=", 1) for line in (state / "minio.env").read_text().splitlines())
    return env["MINIO_ROOT_PASSWORD"]


def run(state, stack, compose):
    def mc(*args, **kwargs):
        return compose("run", "--rm", "--no-deps", "-T", "mc", *args, **kwargs)

    mc("ready", "local", timeout=120)
    mc("mb", "--ignore-existing", "local/brokkr-artifacts")
    tenant = Tenant("octo", os.environ["BROKKR_ADMIN_TOKEN"])
    storage = "/artifact-storage"
    initial = tenant.call(storage)
    if initial["active"] is not None:
        raise RuntimeError("S3 smoke requires an unused active storage selection in the local octo tenant")
    tenant.call(storage, "PUT", {"endpoint":"http://minio:9000", "bucket":"brokkr-artifacts",
                                 "region":"us-east-1", "access_key_id":"brokkr", "secret_access_key":load_password(state)})
    try:
        with tenant.runner():
            submission = {"workflow":(stack / "s3-workflow.yaml").read_text(),
                          "event":{"name":"push", "repo":"octo/demo", "ref":"refs/heads/main"}}
            run_id = tenant.call("/runs", "POST", submission)["run_id"]
            result = tenant.wait("/runs/" + run_id)
        if result["conclusion"] != "success":
            raise AssertionError("stock upload/download failed for " + run_id)
        job = next(job for job in result["jobs"] if job["name"] == "producer")
        digest = job["outputs"]["digest"]
        if not re.fullmatch("[a-f0-9]{64}", digest):
            raise AssertionError("missing stock upload-artifact digest")
        # The tiny ZIP is one content-addressed chunk. Verify the bytes without the broker.
        archive = mc("cat", "local/brokkr-artifacts/octo/chunks/" + digest, stdout=-1).stdout
        with zipfile.ZipFile(io.BytesIO(archive)) as zip_file:
            if zip_file.read("proof.txt") != ("hello-s3-" + run_id + "\n").encode():
                raise AssertionError("MinIO archive differs from the producing run")
        print("PASS stock S3 archive", run_id)
    finally:
        tenant.call(storage, "DELETE")
