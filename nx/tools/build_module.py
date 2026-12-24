#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Build a test module into build/module/<probe or game>/subsdk4 and check it.

    build_module.py probe   [checks]
    build_module.py signin  --game <game> --identity <https://name> --server <https://name> --certificate-name <name>
                            [--log <ip:port>]  [checks]                                    a game with seats
    build_module.py signin  --game <game> --identity <https://name> (--live | --server <ip:port>) --certificate-name <name>
                            --authority <pem file> --audience <https://server> [--log <ip:port>]  [checks]          the others
    checks: --main <main.bin> --sdk <sdk.bin>
    games:  the headers beside module/common.h, such as deluxekartmp and diablo3mp

probe only shows a test name. signin plays as the player who signed in to the app. It holds no
login. The module asks --identity (the Identity Provider) and a game's seat server itself, over HTTPS (module/https.h, BearSSL);
the seat server also tells it where the game server is. A game without seats has its server built in: --audience is that one's
address in its tokens. With --live the module looks that name up; a test server at home is given by --server. --log sends lines to a
test PC; a release has none. INF_OUT in the environment is another folder for what is built.

Needs LLVM with ARM64 support. The one inside Visual Studio is found by itself; devkitPro is not needed.

--main and --sdk are the owner's own extracted game modules. With them, the build also checks that the
game asks for each replaced function by name and that the SDK is what answers it today. Only symbol
names are read. Nothing here installs anything.
"""
from __future__ import annotations

import argparse
import ipaddress
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import urllib.parse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import elf2nso  # noqa: E402
import link_model  # noqa: E402
import symbols  # noqa: E402
import web_roots  # noqa: E402

SOURCE = ROOT / "module"
OUT = Path(os.environ.get("INF_OUT") or ROOT / "build" / "module")
GAMES = tuple(sorted(p.name.removesuffix("_test.h") for p in SOURCE.glob("*_test.h")))
TARGET = ["--target=aarch64-none-elf", "-march=armv8-a"]
CFLAGS = ["-O2", "-std=c11", "-fPIC", "-ffreestanding", "-fno-stack-protector", "-fno-plt", "-mno-outline-atomics",
          "-funwind-tables", "-fvisibility=hidden", "-ffixed-x18", "-nostdlib", "-Wall", "-Wextra", "-Werror"]
BEARSSL = SOURCE / "bearssl"
# No randomness and no clock of its own: https.h gives it the console's. Nothing that only an Intel processor has.
BEARSSL_FLAGS = [*(f"-DBR_{n}=0" for n in ("USE_URANDOM", "USE_WIN32_RAND", "USE_UNIX_TIME", "USE_WIN32_TIME", "RDRAND", "AES_X86NI", "SSE2")),
                 "-O2", "-std=c99", "-ffreestanding", "-fno-stack-protector", "-I", str(SOURCE / "libc"), "-I", str(BEARSSL / "inc"), "-I", str(BEARSSL / "src")]
INCLUDES = ["-I", str(SOURCE), "-I", str(SOURCE / "libc"), "-I", str(BEARSSL / "inc")]
LDFLAGS = ["-shared", "-z", "now", "-z", "noexecstack", "--hash-style=sysv", "--eh-frame-hdr", "-e", "__module_start"]


def fail(text: str) -> None:
    sys.exit(f"build: {text}")


def find_llvm(given: str | None) -> Path:
    exe = "clang.exe" if os.name == "nt" else "clang"
    places = [Path(given)] if given else []
    for base in (os.environ.get("ProgramFiles"), os.environ.get("ProgramFiles(x86)")):
        if base and not given:
            places += [Path(base) / "LLVM" / "bin",
                       *sorted(Path(base).glob("Microsoft Visual Studio/*/*/VC/Tools/Llvm/x64/bin"), reverse=True)]
    if not given and (found := shutil.which("clang")):
        places.append(Path(found).parent)
    for place in places:
        if (place / exe).is_file() and (place / exe.replace("clang", "ld.lld")).is_file():
            return place
    fail("clang and ld.lld not found (pass --llvm <folder>)")


def address(text: str) -> tuple[int, int]:
    host, _, port = text.rpartition(":")
    try:
        ip, number = ipaddress.IPv4Address(host), int(port)
    except ValueError:
        fail(f"{text!r} is not <ip>:<port>")
    if not any(ip in ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        fail(f"{ip} is not a home network address")
    if not 1 <= number <= 65532:
        fail(f"port {number} is out of range")
    return int(ip), number


def bearssl(llvm: Path, target: list[str], out: Path) -> Path:
    """BearSSL as a library for one kind of processor. Built once; again when a source or the flags change."""
    out.mkdir(parents=True, exist_ok=True)
    library, stamp, sources = out / "libbearssl.a", out / "flags.txt", sorted(BEARSSL.glob("src/**/*.c"))
    flags = [*target, *BEARSSL_FLAGS]
    newest = max(p.stat().st_mtime for p in BEARSSL.rglob("*.[ch]"))
    if library.is_file() and library.stat().st_mtime > newest and stamp.is_file() and stamp.read_text() == "\n".join(flags):
        return library

    def one(source: Path) -> Path:
        made = out / f"{source.stem}.o"
        r = subprocess.run([str(llvm / "clang"), *flags, "-c", str(source), "-o", str(made)], capture_output=True, text=True)
        if r.returncode:
            fail(f"BearSSL's {source.name}: {r.stderr[:1500]}")
        return made

    if len({p.stem for p in sources}) != len(sources):
        fail("two of BearSSL's files have the same name")
    with ThreadPoolExecutor(8) as pool:
        objects = list(pool.map(one, sources))
    library.unlink(missing_ok=True)
    listed = out / "objects.txt"
    listed.write_text("\n".join(f'"{p.as_posix()}"' for p in objects))
    if subprocess.run([str(llvm / "llvm-ar"), "rcs", str(library), f"@{listed}"]).returncode:
        fail("BearSSL's library can't be made")
    for made in (*objects, listed):
        made.unlink()
    stamp.write_text("\n".join(flags))
    return library


def web_server(text: str, what: str) -> dict[str, object]:
    """An https:// address, and where it leads today: what the module falls back on when no name server answers it."""
    url = urllib.parse.urlsplit(text)
    if not re.fullmatch(r"https://[a-z0-9-]+(\.[a-z0-9-]+)+(:\d+)?", text):
        fail(f"--{what} is https://<name>[:<port>]")
    try:
        ip = ipaddress.IPv4Address(socket.getaddrinfo(url.hostname, None, socket.AF_INET)[0][4][0])
    except OSError as e:
        fail(f"{url.hostname} can't be found: {e}")
    if not ip.is_global:
        fail(f"{url.hostname} is at {ip} for this PC, which is not on the internet")
    return {"NAME": json.dumps(url.hostname), "PORT": url.port or 443, "IP": f"{int(ip):#x}u"}


