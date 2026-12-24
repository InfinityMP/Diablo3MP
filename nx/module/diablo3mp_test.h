// SPDX-License-Identifier: GPL-3.0-or-later
// Diablo3MP's part of signin_test.c.
#define A_NAME "crimson-switch-auth3.prod.demonware.net"
#define SERVER_SEEN SERVER_INSIDE

static void names(void) {
    static const char *const to_server[] = {A_NAME, "crimson-switch-lobby.prod.demonware.net", "stun.us.demonware.net", "stun.au.demonware.net"};
    static const char *const refused[] = {"", ".demonware.net", "demonware.net", "stun.us.demonware.net.example.com", "xdemonware.net",
                                          "n.app.nintendo.net", "api-lp1.znc.srv.nintendo.net", "example.com"};
    void *out;
    for (u32 i = 0; i < sizeof to_server / sizeof *to_server; i++) {
        CHECK(!inf_address_info(to_server[i], 0, 0, &out) && same(asked_name, "198.51.100.1"));
        copy_name("");
        CHECK(inf_host_by_name_with(to_server[i], 0, 0) && same(asked_name, "198.51.100.1"));
        copy_name("");
        CHECK(inf_host_by_name(to_server[i]) && same(asked_name, "198.51.100.1"));
    }
    CHECK(!inf_address_info("10.0.0.7", 0, 0, &out) && same(asked_name, "10.0.0.7"));
    copy_name("untouched");
    for (u32 i = 0; i < sizeof refused / sizeof *refused; i++) {
        out = &out;
        CHECK(inf_address_info(refused[i], 0, 0, &out) == 4 && !out);
        CHECK(!inf_host_by_name_with(refused[i], 0, 0) && !inf_host_by_name(refused[i]));
    }
    CHECK(same(asked_name, "untouched"));  // no refused name reached the system
    CHECK(!inf_address_info(0, "80", 0, &out) && !inf_host_by_name(0));
    CHECK(!inf_membership(0));
}

static void sockets(void) {
    CHECK(!try_connect(1, SERVER_INSIDE, 443) && reached.ip == INF_SERVER_IP && reached.port == INF_SERVER_PORT);
    CHECK(!try_connect(1, SERVER_INSIDE, 3074) && reached.ip == INF_SERVER_IP && reached.port == INF_SERVER_PORT + 1);
    int before = connect_calls;
    last_error = 0;
    CHECK(try_connect(1, 0x08080808, 443) == -1 && last_error == 111);
    CHECK(try_connect(1, SERVER_INSIDE, 80) == -1 && try_connect(1, INF_SERVER_IP, 443) == -1 && inf_connect(5, 0, 0) == -1 && connect_calls == before);
    CHECK(!try_connect(2, 0x08080808, 9000) && reached.ip == 0x08080808 && reached.port == 9000);

    static const struct { Endpoint to, real; } out[] = {
        {{SERVER_INSIDE, 3074}, {INF_SERVER_IP, INF_SERVER_PORT + 1}},
        // A player at the server's own address (its owner), and one elsewhere.
        {{INF_SERVER_IP, 3074}, {INF_SERVER_IP, 3074}}, {{0x0A000007, 3074}, {0x0A000007, 3074}}};
    u8 a[16], data[16];
    for (u32 i = 0; i < sizeof out / sizeof *out; i++) {
        make_address(a, out[i].to);
        CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == 5 && reached.ip == out[i].real.ip && reached.port == out[i].real.port);
        for (u32 j = 0; j < 16; j++) incoming[j] = (u8)j;
        incoming_from = out[i].real;
        u32 size = 16;
        Endpoint seen;
        CHECK(inf_receive_from(5, data, 16, 0, a, &size) == 16 && read_address(a, size, &seen));
        CHECK(seen.ip == out[i].to.ip && seen.port == out[i].to.port && data[0] == 0 && data[12] == 12 && data[15] == 15);
    }
    CHECK(inf_send_to(5, "hello", 5, 0, 0, 0) == 5 && inf_receive_from(5, data, 16, 0, 0, 0) == 16);
}

