# Notice

Diablo3MP, Copyright (C) 2026 anarqz and contributors.

- `rust/demonware/` and `rust/server/`: GNU AGPL-3.0 (`LICENSE`). `demonware` is a Rust port of the Diablo III parts of
  OpenPak's Demonware server, https://github.com/openpak/demonware (AGPL-3.0), from its commit e2a05ad, changed in 2026.
  The protocol was worked out by that project and its contributors.
- The server checks players with NobodyPlaysLonelyNow's `identity-token` crate (MIT),
  https://github.com/InfinityMP/NobodyPlaysLonelyNow
- `rust/demonware/src/flood.rs` follows the rule in NobodyPlaysLonelyNow's `rust/lobby/src/limits.rs` (AGPL-3.0-or-later
  with additional terms).
- `rust/mod/` and `rust/starter/`: GNU GPL-2.0-or-later (`rust/mod/LICENSE`). They are loaded into Diablo III Recomp
  (GPL-2.0) and contain no code of the two above.
- `rust/mod/src/graviola.rs`, the mod's TLS on Linux, is from Beholder's `crates/client/src/https/linux.rs`,
  https://github.com/InfinityMP/beholder, commit 4345d56, changed in 2026: MIT, Copyright (c) 2026 Alexandre, with the
  permission notice of Beholder's `LICENSE-MIT`, as in `infinity-sdk/LICENSE`. It uses graviola (ISC or MIT-0),
  https://github.com/ctz/graviola (`tools/licences/graviola-LICENSE`).
- `rust/starter/src/achievements.rs` reads the game's archives as Diablo III Recomp's
  `source/tools/textures/d3_cpk_read.py` does (GPL-2.0), https://github.com/anarqz/Diablo3Recomp: a Rust port.
- `nx/`: the patch for the Switch, GNU GPL-3.0-or-later (`nx/LICENSE`). It is built with `infinity-sdk/`, the Infinity SDK
  (MIT, `infinity-sdk/LICENSE`), whose Switch kit contains BearSSL 0.6, Copyright (c) 2016 Thomas Pornin,
  https://www.bearssl.org (MIT, `infinity-sdk/switch/src/bearssl/LICENSE.txt`).
- Third-party Rust crates are under their own licenses; see `rust/Cargo.lock`.

Diablo is a trademark of Blizzard Entertainment, Inc. This project is not affiliated with Blizzard Entertainment,
Activision, Demonware or Nintendo, and contains none of their files. You need your own copy of the game.