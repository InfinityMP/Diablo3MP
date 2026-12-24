#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Make a patch: one zip that the Infinity app for the Switch installs.

    make_patch.py key  <key file>       a new signing key. Keep it private and out of any repository
    make_patch.py make <patch.zip> --name DeluxeKartMP --version 0.1.0 --game-id <16 digits> --game-version 4.0.1 [--game-version ...]
                       --file exefs/subsdk4=<path> [--file ...] [--login] [--servers <id>] [--key <key file>]
    make_patch.py sign <patch.zip> --key <key file>    signs one that was made without a key
    make_patch.py show <patch.zip>

For Infinity's list, give every version a link of its own whose file never changes: the site approves that one file by its SHA-256.
For players who add the patch by its link, keep that link the same: "Update" in the app gets it again.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

RAW = (serialization.Encoding.Raw, serialization.PublicFormat.Raw)


def fail(text: str) -> None:
    sys.exit(f"patch: {text}")


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def public(key: Ed25519PrivateKey) -> str:
    return b64(key.public_key().public_bytes(*RAW))


def fingerprint(key: str) -> str:
    digest = hashlib.sha256(base64.urlsafe_b64decode(key + "=")).hexdigest()
    return " ".join(digest[i:i + 4] for i in range(0, 16, 4))


def new_key(path: Path) -> Ed25519PrivateKey:
    key = Ed25519PrivateKey.generate()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(b64(key.private_bytes_raw()), encoding="ascii")
    return key


def load_key(path: Path) -> Ed25519PrivateKey:
    return Ed25519PrivateKey.from_private_bytes(base64.urlsafe_b64decode(path.read_text().strip() + "="))


def signature(files: dict[str, bytes], key: Ed25519PrivateKey) -> bytes:
    """patch.sig for these files. The app makes the same text from the zip."""
    text = "infinity patch 1\n" + "".join(f"{hashlib.sha256(files[n]).hexdigest()}  {n}\n" for n in sorted(files, key=str.encode))
    return f"{public(key)}\n{b64(key.sign(text.encode()))}\n".encode()


def write(path: Path, manifest: dict, files: dict[str, bytes], key: Ed25519PrivateKey | None = None) -> bytes:
    return pack(path, {"patch.json": json.dumps(manifest, indent=1, ensure_ascii=False).encode() + b"\n", **files}, key)


def pack(path: Path, files: dict[str, bytes], key: Ed25519PrivateKey | None) -> bytes:
    if key:
        files["patch.sig"] = signature(files, key)
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for name in sorted(files):
            # A fixed date: the same files always make the same zip.
            z.writestr(zipfile.ZipInfo(name, (2020, 1, 1, 0, 0, 0)), files[name], zipfile.ZIP_DEFLATED)
    return path.read_bytes()


def allowed(name: str) -> bool:
    """What the app installs."""
    parts = name.split("/")
    if len(name) > 122 or not re.fullmatch(r'[ -~]+', name) or re.search(r'[\\:*?"<>|]', name) or any(p != p.strip(" ") or p.endswith(".") or not p for p in parts):
        return False
    if parts[0] == "exefs":
        return bool(re.fullmatch(r"exefs/subsdk[0-9]", name))
    return parts[0] == "romfs" and len(parts) > 1 and name.lower() not in ("romfs/infinity/login.txt", "romfs/infinity/server.txt") and not name.lower().endswith((".nro", ".nrr", ".nso"))


def make(a: argparse.Namespace) -> None:
    title = a.game_id.upper()
    if not re.fullmatch(r"[0-9A-F]{16}", title):
        fail("the game id must be 16 hexadecimal digits")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", a.version):
        fail("the version must look like 1.2.0 or 1.2.0-rc.1")
    if len(a.game_version) > 8 or not all(0 < len(v) <= 16 for v in a.game_version):
        fail("up to 8 game versions, each as the console shows it")
    files = {}
    for item in a.file:
        name, _, source = item.partition("=")
        if not allowed(name) or name.lower() in map(str.lower, files):
            fail(f"{name!r} can't be in a patch: it takes exefs/subsdk0 to exefs/subsdk9, and files under romfs/ that aren't programs")
        if not Path(source).is_file():
            fail(f"{source} isn't there")
        files[name] = Path(source).read_bytes()
    manifest = {"infinity_patch": 1, "name": a.name, "version": a.version, "game_id": title, "game_versions": a.game_version}
    if a.login:
        manifest["login"] = True
    if a.servers:
        if not re.fullmatch(r"[a-z0-9]{1,24}", a.servers):
            fail("--servers is the game's id in Infinity's directory: 1 to 24 of a-z 0-9")
        manifest["servers"] = a.servers
    data = write(Path(a.zip), manifest, files, load_key(Path(a.key)) if a.key else None)
    print(f"patch: {a.zip} is {a.name} {a.version}, {len(data)} bytes, SHA-256 {hashlib.sha256(data).hexdigest()}")
    if not a.key:
        print("patch: it isn't signed, so it can't go on Infinity's list")


def sign(path: Path, key: Ed25519PrivateKey) -> None:
    with zipfile.ZipFile(path) as z:
        files = {n: z.read(n) for n in z.namelist()}
    if "patch.json" not in files or "patch.sig" in files:
        fail(f"{path} is {'signed already' if 'patch.sig' in files else 'no patch'}")
    data = pack(path, files, key)
    print(f"patch: {path} is signed by {fingerprint(public(key))}, {len(data)} bytes, SHA-256 {hashlib.sha256(data).hexdigest()}")


def show(path: Path) -> None:
    with zipfile.ZipFile(path) as z:
        files = {n: z.read(n) for n in z.namelist()}
    print(f"SHA-256 {hashlib.sha256(path.read_bytes()).hexdigest()}")
    print(files["patch.json"].decode(), end="")
    for name, data in files.items():
        print(f"{len(data):>10} {name}")
    if "patch.sig" in files:
        print(f"signed by {fingerprint(files['patch.sig'].decode().split()[0])}")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="what", required=True)
    sub.add_parser("key").add_argument("file")
    sub.add_parser("show").add_argument("zip")
    p = sub.add_parser("sign")
    p.add_argument("zip")
    p.add_argument("--key", required=True)
    p = sub.add_parser("make")
    p.add_argument("zip")
    for name in ("name", "version", "game-id"):
        p.add_argument(f"--{name}", required=True)
    p.add_argument("--game-version", action="append", required=True)
    p.add_argument("--file", action="append", required=True)
    p.add_argument("--login", action="store_true", help="the patch signs in as the player: the app gives it the login")
    p.add_argument("--servers", help="the player chooses among this game's servers in Infinity's directory, and the patch reads the choice from romfs/infinity/server.txt")
    p.add_argument("--key", help="sign it. Without one the app says that nobody signed it")
    a = ap.parse_args()
    if a.what == "key":
        path = Path(a.file)
        if path.exists():
            fail(f"{path} is there already")
        print(f"patch: players see this key as {fingerprint(public(new_key(path)))}")
    elif a.what == "sign":
        sign(Path(a.zip), load_key(Path(a.key)))
    elif a.what == "show":
        show(Path(a.zip))
    else:
        make(a)
    return 0


if __name__ == "__main__":
    sys.exit(main())
