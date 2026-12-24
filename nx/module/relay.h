// SPDX-License-Identifier: GPL-3.0-or-later
// When two players' routers don't let them reach each other, their packets go through the server. The same rules as the PC mod's
// (Diablo3MP, rust/mod/src/relay.rs), so the two understand each other, and the format of its server (rust/demonware/src/nat.rs):
//   "D3R1", the other player's address (4 bytes and the port, low byte first), the packet
// The server sends it on with the sender's address in its place. Every player is first tried directly.
// Pure logic, like common.h: signin.c has the sockets, the clock and the lock.
#pragma once
#include "common.h"

enum {
    RELAY_HEAD = 10,
    RELAY_LARGEST = 1500,  // the server passes on nothing larger
    RELAY_WAIT = 3000,     // milliseconds without an answer, then through the server
    RELAY_FORGET = 30000,  // not a word either way: the next packet begins anew, directly. (We don't see the game close a socket)
    RELAY_KEEP = 15000,    // how often the server hears from a socket, so that the player's router keeps the way back open
};

typedef struct { i64 first, last; Endpoint who; int fd; _Bool used, heard, relayed; } RelayPeer;
static RelayPeer relay_peers[64];

static RelayPeer *relay_peer(int fd, Endpoint who, i64 now) {
    RelayPeer *place = relay_peers;
    for (u32 i = 0; i < sizeof relay_peers / sizeof *relay_peers; i++) {
        RelayPeer *p = &relay_peers[i];
        if (p->used && p->fd == fd && p->who.ip == who.ip && p->who.port == who.port) {
            if (now - p->last < RELAY_FORGET) return p->last = now, p;
            place = p;
            break;
        }
        if (place->used && (!p->used || p->last < place->last)) place = p;  // a free one, or the one that was silent the longest
    }
    *place = (RelayPeer){now, now, who, fd, 1, 0, 0};
    return place;
}

// Whether a packet to this player goes through the server. 2: from now on.
static int relay_through(int fd, Endpoint to, i64 now) {
    if (to.ip >> 28 >= 14) return 0;  // to a whole network, such as the search for a router: not a player
    RelayPeer *p = relay_peer(fd, to, now);
    if (p->relayed) return 1;
    p->relayed = !p->heard && now - p->first >= RELAY_WAIT;
    return p->relayed ? 2 : 0;
}

// A packet came from this player, directly or through the server. Returns whether that changes our own way to them.
static _Bool relay_heard(int fd, Endpoint from, _Bool relayed, i64 now) {
    RelayPeer *p = relay_peer(fd, from, now);
    const _Bool changes = relayed && !p->relayed;
    p->relayed |= relayed, p->heard |= !relayed;
    return changes;
}

static void relay_head(u8 out[RELAY_HEAD], Endpoint to) {
    const u8 head[RELAY_HEAD] = {'D', '3', 'R', '1', (u8)(to.ip >> 24), (u8)(to.ip >> 16), (u8)(to.ip >> 8), (u8)to.ip, (u8)to.port, (u8)(to.port >> 8)};
    for (int i = 0; i < RELAY_HEAD; i++) out[i] = head[i];
}

// Who a packet from the server is from. 0: it is the server's own.
static _Bool relay_from(const u8 *b, i64 size, Endpoint *who) {
    if (size <= RELAY_HEAD || b[0] != 'D' || b[1] != '3' || b[2] != 'R' || b[3] != '1') return 0;
    *who = (Endpoint){(u32)b[4] << 24 | (u32)b[5] << 16 | (u32)b[6] << 8 | b[7], (u16)(b[8] | b[9] << 8)};
    return who->port != 0;
}

// The sockets that talk to the server. Whether it is time to let it hear from this one again.
static struct { i64 next; int fd; _Bool used; } relay_talks[4];
static void relay_talked(int fd, i64 now) {
    u32 place = 0;
    for (u32 i = 0; i < sizeof relay_talks / sizeof *relay_talks; i++) {
        if (relay_talks[i].used && relay_talks[i].fd == fd) { place = i; break; }
        if (relay_talks[place].used && (!relay_talks[i].used || relay_talks[i].next < relay_talks[place].next)) place = i;
    }
    relay_talks[place].next = now + RELAY_KEEP, relay_talks[place].fd = fd, relay_talks[place].used = 1;
}
static _Bool relay_silent(int fd, i64 now) {
    for (u32 i = 0; i < sizeof relay_talks / sizeof *relay_talks; i++)
        if (relay_talks[i].used && relay_talks[i].fd == fd && now >= relay_talks[i].next) return relay_talks[i].next = now + RELAY_KEEP, 1;
    return 0;
}
