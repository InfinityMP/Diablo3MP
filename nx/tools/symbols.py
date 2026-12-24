#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""List the dynamic symbols of a Switch module: names only, never code.

    symbols.py <image> [text to look for]

<image> is a flat, decompressed module (as the PC recomps extract it) or an uncompressed NSO,
such as the ones build_module.py writes.
"""
from __future__ import annotations

import struct
import sys
from pathlib import Path

DT_STRTAB, DT_SYMTAB, DT_STRSZ, DT_INIT = 5, 6, 10, 12


def flat_image(data: bytes) -> bytes:
    """The module as it lies in memory."""
    if data[:4] != b"NSO0":
        return data
    if struct.unpack_from("<I", data, 0x0C)[0] & 7:
        raise ValueError("compressed NSO: not supported")
    out = bytearray()
    for at in (0x10, 0x20, 0x30):
        offset, address, size = struct.unpack_from("<III", data, at)
        out.extend(b"\0" * (address - len(out)))
        out.extend(data[offset:offset + size])
    return bytes(out)


def dynamic(image: bytes) -> dict[int, int]:
    mod = struct.unpack_from("<I", image, 4)[0]
    if image[mod:mod + 4] != b"MOD0":
        raise ValueError("no MOD0 header")
    at = mod + struct.unpack_from("<i", image, mod + 4)[0]
    tags: dict[int, int] = {}
    while True:
        tag, value = struct.unpack_from("<QQ", image, at)
        if tag == 0:
            return tags
        tags.setdefault(tag, value)
        at += 16


def symbols(path: str | Path) -> tuple[set[str], set[str]]:
    """(imported, defined) names."""
    image = flat_image(Path(path).read_bytes())
    tags = dynamic(image)
    names, table, size = tags[DT_STRTAB], tags[DT_SYMTAB], tags[DT_STRSZ]
    imported: set[str] = set()
    defined: set[str] = set()
    end = names if names > table else len(image)
    for at in range(table, end - 23, 24):
        name, _info, _other, section = struct.unpack_from("<IBBH", image, at)
        if name >= size:
            break
        if name:
            start = names + name
            text = image[start:image.index(b"\0", start)].decode("ascii", "replace")
            (defined if section else imported).add(text)
    return imported, defined


def main(argv: list[str]) -> int:
    if len(argv) not in (2, 3):
        print(__doc__.strip(), file=sys.stderr)
        return 2
    imported, defined = symbols(argv[1])
    want = argv[2] if len(argv) == 3 else ""
    print(f"{len(imported)} imported, {len(defined)} defined")
    for kind, names in (("imports", imported), ("defines", defined)):
        for name in sorted(n for n in names if want and want in n):
            print(f"{kind}  {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
