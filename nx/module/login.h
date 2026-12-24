// SPDX-License-Identifier: GPL-3.0-or-later
// The player's own login: what is read, sent and made. Pure logic, no SDK; signin.c does the reading and sending.
//
// The app leaves infinity/login.txt among the game's own files (app/source/install.c, inst_login):
//     v=1
//     name=<gamertag>
//     key=d.<8 hex>.<32 hex>
//     uid=<32 hex>
//     #end
// The key never goes anywhere but to the Identity Provider, which gives a pass for one server in return, good for minutes.
#pragma once
#include "common.h"

typedef struct { char name[33], key[44], uid[33]; } Login;

// ---- Text ----

typedef struct { char *at; u32 size, cap; _Bool full; } Text;  // always ends with a zero; what doesn't fit makes it `full`

static inline Text text_in(char *to, u32 cap) { to[0] = 0; return (Text){to, 0, cap, 0}; }
static inline void add_char(Text *t, char c) {
    if (t->size + 1 >= t->cap) { t->full = 1; return; }
    t->at[t->size++] = c, t->at[t->size] = 0;
}
static inline void add(Text *t, const char *s) { while (*s) add_char(t, *s++); }
static inline void add_number(Text *t, u64 value, u32 base, u32 digits) {
    char all[24];
    u32 n = 0;
    do all[n++] = "0123456789abcdef"[value % base], value /= base; while (value || n < digits);
    while (n) add_char(t, all[--n]);
}
static inline void add_base64(Text *t, const u8 *data, u32 size) {  // for web addresses, without "="
    static const char letters[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for (u32 i = 0; i < size; i += 3) {
        u32 left = size - i, v = (u32)data[i] << 16 | (left > 1 ? (u32)data[i + 1] << 8 : 0) | (left > 2 ? data[i + 2] : 0);
        for (u32 k = 0; k < (left > 2 ? 4 : left + 1); k++) add_char(t, letters[v >> (18 - 6 * k) & 63]);
    }
}
static inline int from_base64(char c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    return c == '-' ? 62 : c == '_' ? 63 : -1;
}
static inline _Bool is_hex(char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'); }

// ---- The file ----

// One line "<name><value>\n" into `out`; returns what follows it. 0: it isn't there or doesn't fit.
static inline const char *line_value(const char *s, const char *name, char *out, u32 cap) {
    Text t = text_in(out, cap);
    if (!(s = skip(s, name))) return 0;
    while (*s && *s != '\n') add_char(&t, *s++);
    return *s && !t.full ? s + 1 : 0;
}

// Whole and well formed, or nothing: a login that is cut or changed is no login.
static inline _Bool read_login(const char *s, Login *out) {
    Login l;
    if (!(s = skip(s, "v=1\n")) || !(s = line_value(s, "name=", l.name, sizeof l.name)) || !(s = line_value(s, "key=", l.key, sizeof l.key)) ||
        !(s = line_value(s, "uid=", l.uid, sizeof l.uid)) || !(s = skip(s, "#end\n")) || *s) return 0;
    // (letters that need no escape in JSON, which is all that a gamertag may have)
    for (s = l.name; *s; s++)
        if (!((*s >= 'a' && *s <= 'z') || (*s >= 'A' && *s <= 'Z') || (*s >= '0' && *s <= '9') || *s == '_' || *s == '-')) return 0;
    if (!l.name[0] || l.key[0] != 'd' || l.key[1] != '.') return 0;
    for (u32 i = 2; i < 43; i++) if (i == 10 ? l.key[i] != '.' : !is_hex(l.key[i])) return 0;
    for (u32 i = 0; i < 32; i++) if (!is_hex(l.uid[i])) return 0;
    *out = l;
    return 1;
}

// The number that a game knows its player by: 60 bits of Infinity's account id, the top one set, and room for the local players
// 2 to 4. Diablo3MP's server makes the same one (its auth.rs); DeluxeKartMP's only needs it to be stable and not zero.
static inline u64 account_number(const char *uid) {
    u64 n = 0;
    for (int i = 0; i < 16; i++) n = n << 4 | (u64)(uid[i] <= '9' ? uid[i] - '0' : uid[i] - 'a' + 10);
    return (n >> 4 | 1ull << 59) & ~7ull;
}

// ---- The servers' answers ----

// A text without escapes, or a whole number, from JSON that is one object. 0: not there, or too long.
static inline _Bool json_value(const char *json, const char *name, char *out, u32 cap) {
    for (const char *s = json; *s; s++) {
        const char *v;
        if (*s != '"' || !(v = skip(s + 1, name)) || *v++ != '"') continue;
        while (*v == ' ') v++;
        if (*v++ != ':') continue;
        while (*v == ' ') v++;
        _Bool quoted = *v == '"';
        Text t = text_in(out, cap);
        for (v += quoted; *v && (quoted ? *v != '"' : *v >= '0' && *v <= '9'); v++) {
            if (*v == '\\') return 0;
            add_char(&t, *v);
        }
        return t.size && !t.full && (!quoted || *v == '"');
    }
    return 0;
}

// What a pass says ("nplnid1.<claims>.<signature>"). The server checks it; the game only needs to read it.
static inline _Bool read_pass(const char *pass, char *claims, u32 cap) {
    Text t = text_in(claims, cap);
    u32 bits = 0, have = 0;
    if (!(pass = skip(pass, "nplnid1."))) return 0;
    for (; *pass && *pass != '.'; pass++) {
        int v = from_base64(*pass);
        if (v < 0) return 0;
        bits = bits << 6 | (u32)v, have += 6;
        if (have >= 8) have -= 8, add_char(&t, (char)(bits >> have & 255));
    }
    return *pass == '.' && t.size && !t.full;
}

static inline u64 number_of(const char *digits) {
    u64 n = 0;
    while (*digits >= '0' && *digits <= '9') n = n * 10 + (u64)(*digits++ - '0');
    return n;
}