// Two players whose routers don't let them reach each other. The bytes are those of the server's own tests (nat.rs).
static i64 receive(int fd, u8 *data, u64 room, Endpoint from, const void *packet, i64 size, Endpoint *seen) {
    u8 a[16];
    u32 a_size = 16;
    memcpy(incoming, packet, (u64)(size > 0 ? size : 0));
    incoming_from = from, incoming_size = size;
    const i64 got = inf_receive_from(fd, data, room, 0, a, &a_size);
    incoming_size = sizeof incoming;
    if (got > 0) CHECK(read_address(a, a_size, seen));
    return got;
}
static i64 send_to(int fd, Endpoint to, const void *packet, u64 size) {
    u8 a[16];
    make_address(a, to);
    reached = (Endpoint){0, 0}, outgoing_size = 0;
    return inf_send_to(fd, packet, size, 0, a, 16);
}
static _Bool is(Endpoint a, u32 ip, u16 port) { return a.ip == ip && a.port == port; }

static void relays(void) {
    static const u8 wrapped[] = {'D', '3', 'R', '1', 203, 0, 113, 9, 0x02, 0x0C, 'g', 'a', 'm', 'e'};
    static u8 large[1400], back[1400], both[1500];
    const Endpoint player = {0xCB007109u, 3074}, other = {0xCB00710Au, 40000}, at_server = {INF_SERVER_IP, INF_SERVER_PORT + 1};
    Endpoint seen;
    u8 data[32];
    clock_ms = 100000;
    // Directly at first, and for as long as the player answers.
    CHECK(send_to(6, player, "game", 4) == 4 && is(reached, player.ip, player.port) && outgoing_size == 4);
    clock_ms += 2999;
    CHECK(send_to(6, player, "game", 4) == 4 && is(reached, player.ip, player.port));
    CHECK(send_to(6, other, "game", 4) == 4 && receive(6, data, 32, other, "hello", 5, &seen) == 5 && is(seen, other.ip, other.port) && data[4] == 'o');
    clock_ms += 1;  // 3 seconds without an answer
    CHECK(send_to(6, player, "game", 4) == 4 && is(reached, at_server.ip, at_server.port) && outgoing_size == 14);
    for (u32 i = 0; i < sizeof wrapped; i++) CHECK(outgoing[i] == wrapped[i]);
    clock_ms += 5000;
    CHECK(send_to(6, other, "game", 4) == 4 && is(reached, other.ip, other.port));       // this one answered
    CHECK(send_to(7, player, "game", 4) == 4 && is(reached, player.ip, player.port));    // another socket begins anew
    // What comes through the server is from the player, to the game. The server's own packets stay the server's.
    CHECK(receive(6, data, 32, at_server, wrapped, sizeof wrapped, &seen) == 4 && is(seen, player.ip, player.port) && data[0] == 'g' && data[3] == 'e');
    CHECK(receive(6, data, 32, at_server, "\x1f\x02\x00", 3, &seen) == 3 && is(seen, SERVER_INSIDE, 3074) && data[0] == 0x1f);
    CHECK(receive(6, data, 32, at_server, wrapped, 10, &seen) == 10 && is(seen, SERVER_INSIDE, 3074));     // nothing in it
    CHECK(receive(6, data, 32, player, wrapped, sizeof wrapped, &seen) == 14 && is(seen, player.ip, player.port));  // only the server may say so
    CHECK(receive(6, data, 32, player, wrapped, -1, &seen) == -1 && last_error == 11);
    // A player who sends through the server is answered the same way at once.
    const u8 theirs[] = {'D', '3', 'R', '1', 203, 0, 113, 30, 0x02, 0x0C, 'x'};
    CHECK(receive(6, data, 32, at_server, theirs, sizeof theirs, &seen) == 1 && is(seen, 0xCB00711Eu, 3074));
    CHECK(send_to(6, seen, "y", 1) == 1 && is(reached, at_server.ip, at_server.port) && outgoing_size == 11 && outgoing[10] == 'y');
    // The game's largest packet fits both ways, into a room of exactly its size.
    for (u32 i = 0; i < sizeof large; i++) large[i] = (u8)(i * 7);
    CHECK(send_to(6, player, large, 1288) == 1288 && outgoing_size == 1298 && outgoing[1297] == large[1287]);
    memcpy(both, wrapped, 10), memcpy(both + 10, large, 1288);
    CHECK(receive(6, back, 1288, at_server, both, 1298, &seen) == 1288 && is(seen, player.ip, player.port));
    for (u32 i = 0; i < 1288; i++) CHECK(back[i] == large[i]);
    CHECK(receive(6, back, 4, player, large, 1288, &seen) == 4 && back[3] == large[3]);  // cut off, as the system does
    // A failure is the game's to see, and no room stays taken.
    unreachable = 1, last_error = 0;
    for (int i = 0; i < 10; i++) CHECK(send_to(6, player, "game", 4) == -1 && last_error == 65);
    unreachable = 0;
    CHECK(send_to(6, player, "game", 4) == 4 && outgoing_size == 14);
    for (u32 i = 0; i < sizeof relay_rooms / sizeof *relay_rooms; i++) { CHECK(!relay_rooms[i].busy); relay_rooms[i].busy = 1; }
    int before = sent_calls;
    CHECK(send_to(6, player, "game", 4) == 4 && sent_calls == before);  // none left: that packet is lost, and nobody waits
    CHECK(receive(6, data, 32, player, "hello", 5, &seen) == 5 && data[0] == 'h');
    for (u32 i = 0; i < sizeof relay_rooms / sizeof *relay_rooms; i++) relay_rooms[i].busy = 0;
    // To a whole network: a search for the router, never for the server.
    CHECK(send_to(6, (Endpoint){0xEFFFFFFAu, 1900}, "?", 1) == 1);
    clock_ms += 9000;
    CHECK(send_to(6, (Endpoint){0xEFFFFFFAu, 1900}, "?", 1) == 1 && is(reached, 0xEFFFFFFAu, 1900));
    CHECK(send_to(6, player, large, 1400) == 1400 && send_to(6, player, both, 1500) == 1500 && outgoing_size == 1510);
    // Half a minute without a word: directly again.
    clock_ms += 30000;
    CHECK(send_to(6, player, "game", 4) == 4 && is(reached, player.ip, player.port));
    // The server hears from the game's socket every 15 seconds, once it has talked to it.
    CHECK(send_to(9, (Endpoint){SERVER_INSIDE, 3074}, "\x1e\x03\x00", 3) == 3 && is(reached, at_server.ip, at_server.port) && outgoing_size == 3);
    before = sent_calls;
    clock_ms += 14999;
    CHECK(receive(9, data, 32, player, wrapped, -1, &seen) == -1 && sent_calls == before);
    clock_ms += 1;
    CHECK(receive(9, data, 32, player, wrapped, -1, &seen) == -1 && last_error == 11 && sent_calls == before + 1 && is(reached, at_server.ip, at_server.port));
    CHECK(outgoing_size == 10 && outgoing[0] == 'D' && outgoing[3] == '1' && !outgoing[4] && !outgoing[9]);
    CHECK(receive(9, data, 32, player, wrapped, -1, &seen) == -1 && receive(8, data, 32, player, wrapped, -1, &seen) == -1 && sent_calls == before + 1);
    // More players than the list holds, one after the other: the one that was silent the longest is forgotten.
    for (u16 port = 1; port <= 200; port++) { clock_ms++; CHECK(send_to(6, (Endpoint){player.ip, port}, "game", 4) == 4 && is(reached, player.ip, port)); }
}

static void game_logs(void) {
    CHECK(times(sent_log, "relay: no answer from 203.0.113.9:3074, through the server from now on\n") == 1);
    CHECK(times(sent_log, "relay: 203.0.113.30:3074 sends through the server, so we do too\n") == 1);
    CHECK(contains(sent_log, "name: n.app.nintendo.net -> refused\n") && contains(sent_log, "name: " A_NAME " -> server\n"));
    CHECK(contains(sent_log, "connect: 198.51.100.1:443 -> 203.0.113.20:44300\n") && contains(sent_log, "account: membership asked\n"));
    CHECK(times(sent_log, " udp: to 203.0.113.20:44301, 5 bytes\n") == 1);
}