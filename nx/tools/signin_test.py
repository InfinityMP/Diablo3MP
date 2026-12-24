#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Run the sign-in module's code on this PC (64-bit Windows) against a made-up SDK, for each game: module/signin_test.c."""
from __future__ import annotations

import ctypes
import subprocess
import sys

import build_module


def test(llvm, game: str) -> bool:
    folder = build_module.OUT / game
    folder.mkdir(parents=True, exist_ok=True)
    out = folder / "signin_test.dll"
    if subprocess.run([str(llvm / "clang.exe"), "--target=x86_64-pc-windows-msvc", "-O1", "-std=c11", "-ffreestanding",
                       "-fno-stack-protector", "-mno-stack-arg-probe", "-nostdlib", "-shared", "-fuse-ld=lld", "-Wl,/noentry",
                       "-Wall", "-Wextra", "-Werror", f'-DINF_GAME="{game}.h"', f'-DINF_GAME_TEST="{game}_test.h"', *build_module.INCLUDES,
                       str(build_module.SOURCE / "signin_test.c"), "-o", str(out)]).returncode:
        return False
    failed = ctypes.c_int()
    run = ctypes.CDLL(str(out)).run_tests
    run.restype = ctypes.c_char_p
    text = run(ctypes.byref(failed)).decode()
    print(f"{game}: {text}" + (f"{failed.value} check(s) failed" if failed.value else "all checks passed"))
    return not failed.value


if __name__ == "__main__":
    tools = build_module.find_llvm(None)
    sys.exit(0 if all([test(tools, game) for game in build_module.GAMES]) else 1)