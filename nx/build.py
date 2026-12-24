#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Test the patch for the Switch and build it: rust/target/nx/nx-patch.zip.

    python nx/build.py [--authority <ca.pem>] [--key <key file>] [--no-tests] [--main <main.bin> --sdk <sdk.bin>]

Needs Python 3.11 with the `cryptography` package, and LLVM (clang, ld.lld, llvm-ar) that can build for ARM64: the one inside Visual
Studio will do. The tests run on Windows only.

What is built is in nx.json, and its version is the repository's VERSION. --authority is the game server's certificate authority, for a
game whose server has one of its own. --key signs the zip (nx/tools/make_patch.py); `make_patch.py sign` does it later.
--main and --sdk are two modules of your own copy of the game: with them the build also checks that the game will use the patch as
planned. Nothing of the game is ever put into the patch.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

NX = Path(__file__).resolve().parent
REPO = NX.parent
OUT = REPO / "rust" / "target" / "nx"
sys.path.insert(0, str(NX / "tools"))
os.environ["INF_OUT"] = str(OUT / "module")
import make_patch  # noqa: E402

README = """{name} {version} for the Nintendo Switch.

The Infinity app installs this zip, from Infinity's list or by its link. Don't unpack it onto the card yourself.
It holds one code module for the game's version {versions}, and nothing of the game.

Source code: https://github.com/{repo}/tree/v{version}/nx
"""


def run(*command: object) -> None:
    if subprocess.run([sys.executable, *map(str, command)]).returncode:
        sys.exit("nx: failed")


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("authority", "key", "main", "sdk"):
        ap.add_argument(f"--{name}")
    ap.add_argument("--no-tests", action="store_true")
    a = ap.parse_args()
    wanted, version = json.loads((NX / "nx.json").read_text(encoding="utf-8")), (REPO / "VERSION").read_text().strip()
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?", version):
        sys.exit(f"nx: VERSION is {version!r}")
    if bool(a.authority) != ("audience" in wanted):
        sys.exit("nx: this game " + ("needs --authority, its server's ca.pem" if "audience" in wanted else "takes no --authority: its server tells it"))
    OUT.mkdir(parents=True, exist_ok=True)

    if a.no_tests or os.name != "nt":
        print("nx: the tests are left out")
    else:
        run(NX / "tools" / "signin_test.py")
    game = wanted["game"]
    where = ["--live", "--audience", wanted["audience"], "--authority", a.authority] if a.authority else ["--server", wanted["server"]]
    own = ["--main", a.main, "--sdk", a.sdk] if a.main and a.sdk else []
    run(NX / "tools" / "build_module.py", "signin", "--game", game, "--identity", wanted["identity"], "--certificate-name", wanted["certificate_name"], *where, *own)

    manifest = {"infinity_patch": 1, "name": wanted["name"], "version": version, "game_id": wanted["game_id"], "game_versions": wanted["game_versions"], "login": True, "servers": game}
    licences = f"{(NX / 'LICENSE').read_text(encoding='utf-8').rstrip()}\n\n\n{'=' * 78}\nThe patch contains BearSSL (https://www.bearssl.org), under this licence:\n\n{(NX / 'module/bearssl/LICENSE.txt').read_text(encoding='utf-8')}"
    files = {"exefs/subsdk4": (OUT / "module" / game / "subsdk4").read_bytes(), "LICENSE.txt": licences.encode(),
             "README.txt": README.format(name=wanted["name"], version=version, versions=", ".join(wanted["game_versions"]), repo=wanted["repo"]).encode()}
    path = OUT / "nx-patch.zip"
    make_patch.write(path, manifest, files, make_patch.load_key(Path(a.key)) if a.key else None)
    make_patch.show(path)
    print(f"nx: {path}" + ("" if a.key else ", not signed yet"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
