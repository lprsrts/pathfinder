#!/usr/bin/env python3
"""Writes and signs a release manifest, as scripts/release.sh does locally.

    release_manifest.py <releases dir> <version> <commit>

<releases dir>/<version>/ holds the archives (pathfinder-<version>-<target>.tar.gz)
and the source tarball. It writes <releases dir>/latest.json with every file's
path, sha256 and size, the version's CHANGELOG section as notes, the sections
of the releases before it as earlier (so an app that skipped some can show what
it missed) and the commit, signs it with the Ed25519 key in
$PATHFINDER_RELEASE_KEY (base64, 32 bytes) into latest.json.sig (base64), the
format `collector sign` writes and the app checks, and copies both into
<version>/, where apps from 0.3.1 read them.
"""
import base64
import hashlib
import json
import os
import re
import shutil
import sys
from pathlib import Path

# The public key the app carries (app/src/update.rs RELEASE_PUBLIC_KEY): the
# signature is checked against it before anything is written.
PUBLIC_KEY = "ezpyuTi2AfXygNX9vT4sUcST9wiKLgYoS19D2PWRMko="

TARGETS = [
    "universal-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
]


def notes(changelog: str, version: str) -> str:
    out, on = [], False
    for line in changelog.splitlines():
        if re.match(rf"^## {re.escape(version)}( |$)", line):
            on = True
            continue
        if on and line.startswith("## "):
            break
        if on:
            out.append(line)
    return "\n".join(out).strip()


# How many earlier releases' notes a manifest carries, and how many bytes of
# them. Every install fetches it daily, so it stays small; anyone further
# behind gets a link to the changelog.
EARLIER = 20
EARLIER_BYTES = 16_000


def earlier(changelog: str, version: str) -> list:
    """The notes of the releases older than `version`, newest first, within
    EARLIER and EARLIER_BYTES."""
    found, seen, size = [], False, 0
    for line in changelog.splitlines():
        m = re.match(r"^## (\d+\.\d+\.\d+\S*)( |$)", line)
        if not m:
            continue
        if seen:
            text = notes(changelog, m.group(1))
            if len(found) == EARLIER or size + len(text.encode()) > EARLIER_BYTES:
                break
            if text:
                found.append({"version": m.group(1), "notes": text})
                size += len(text.encode())
        seen = seen or m.group(1) == version
    return found


def entry(root: Path, rel: str) -> dict:
    data = (root / rel).read_bytes()
    return {"path": rel, "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


def main() -> None:
    root, version, commit = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    repo = Path(__file__).resolve().parents[2]
    changelog = (repo / "CHANGELOG.md").read_text()
    text = notes(changelog, version)
    if not text:
        sys.exit(f'no "## {version}" section in CHANGELOG.md')
    files = {}
    for target in TARGETS:
        rel = f"{version}/pathfinder-{version}-{target}.tar.gz"
        if not (root / rel).is_file():
            sys.exit(f"missing {rel}")
        files[target] = entry(root, rel)
    files["source"] = entry(root, f"{version}/pathfinder-{version}-source.tar.gz")
    manifest = {
        "version": version,
        "files": files,
        "notes": text,
        "earlier": earlier(changelog, version),
        "commit": commit,
    }
    body = json.dumps(manifest, indent=2).encode()
    (root / "latest.json").write_bytes(body)

    # Imported here so the notes functions above load without it.
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    key = Ed25519PrivateKey.from_private_bytes(base64.b64decode(os.environ["PATHFINDER_RELEASE_KEY"].strip()))
    sig = key.sign(body)
    public = base64.b64encode(
        key.public_key().public_bytes_raw()
    ).decode()
    if public != PUBLIC_KEY:
        sys.exit("PATHFINDER_RELEASE_KEY is not the key whose public half the app carries")
    (root / "latest.json.sig").write_text(base64.b64encode(sig).decode())
    for name in ("latest.json", "latest.json.sig"):
        shutil.copy(root / name, root / version / name)
    print(f"signed the manifest for {version} ({len(files)} files)")


if __name__ == "__main__":
    main()
