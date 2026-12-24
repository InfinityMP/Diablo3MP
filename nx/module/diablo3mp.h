// SPDX-License-Identifier: GPL-3.0-or-later
// Diablo3MP: the game's version 2.7.7, DemonWare servers. See common.h.
// Same translation as the PC mod (Diablo3MP, rust/mod/src/names.rs and sockets.rs), and the same relay (relay.h).
#pragma once
#include "login.h"

#define GAME_VERSION "2.7.7"
#define GAME_TOKEN_ROOM 2048
#define GAME_WAITS_BY_EVENT 0
#define GAME_OLD_LOOKUP 1
#define GAME_MEMBERSHIP 1
#define GAME_SEAT 0
#define GAME_RELAY 1
#define GAME_FILES "data:/"  // what the game calls its own read-only files (it opens them at the start of nnMain)

// Where three of the game's own symbols lie in its image. tools/build_module.py checks them against the owner's own copy.
#define GAME_MAIN 0x480        // nnMain
#define GAME_MALLOC 0xb00      // malloc
#define GAME_THIRD 0xa37140
#define GAME_THIRD_NAME "_Znwm"
// The build id note: its header, then the id.
#define GAME_NOTE 0x10979a0
static const unsigned char game_note[] = {
    0x04, 0x00, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x47, 0x4e, 0x55, 0x00, 0x26, 0x07,
    0xa7, 0x4f, 0x5d, 0xf7, 0x75, 0x4c, 0xc0, 0x35, 0x7b, 0x5d, 0xf7, 0xe4, 0x96, 0x93, 0x13, 0x55, 0xd8, 0xca};

// To the game, the server has an address that exists only inside it (TEST-NET-2, never a real host). So it can't be taken for
// another player at the server's own address, which happens when somebody hosts a server at home.
#define SERVER_INSIDE 0xC6336401u  // 198.51.100.1
#define SIGN_IN_PORT 443   // the server has it on its first port
#define LOBBY_PORT 3074    // TCP and UDP, on the next one

enum { NAME_REFUSED, NAME_NUMERIC, NAME_SERVER };

// The account token that the game signs in with, as the PC mod's account.rs makes it. Its own signature is empty: what counts is
// the pass inside, which the server checks. The game chooses its production servers by the issuer.
static u32 game_token(const char *pass, const char *claims, const char *uid, char *work, u32 room, char *out, u32 cap) {
    static const char head[] = "{\"alg\":\"RS256\",\"kid\":\"diablo3mp\",\"typ\":\"JWT\"}";
    static const u8 no_signature[256];
    char made[24];
    if (!json_value(claims, "iat", made, sizeof made)) return 0;
    Text t = text_in(work, room);
    add(&t, "{\"iss\":\"https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com\",\"sub\":\"");
    add_number(&t, account_number(uid), 16, 16);
    add(&t, "\",\"aud\":\"01001b300b9be000\",\"iat\":"), add(&t, made), add(&t, ",\"exp\":"), add_number(&t, number_of(made) + 3 * 3600, 10, 1);
    add(&t, ",\"typ\":\"id_token\",\"d3mp_identity\":\""), add(&t, pass), add(&t, "\",\"d3mp_guest\":0}");
    Text o = text_in(out, cap);
    add_base64(&o, (const u8 *)head, sizeof head - 1), add_char(&o, '.');
    add_base64(&o, (const u8 *)work, t.size), add_char(&o, '.');
    add_base64(&o, no_signature, sizeof no_signature);
    return t.full || o.full ? 0 : o.size;
}

static int name_rule(const char *name) {
    static const char ending[] = ".demonware.net";
    const char *s = name;
    if (!*s) return NAME_REFUSED;
    while ((*s >= '0' && *s <= '9') || *s == '.') s++;
    if (!*s) return NAME_NUMERIC;
    for (s = name; *s; s++) {
        const char *rest = skip(s, ending);
        if (rest && !*rest) return s == name ? NAME_REFUSED : NAME_SERVER;
    }
    return NAME_REFUSED;
}

static u32 name_address(Endpoint server, int rule) {
    (void)server, (void)rule;
    return SERVER_INSIDE;
}

// TCP goes to the server only. Returns 0 when the connection must be refused.
static int tcp_out(Endpoint server, Endpoint *to) {
    if (to->ip != SERVER_INSIDE || (to->port != SIGN_IN_PORT && to->port != LOBBY_PORT)) return 0;
    to->port = (u16)(server.port + (to->port == LOBBY_PORT));
    to->ip = server.ip;
    return 1;
}

// UDP: the NAT check and the introductions go to the server. Everything else goes to other players and is left alone.
static int nat_out(Endpoint server, Endpoint *to) {
    if (to->ip != SERVER_INSIDE || to->port != LOBBY_PORT) return 0;
    *to = (Endpoint){server.ip, (u16)(server.port + 1)};
    return 1;
}

static int nat_in(Endpoint server, Endpoint *from, u8 *data, i64 size) {
    (void)data, (void)size;
    if (from->ip != server.ip || from->port != server.port + 1) return 0;
    *from = (Endpoint){SERVER_INSIDE, LOBBY_PORT};
    return 1;
}