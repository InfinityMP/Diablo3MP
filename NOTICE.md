# Notice

Diablo3MP, Copyright (C) 2026 anarqz and contributors.

- `rust/demonware/` and `rust/server/`: GNU AGPL-3.0 (`LICENSE`). `demonware` is a Rust port of the Diablo III parts of
  OpenPak's Demonware server, https://github.com/openpak/demonware (AGPL-3.0), from its commit e2a05ad, changed in 2026.
  The protocol was worked out by that project and its contributors.
- The server checks players with the `identity-token` crate (AGPL-3.0-or-later with additional terms):
  Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow
- `rust/demonware/src/flood.rs` follows the rule in NobodyPlaysLonelyNow's `rust/lobby/src/limits.rs` (AGPL-3.0-or-later
  with additional terms).
- `rust/mod/` and `rust/starter/`: GNU GPL-2.0-or-later (`rust/mod/LICENSE`). They are loaded into Diablo III Recomp
  (GPL-2.0) and contain no code of the two above.
- `rust/starter/src/achievements.rs` reads the game's archives as Diablo III Recomp's
  `source/tools/textures/d3_cpk_read.py` does (GPL-2.0), https://github.com/InfinityMP/Diablo3Recomp: a Rust port.
- Third-party Rust crates are under their own licenses; see `rust/Cargo.lock`.

Diablo is a trademark of Blizzard Entertainment, Inc. This project is not affiliated with Blizzard Entertainment,
Activision, Demonware or Nintendo, and contains none of their files. You need your own copy of the game.