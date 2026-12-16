#!/usr/bin/env python3
"""Create an owner key locally. Only the verifier belongs on the host."""
import hashlib
import os
from pathlib import Path
import secrets

directory = Path.home() / ".config" / "hiring-radar"
directory.mkdir(mode=0o700, parents=True, exist_ok=True)
path = directory / "access-key.txt"
if not path.exists():
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as f:
        print(secrets.token_urlsafe(32), file=f)
key = path.read_text().strip()
if len(key) < 43:
    raise SystemExit("Expected a generated 256-bit access key")
print(f"Access key file: {path}")
print("RADAR_ACCESS_SHA256=" + hashlib.sha256(key.encode()).hexdigest())