def write_config(a: argparse.Namespace, out: Path) -> None:
    text = (SOURCE / f"{a.game}.h").read_text(encoding="utf-8")
    seats = "#define GAME_SEAT 1" in text
    needed = ("identity", "certificate_name") + (("server",) if seats or not a.live else ()) + (() if seats else ("authority", "audience"))
    for name in needed:
        if not getattr(a, name):
            fail(f"signin needs --{name.replace('_', '-')} for this game")
    if seats and (a.authority or a.audience or a.live):
        fail("this game's seat server tells the module its --authority and address: leave --authority, --audience and --live out")
    if a.live and a.server:
        fail("--live means the server that --audience names: leave --server out")
    log_ip, log_port = address(a.log) if a.log else (0, 0)
    values = {"GAME": json.dumps(f"{a.game}.h"), "LOG_IP": f"{log_ip:#x}u", "LOG_PORT": log_port, "CERTIFICATE_NAME": json.dumps(a.certificate_name),
              "AUDIENCE": json.dumps(a.server if seats else a.audience)}
    values |= {f"IDENTITY_{k}": v for k, v in web_server(a.identity, "identity").items()}
    if seats:
        values |= {f"SEATS_{k}": v for k, v in web_server(a.server, "server").items()}
    else:
        authority = Path(a.authority).read_text(encoding="ascii").strip() + "\n"
        if "BEGIN CERTIFICATE" not in authority or "PRIVATE KEY" in authority:
            fail("the authority must be a PEM certificate, without a private key")
        if not re.fullmatch(r"https?://[a-z0-9.-]+(:\d+)?", a.audience):
            fail("the audience is https://<host>[:<port>]")
        if a.live:
            values |= {f"SERVER_{k}": v for k, v in web_server(a.audience, "audience").items()}
        else:
            ip, port = address(a.server)
            values |= {"SERVER_NAME": 0, "SERVER_IP": f"{ip:#x}u", "SERVER_PORT": port}
        values["AUTHORITY"] = json.dumps(authority)
    (out / "inf_config.h").write_text("".join(f"#define INF_{k} {v}\n" for k, v in values.items()), encoding="ascii")
    (out / "inf_roots.h").write_text(web_roots.as_c(web_roots.ROOTS.read_bytes()), encoding="ascii")


def check_game(name: str, main: str) -> set[str]:
    """The game's header against the owner's copy of the game. Returns the names that the game itself must answer."""
    header = f"{name}.h"
    text, game = (SOURCE / header).read_text(encoding="utf-8"), link_model.Module("main", main)
    value = {k: int(v, 16) for k, v in re.findall(r"#define (GAME_\w+) (0x[0-9a-f]+)", text)}
    places = {"nnMain": "GAME_MAIN", "malloc": "GAME_MALLOC", re.search(r'GAME_THIRD_NAME "(\w+)"', text)[1]: "GAME_THIRD"}
    for name, key in places.items():
        found = game.find(name.encode())
        at = game.tags[symbols.DT_SYMTAB] + 24 * (found or 0) + 8
        if found is None or int.from_bytes(game.image[at:at + 8], "little") != value[key]:
            fail(f"{name} is not where {header} says: this is another build of the game")
    note = bytes(int(b, 16) for b in re.findall(r"0x[0-9a-f]{2}\b", text.split("game_note[] =")[1].split(";")[0]))
    if len(note) < 32 or game.image[value["GAME_NOTE"]:value["GAME_NOTE"] + len(note)] != note:
        fail(f"the game's build id is not the one in {header}")
    print(f"check: {header} matches this copy of the game")
    return set(places)


