// SPDX-License-Identifier: GPL-3.0-or-later
#pragma once
#include "infinity_switch.h"

// The account token that the game signs in with, as the PC mod's account.rs makes it. Its own signature is empty: what counts is
// the pass inside, which the server checks. The game chooses its production servers by the issuer.
static u32 game_token(const Pass *pass, char *out, u32 room) {
    static const char head[] = "{\"alg\":\"RS256\",\"kid\":\"diablo3mp\",\"typ\":\"JWT\"}";
    static const u8 no_signature[256];
    char made[24];
    if (!json_value(pass->claims, "iat", made, sizeof made)) return 0;
    Text t = text_in(pass->work, pass->work_size);
    add(&t, "{\"iss\":\"https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com\",\"sub\":\"");
    add_number(&t, account_number(pass->uid), 16, 16);
    add(&t, "\",\"aud\":\"01001b300b9be000\",\"iat\":"), add(&t, made), add(&t, ",\"exp\":"), add_number(&t, number_of(made) + 3 * 3600, 10, 1);
    add(&t, ",\"typ\":\"id_token\",\"d3mp_identity\":\""), add(&t, pass->text), add(&t, "\",\"d3mp_guest\":0}");
    Text o = text_in(out, room);
    add_base64(&o, (const u8 *)head, sizeof head - 1), add_char(&o, '.');
    add_base64(&o, (const u8 *)pass->work, t.size), add_char(&o, '.');
    add_base64(&o, no_signature, sizeof no_signature);
    return t.full || o.full ? 0 : o.size;
}