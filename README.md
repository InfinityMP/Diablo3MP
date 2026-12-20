# Diablo3MP

Online play for Diablo III Recomp (the PC build of the Switch version, game 2.7.7): a mod that gives the game a working
network, and the server it signs in to. Part of [InfinityMP](https://github.com/InfinityMP) · Discord:
https://discord.gg/ZQqmRuD4MJ

> **In development, for local networks only.** Signing in, the season files, and hosting and joining public games work
> between two copies on one computer. Two computers, friends, invites and leaderboards are not tested or not there yet.
> The server does not check who players are, so it refuses addresses outside the local network.

## What is here

| Folder | What |
|---|---|
| `rust/demonware` | the online service: sign-in, encrypted lobby, public games, NAT check |
| `rust/server` | the server program |
| `rust/mod` | the mod: sockets, DNS, TLS, network state and account for the game |
| `rust/starter` | starts the game with the mod loaded; no game file is changed |

## Build

With [Rust](https://rustup.rs) on Windows x64:

    cd rust
    cargo test --release
    cargo build --release

The programs are in `rust/target/release`.

## Run a server

    diablo3mp-server <this computer's local address> [data folder]

The first start makes the server's certificate in the data folder (`diablo3mp-data`). Players need its `ca.pem`; the
other files there are the server's own, keep them private.

| Port | For |
|---|---|
| TCP 8460 | sign-in |
| TCP 8461 | lobby |
| UDP 8461 | NAT check, and introducing players to each other |

Games are hosted by the players themselves, over UDP 3074 (another port if it is taken).

## Play

Diablo III Recomp 1.10.1 must be installed and working. Keep `diablo3mp.exe` and `diablo3mp_mod.dll` together:

    diablo3mp <game folder> <server address> <ca.pem> <player name> [save folder]

Give a separate save folder while testing. The mod's log is `diablo3mp.log` in the save folder.

## License

Server: AGPL-3.0. Mod and starter: GPL-2.0-or-later. See [NOTICE.md](NOTICE.md).