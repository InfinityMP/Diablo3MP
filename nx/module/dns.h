// SPDX-License-Identifier: GPL-3.0-or-later
// Finding the address of a server by its name, without the console's own name server: that one stays set to an address that
// doesn't exist, which keeps the console away from Nintendo. Pure logic in plain C, for the games' module (signin.c) and the
// app (app/source/sys_nx.c); they do the sending.
//
// Who answers doesn't have to be trusted: the server at that address must still show Infinity's certificate.
#pragma once

#define DNS_ROOM 1232  // the largest answer that is read
#define DNS_PORT 53

// Asked all at once, together with the player's router; the first good answer counts. Many home routers let no name lookup out on
// the usual port, so two of them are asked on another one that they offer.
static const struct { unsigned ip; unsigned short port; } dns_public[] = {
    {0x01010101u, 53}, {0x08080808u, 53}, {0x09090909u, 9953}, {0xD043DEDEu, 5353}};
#define DNS_PUBLIC (sizeof dns_public / sizeof *dns_public)

// The question for the IPv4 address of `name`. Returns its size, 0 for something that is no name.
static inline unsigned dns_question(const char *name, unsigned id, unsigned char *out, unsigned room) {
    unsigned at = 12, start = 12, length = 0;
    while (name[length]) length++;
    if (!length || length > 253 || room < length + 18) return 0;
    for (unsigned i = 0; i < 12; i++) out[i] = 0;
    out[0] = (unsigned char)(id >> 8), out[1] = (unsigned char)id, out[2] = 1, out[5] = 1;  // please look further; one question
    for (unsigned i = 0; i <= length; i++) {
        const char c = name[i];
        if (c && c != '.') { out[++at] = (unsigned char)c; continue; }
        if (at == start || at - start > 63) return 0;
        out[start] = (unsigned char)(at - start), start = ++at;
    }
    out[at] = 0, out[at + 1] = 0, out[at + 2] = 1, out[at + 3] = 0, out[at + 4] = 1;  // the end; an address; the internet
    return at + 5;
}

static inline unsigned dns_skip_name(const unsigned char *a, unsigned size, unsigned at) {  // 0: broken
    while (at < size) {
        if (!a[at]) return at + 1;
        if (a[at] >= 0xC0) return at + 2;
        if (a[at] > 63) return 0;
        at += a[at] + 1u;
    }
    return 0;
}

static inline int dns_public_address(unsigned ip) {  // not this home's, this console's or nobody's
    const unsigned a = ip >> 24, b = ip >> 16 & 255;
    return a && a != 10 && a != 127 && a < 224 && !(a == 172 && b >= 16 && b < 32) && !(a == 192 && b == 168) && !(a == 169 && b == 254) &&
           !(a == 100 && b >= 64 && b < 128);
}

// The first public address in the answer to `question`, 0 without one. An answer to anything else is no answer.
static inline unsigned dns_address(const unsigned char *question, unsigned asked, const unsigned char *a, unsigned size) {
    if (asked < 17 || size < asked || a[0] != question[0] || a[1] != question[1] || !(a[2] & 0x80) || a[3] & 15 || a[4] || a[5] != 1) return 0;
    for (unsigned i = 12; i < asked; i++) {
        const unsigned char x = a[i], y = question[i];
        if (x != y && !((x | 32) == (y | 32) && (y | 32) >= 'a' && (y | 32) <= 'z')) return 0;
    }
    unsigned at = asked;
    for (unsigned left = (unsigned)a[6] << 8 | a[7]; left; left--) {
        at = dns_skip_name(a, size, at);
        if (!at || at + 10 > size) return 0;
        const unsigned kind = (unsigned)a[at] << 8 | a[at + 1], length = (unsigned)a[at + 8] << 8 | a[at + 9];
        if (at + 10 + length > size) return 0;
        const unsigned char *v = a + at + 10;
        const unsigned ip = kind == 1 && length == 4 ? (unsigned)v[0] << 24 | (unsigned)v[1] << 16 | (unsigned)v[2] << 8 | v[3] : 0;
        if (ip && dns_public_address(ip)) return ip;
        at += 10 + length;
    }
    return 0;
}
