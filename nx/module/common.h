// SPDX-License-Identifier: GPL-3.0-or-later
// What every game's rules are written with. Pure logic: no SDK, no system calls.
//
// signin.c is the same for every game. A game is one header beside it (deluxekartmp.h, diablo3mp.h), which says:
//   GAME_VERSION, GAME_NOTE, game_note, GAME_MAIN, GAME_MALLOC, GAME_THIRD, GAME_THIRD_NAME   the one build it is for (D9)
//   GAME_TOKEN_ROOM                                         the game's buffer for the login token
//   GAME_WAITS_BY_EVENT, GAME_OLD_LOOKUP, GAME_MEMBERSHIP   which more SDK functions it calls (0 or 1)
//   GAME_FILES                                              the game's name for its own files, where the login is (login.h)
//   GAME_SEAT                                               1: its server gives a ticket for a seat, which must be kept.
//                                                           0: it takes the Identity Provider's pass, wrapped by game_token
//   GAME_RELAY                                              1: its players may need the server between them (relay.h)
//   name_rule, name_address                                 the server names it may look up, and what they lead to
//   tcp_out, nat_out, nat_in                                where its connections and packets really go
#pragma once

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef long long i64;

typedef struct { u32 ip; u16 port; } Endpoint;  // host byte order

static const char *skip(const char *s, const char *prefix) {
    while (*prefix) if (*s++ != *prefix++) return 0;
    return s;
}