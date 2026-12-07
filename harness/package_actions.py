"""Rebuild the portable action archives embedded in the Brokkr server."""
import gzip
import hashlib
import io
from pathlib import Path
import tarfile
from urllib.request import urlopen
import zipfile

DEST = Path(__file__).resolve().parents[1] / "crates/server/assets/actions"
# These are the upstream v4 releases. Explicit Git commit pins in a workflow
# still resolve to that exact upstream commit.
RELEASES = {
    "upload-artifact": ("ea165f8d65b6e75b540449e92b4886f43607fa02", "dist/upload/index.js"),
    "download-artifact": ("d3f86a106a0bac45b974a628896c90dbdf5c8093", "dist/index.js"),
}


def artifact(name, revision, main):
    files = {}
    for path in ("action.yml", "LICENSE", main):
        url = f"https://raw.githubusercontent.com/actions/{name}/{revision}/{path}"
        with urlopen(url, timeout=30) as response:
            files[path] = response.read()
    # This client talks to Brokkr's v4 Results endpoint. The Git forge's
    # hostname does not describe that endpoint's protocol capabilities.
    guard = b"return !isGitHubHost && !isGheHost && !isLocalHost;"
    if files[main].count(guard) != 1:
        raise ValueError(f"Review the artifact service check in {name}@{revision}")
    files[main] = files[main].replace(guard, b"return false; // Brokkr implements the v4 Results service.")
    return files


def package(name, files):
    # actions/runner strips the enclosing directory of either archive.
    tar_bytes = io.BytesIO()
    zip_bytes = io.BytesIO()
    with tarfile.open(fileobj=tar_bytes, mode="w", format=tarfile.USTAR_FORMAT) as tar, zipfile.ZipFile(zip_bytes, "w") as archive:
        for path, data in sorted(files.items()):
            entry = tarfile.TarInfo(f"{name}/{path}")
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
            member = zipfile.ZipInfo(entry.name)
            member.external_attr = 0o100644 << 16
            archive.writestr(member, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    tarball = io.BytesIO()
    with gzip.GzipFile(fileobj=tarball, mode="wb", mtime=0) as gz:
        gz.write(tar_bytes.getvalue())
    (DEST / f"{name}.tar.gz").write_bytes(tarball.getvalue())
    (DEST / f"{name}.zip").write_bytes(zip_bytes.getvalue())
    print(name, hashlib.sha256(tarball.getvalue()).hexdigest())


if __name__ == "__main__":
    package("attest", {"action.yml": (DEST / "attest.yml").read_bytes()})
    for name, (revision, main) in RELEASES.items():
        package(name, artifact(name, revision, main))
