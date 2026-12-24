# Diablo3MP for the Switch

The patch that lets the game on a Nintendo Switch play on Diablo3MP servers, together with the players on a PC. The
Infinity app for the Switch installs it, signs the player in and lets them choose a server.

You need your own copy of the game, version 2.7.7.92380, on a console that runs homebrew. There is nothing of the game in
this folder, and nothing here removes a game's copy protection.

## How it works

The patch is one code module that the game loads beside its own (`exefs/subsdk4`). It has functions under the same names as
a few of the system's, so the game calls these instead:

| What the game does | What the patch does |
|---|---|
| looks up its online servers | gives it the address of the Diablo3MP server. Every other name is refused, so the game reaches nobody else |
| connects, and checks the server's certificate | uses the Diablo3MP server's certificate authority, for this game alone |
| asks for the player's online account | signs in to Infinity as the player who signed in to the app, and gives the game that pass and gamertag |
| sends packets to another player | sends them through the server when the two can't reach each other |

It never writes to the console's memory or to the game's files, and changes nothing for other games. In any other version of
the game it stays offline.

The app leaves two small files for it: `romfs/infinity/login.txt`, a key that is good for playing only, and
`romfs/infinity/server.txt`, the server that the player chose. Without the second one it uses the server in `nx.json`.

## Build

Python 3.11 with `pip install cryptography`, and LLVM with `clang` and `ld.lld` (the one inside Visual Studio will do):

    python nx/build.py --authority <the server's ca.pem>

It runs the tests (on Windows) and makes `rust/target/nx/nx-patch.zip`, with the version from `VERSION`. To put a build of your own on
a console, sign it with a key of your own:

    python nx/tools/make_patch.py key my.key
    python nx/tools/make_patch.py sign rust/target/nx/nx-patch.zip --key my.key

Keep that key out of any repository. The app takes updates of a patch only from the key that signed the first one.

## Licence

The patch is under the GNU GPL-3.0-or-later (`nx/LICENSE`), and the scripts under what each says at its top. `module/start.s`,
`module/module.ld` and `tools/elf2nso.py` come from https://github.com/daurosk/oot-remake-multiplayer (GPL-3.0-or-later).
`module/bearssl` is BearSSL 0.6 by Thomas Pornin (MIT).

The files under `nx/module` and `nx/tools` are the same in every mod that has this patch, except for the game's own two headers.
