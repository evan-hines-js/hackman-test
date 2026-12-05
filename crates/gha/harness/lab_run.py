"""Kubernetes client for the external runner conformance harness."""
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
NAMESPACE = os.getenv("BROKKR_NAMESPACE", "brokkr-lab")

def kubectl(*args, **kwargs):
    return subprocess.run(["kubectl", "--namespace", NAMESPACE, *args], check=True, text=True, **kwargs)
