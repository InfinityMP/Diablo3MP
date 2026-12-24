#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Predict which module answers each function the game imports, with and without our module.

    link_model.py <main> <sdk> <our module>

Follows the published reimplementation of the game's linker (github.com/Thog/oss-rtld, ISC licence):
modules are searched in load order, each through its own hash table, and the first defined, non-local
symbol wins. The retail linker may differ, so this is a prediction. Only the console can confirm it.
It also follows the SDK's own calls, to find a function of ours that would end up calling itself. Calls through
pointers can't be followed.
"""
from __future__ import annotations

import bisect
import struct
import sys
from pathlib import Path

import symbols

DT_PLTRELSZ, DT_PLTGOT, DT_HASH, DT_STRTAB, DT_SYMTAB = 2, 3, 4, 5, 6
DT_RELA, DT_RELASZ, DT_JMPREL = 7, 8, 23
R_ABS64, R_GLOB_DAT, R_JUMP_SLOT = 257, 1025, 1026
SHN_COMMON = 0xFFF2


def elf_hash(name: bytes) -> int:
    h = 0
    for c in name:
        h = ((h << 4) + c) & 0xFFFFFFFF
        g = h & 0xF0000000
        h = (h ^ (g >> 24)) & ~g & 0xFFFFFFFF
    return h


class Module:
    def __init__(self, label: str, path: str | Path) -> None:
        self.label = label
        self.image = symbols.flat_image(Path(path).read_bytes())
        self.tags = symbols.dynamic(self.image)
        self.buckets, self.chains = struct.unpack_from("<II", self.image, self.tags[DT_HASH])

    def word(self, index: int) -> int:
        return struct.unpack_from("<I", self.image, self.tags[DT_HASH] + 4 * index)[0]

    def symbol(self, index: int) -> tuple[bytes, int, int, int]:
        """name, info, visibility, section"""
        name, info, other, section = struct.unpack_from("<IBBH", self.image, self.tags[DT_SYMTAB] + 24 * index)
        start = self.tags[DT_STRTAB] + name
        return self.image[start:self.image.index(b"\0", start)], info, other & 3, section

    def find(self, name: bytes) -> int | None:
        """GetSymbolByName: the first match that is defined here."""
        i = self.word(2 + elf_hash(name) % self.buckets)
        while i:
            found, _info, _visibility, section = self.symbol(i)
            if section not in (0, SHN_COMMON) and found == name:
                return i
            i = self.word(2 + self.buckets + i)
        return None

    def references(self) -> set[int]:
        """Symbols that the linker must fill in."""
        out = set()
        for table, size in ((DT_RELA, DT_RELASZ), (DT_JMPREL, DT_PLTRELSZ)):
            if table in self.tags:
                for at in range(self.tags[table], self.tags[table] + self.tags.get(size, 0), 24):
                    info = struct.unpack_from("<Q", self.image, at + 8)[0]
                    if info & 0xFFFFFFFF in (R_ABS64, R_GLOB_DAT, R_JUMP_SLOT):
                        out.add(info >> 32)
        return out


def bind(user: Module, order: list[Module]) -> dict[str, str | None]:
    """For each name that `user` needs: the label of the module that answers it."""
    result: dict[str, str | None] = {}
    for index in user.references():
        name, _info, visibility, _section = user.symbol(index)
        answer = None
        for module in ([user] if visibility else order):
            found = module.find(name)
            # A local symbol does not count, and the search goes on in the next module.
            if found is not None and (visibility or module.symbol(found)[1] >> 4):
                answer = module.label
                break
        result[name.decode("ascii", "replace")] = answer
    return result


class Calls:
    """Which function calls which, inside one module. Code without a symbol counts as one block per gap."""

    def __init__(self, module: Module) -> None:
        image, tags = module.image, module.tags
        self.module = module
        self.functions = []
        for i in range(1, module.chains):
            _name, info, _visibility, section = module.symbol(i)
            if section and info & 15 == 2:
                self.functions.append(struct.unpack_from("<QQ", image, tags[DT_SYMTAB] + 24 * i + 8))
        self.functions.sort()
        self.starts = [f[0] for f in self.functions]
        slots = {}
        for at in range(tags[DT_JMPREL], tags[DT_JMPREL] + tags[DT_PLTRELSZ], 24):
            offset, info = struct.unpack_from("<QQ", image, at)
            slots[offset] = module.symbol(info >> 32)[0]
        end = min(tags[t] for t in (DT_HASH, DT_STRTAB, DT_SYMTAB)) // 4
        code = struct.unpack_from(f"<{end}I", image, 0)
        # An import is called through a stub: adrp x16, page; ldr x17, [x16, offset]; ...
        stubs = {}
        for i in range(end - 1):
            a, b = code[i], code[i + 1]
            if a & 0x9F00001F == 0x90000010 and b & 0xFFC003FF == 0xF9400211:
                page = (a >> 5 & 0x7FFFF) << 2 | a >> 29 & 3
                page -= page >> 20 << 21
                slot = (4 * i & ~0xFFF) + (page << 12) + ((b >> 10 & 0xFFF) << 3)
                if slot in slots:
                    stubs[4 * i] = slots[slot]
        self.edges: dict[tuple[int, bool], set[tuple[int, bool] | bytes]] = {}
        for i, word in enumerate(code):
            if word >> 26 in (0x05, 0x25):  # b, bl
                offset = (word & 0x3FFFFFF) - ((word >> 25 & 1) << 26)
                target = 4 * (i + offset)
                here, there = self.block(4 * i), stubs.get(target) or self.block(target)
                if there != here:
                    self.edges.setdefault(here, set()).add(there)

    def block(self, address: int) -> tuple[int, bool]:
        i = bisect.bisect_right(self.starts, address) - 1
        start, size = self.functions[i] if i >= 0 else (0, 0)
        return start, address < start + max(size, 4)

    def direct(self, name: bytes) -> set[bytes]:
        """What the function calls by name, itself."""
        found = self.module.find(name)
        address = struct.unpack_from("<Q", self.module.image, self.module.tags[DT_SYMTAB] + 24 * found + 8)[0]
        return {n for n in self.edges.get(self.block(address), ()) if isinstance(n, bytes)}

    def path(self, start: bytes, targets: set[bytes]) -> list[str] | None:
        """How a call to `start` could reach one of `targets` by name."""
        todo, seen = [(start, [start.decode()])], {start}
        while todo:
            name, steps = todo.pop()
            found = self.module.find(name)
            if found is None:
                continue
            address = struct.unpack_from("<Q", self.module.image, self.module.tags[DT_SYMTAB] + 24 * found + 8)[0]
            blocks, visited = [self.block(address)], {self.block(address)}
            while blocks:
                for after in self.edges.get(blocks.pop(), ()):
                    if isinstance(after, tuple):
                        if after not in visited:
                            visited.add(after)
                            blocks.append(after)
                    elif after in targets:
                        return steps + [after.decode()]
                    elif after not in seen:
                        seen.add(after)
                        todo.append((after, steps + [after.decode()]))
        return None


def side_effects(main: str | Path, sdk: str | Path, ours: str | Path) -> tuple[list[list[str]], list[list[str]], list[str]]:
    """(loops: SDK functions we call that lead back to us, surprises: functions the game calls that also do,
    strangers: what a C function that we replace calls in the SDK, and we neither call nor replace)
    A C name says nothing about its parameters, so a stranger is the sign that we took it for another function."""
    game, library, module = Module("main", main), Module("sdk", sdk), Module("ours", ours)
    calls = Calls(library)
    answers = {n.encode() for n, by in bind(game, [game, module, library]).items() if by == "ours"}
    exported = answers | {n.encode() for n, by in bind(library, [game, module, library]).items() if by == "ours"}
    loops = [calls.path(n.encode(), exported) for n in bind(module, [game, module, library])]
    others = [calls.path(n.encode(), exported) for n, by in bind(game, [game, module, library]).items() if by == "sdk"]
    needed = {n.encode() for n in bind(module, [game, module, library])}
    strangers = [f"{n.decode()} calls {called.decode()}" for n in sorted(answers) if not n.startswith(b"_Z")
                 for called in sorted(calls.direct(n) - needed - exported)]
    return [p for p in loops if p], [p for p in others if p], strangers


def compare(main: str | Path, sdk: str | Path, ours: str | Path) -> dict[str, dict]:
    """For the game and for the SDK: each name whose answer our module changes, as (before, after).
    For our module: which module answers each name it needs."""
    game, library, module = Module("main", main), Module("sdk", sdk), Module("ours", ours)
    if DT_PLTGOT in module.tags:
        raise ValueError("our module has a table that the linker would write to: check it before use")
    changes: dict[str, dict] = {"ours": bind(module, [game, module, library])}
    for user in (game, library):
        before, after = bind(user, [game, library]), bind(user, [game, module, library])
        changes[user.label] = {n: (before[n], after[n]) for n in before if before[n] != after[n]}
        print(f"link: {user.label} needs {len(before)} names, our module changes {len(changes[user.label])}")
    return changes


def main(argv: list[str]) -> int:
    if len(argv) != 4:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    for user, names in compare(*argv[1:]).items():
        for name, answer in sorted(names.items()):
            print(f"  {user}: {name}: " + (f"{answer[0]} -> {answer[1]}" if isinstance(answer, tuple) else str(answer)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