def write_map(llvm: Path, source: Path, out: Path) -> Path:
    """The linker's list of what the module replaces: the functions that the source marks with EXPORT, for this game."""
    r = subprocess.run([str(llvm / "clang"), *TARGET, "-ffreestanding", "-E", "-P", "-I", str(out), *INCLUDES, str(source)], capture_output=True, text=True)
    names = re.findall(r'visibility\("default"\), used\)\)[^;{]*?__asm__\("(\w+)"\)', r.stdout)
    if r.returncode or not names:
        fail(f"no exported functions found in {source.name}: {r.stderr}")
    path = out / "exports.map"
    path.write_text("{\n    global:\n" + "".join(f"        {n};\n" for n in names) + "    local:\n        *;\n};\n", encoding="ascii")
    return path


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("module", choices=("probe", "signin"))
    ap.add_argument("--game", choices=GAMES)
    for name in ("identity", "server", "certificate-name", "authority", "audience", "log"):
        ap.add_argument(f"--{name}")
    ap.add_argument("--live", action="store_true", help="the server is the one on the internet that --audience names")
    ap.add_argument("--llvm")
    ap.add_argument("--main")
    ap.add_argument("--sdk")
    a = ap.parse_args()
    if bool(a.main) != bool(a.sdk):
        fail("--main and --sdk go together")

    if a.module == "signin" and not a.game:
        fail("signin needs --game")
    out = OUT / (a.game if a.module == "signin" else "probe")
    out.mkdir(parents=True, exist_ok=True)
    llvm = find_llvm(a.llvm)

    def run(tool: str, *cmd: str) -> None:
        if subprocess.run([str(llvm / tool), *cmd]).returncode:
            fail(f"failed: {' '.join(cmd)}")

    if a.module == "signin":
        write_config(a, out)
    source = SOURCE / f"{a.module}.c"
    exports = write_map(llvm, source, out)
    start, body, elf = out / "start.o", out / "body.o", out / "module.elf"
    run("clang", *TARGET, "-c", str(SOURCE / "start.s"), "-o", str(start))
    run("clang", *TARGET, *CFLAGS, "-I", str(out), *INCLUDES, "-c", str(source), "-o", str(body))
    web = [str(bearssl(llvm, [*TARGET, "-fPIC", "-fvisibility=hidden", "-mno-outline-atomics", "-ffixed-x18"], OUT / "bearssl" / "switch"))] if a.module == "signin" else []
    run("ld.lld", *LDFLAGS, "-T", str(SOURCE / "module.ld"), "--version-script", str(exports),
        str(start), str(body), *web, "-o", str(elf))
    module = out / "subsdk4"
    module.write_bytes(elf2nso.build_nso(elf.read_bytes()))

    imported, defined = symbols.symbols(module)
    # Our own private functions are listed too; only the exported ones can answer the game.
    ours = link_model.Module("ours", module)
    replaced = {n for n in defined if ours.symbol(ours.find(n.encode()))[1] >> 4}
    if a.module == "probe" and imported:
        fail(f"the probe must import nothing, but asks for {sorted(imported)}")
    if not replaced or any(not n.startswith(("_ZN2nn", "nn")) for n in replaced):
        fail(f"exports are wrong: {sorted(replaced)}")
    if symbols.DT_INIT not in symbols.dynamic(symbols.flat_image(module.read_bytes())):
        fail("no start function in the linking table")
    print(f"build: {module} ({module.stat().st_size} bytes), replaces {len(replaced)} function(s), "
          f"imports {len(imported)}")

    if a.main:
        from_game = check_game(a.game, a.main) if a.module == "signin" else set()
        changes = link_model.compare(a.main, a.sdk, module)
        if changes["main"] != {name: ("sdk", "ours") for name in replaced}:
            fail(f"the game would bind differently than planned: {changes['main']}")
        loops, surprises, strangers = link_model.side_effects(a.main, a.sdk, module)
        if loops:
            fail("these SDK functions lead back to our own: " + "; ".join(" -> ".join(p) for p in loops))
        if strangers:
            fail("we replace a function by something else than it is: " + "; ".join(strangers))
        if surprises:
            fail("the game would also reach us by accident: " + "; ".join(" -> ".join(p) for p in surprises))
        if changes["ours"] != {name: "main" if name in from_game else "sdk" for name in imported}:
            fail(f"our module would not reach what it needs: {changes['ours']}")
        print(f"check: predicted: the game gets all {len(replaced)} from us, we get {len(imported) - len(from_game)} from "
              f"the SDK and {len(from_game)} from the game, and no SDK function leads back to us")
    return 0


if __name__ == "__main__":
    sys.exit(main())
