// SPDX-License-Identifier: GPL-3.0-or-later
// Runs signin.c on the PC against a made-up SDK. Built and started by tools/signin_test.py, once for each game.
#define INF_SERVER_IP 0xCB007114u  // 203.0.113.20, which the kart's seat server tells and Diablo's module has built in
#define INF_SERVER_PORT 44300
#define INF_SERVER_NAME "built-in.test.invalid"
#define INF_LOG_IP 0xC0A80115u
#define INF_LOG_PORT 7777
#define INF_IDENTITY_NAME "id.test.invalid"
#define INF_IDENTITY_PORT 443
#define INF_IDENTITY_IP 1
#define INF_SEATS_NAME "seats.test.invalid"
#define INF_SEATS_PORT 443
#define INF_SEATS_IP 2
#define INF_AUDIENCE "https://seats.test.invalid"
#define INF_CERTIFICATE_NAME "server.test.invalid"
#define INF_AUTHORITY "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n"
#define INF_MADE_UP_WEB
#include "signin.c"

static char report[8192];
static u32 report_size;
static void say(const char *s) { while (*s && report_size < sizeof report - 1) report[report_size++] = *s++; }
static int failures;
#define CHECK(condition) do { if (!(condition)) { failures++; say("FAILED: " #condition "\n"); } } while (0)

static _Bool same(const char *a, const char *b) {
    while (*a && *a == *b) a++, b++;
    return *a == *b;
}
static int times(const char *text, const char *part) {
    int n = 0;
    for (; *text; text++) n += !!skip(text, part);
    return n;
}
static _Bool contains(const char *text, const char *part) { return times(text, part) > 0; }

// ---- The made-up SDK: it records what reaches it ----

static char asked_name[256], sent_log[32768];
static u32 sent_log_size, trust_calls, trust_result, construct_calls, handshake_result;
static int socket_type, last_error, connect_calls, event_state;
static Endpoint reached;
static u8 incoming[1600], outgoing[1600];
static i64 outgoing_size, incoming_size = sizeof incoming, clock_ms;
static int sent_calls;
static Endpoint incoming_from;
static _Bool network_up;  // until then, log packets get lost
static _Bool unreachable;  // the game's own packets can't be sent

#define KEY "d.0123abcd.00112233445566778899aabbccddeeff"
#define UID "0123456789abcdef0123456789abcdef"
#define LOGIN "v=1\nname=TestPlayer\nkey=" KEY "\nuid=" UID "\n#end\n"
static const char *login_file, *server_file;
u32 sdk_file_open(u64 *file, const char *path, int mode) {
    const _Bool of_server = same(path, GAME_FILES "infinity/server.txt");
    if ((!of_server && !same(path, GAME_FILES "infinity/login.txt")) || mode != 1 || !(of_server ? server_file : login_file)) return 0x202;  // 2002-0001: not there
    *file = of_server ? 8 : 7;
    return 0;
}
u32 sdk_file_read(u64 *got, u64 file, i64 from, void *to, u64 size) {
    const char *text = file == 7 ? login_file : file == 8 ? server_file : "";
    u64 n = 0;
    for (; !from && n < size && text[n]; n++) ((char *)to)[n] = text[n];
    *got = n;
    return 0;
}
static int files_closed;
void sdk_file_close(u64 file) { files_closed += file == 7; }

// The login thread runs whenever somebody sleeps, one step at a time.
static _Bool thread_runs, thread_steps;
static i64 slept;  // milliseconds
u32 sdk_thread_create(void *thread, void (*run)(void *), void *with, void *stack, u64 size, int priority) {
    (void)thread, (void)with;
    return run == login_thread && !((u64)stack & 0xFFF) && !(size & 0xFFF) && priority == 28 ? 0 : 1;
}
void sdk_thread_start(void *thread) { (void)thread, thread_runs = 1; }
void sdk_sleep(i64 nanoseconds) {
    if (thread_steps || !thread_runs) { slept += nanoseconds / MILLISECOND; return; }
    thread_steps = 1, login_step(), thread_steps = 0;
}

// The web servers, made up here. tools/login_test.py runs the module against the real ones.
static char web_request[4096], web_answer[8192];
static u32 web_asked, web_told, web_calls, web_opened, web_answered;
static _Bool web_down, web_gone, seat_lost, seat_full;
static int seat_busy, seats_taken, seats_kept, signed_in;
static const char *pass_uid = UID, *game_server = "203.0.113.20:44300", *game_authority = "-----BEGIN CERTIFICATE-----\\nAAAA\\n-----END CERTIFICATE-----\\n";
static const char *seats_host = "\r\nHost: seats.test.invalid\r\n", *pass_for = "\r\n\r\n{\"aud\":\"" INF_AUDIENCE "\"}";
static _Bool contains(const char *text, const char *part);
static void answer(const char *status, const char *body) {
    u32 n = 0;
    while (body[n]) n++;
    Text t = text_in(web_answer, sizeof web_answer);
    add(&t, "HTTP/1.1 "), add(&t, status), add(&t, "\r\nContent-Type: application/json\r\nContent-Length: "), add_number(&t, n, 10, 1);
    add(&t, "\r\n\r\n"), add(&t, body);
    web_answered = t.size;
}
static void answer_request(void) {
    static char body[2048], claims[512];
    const char *r = web_request;
    const _Bool at_seats = web_site != &identity;
    Text t = text_in(body, sizeof body);
    if (!contains(r, at_seats ? seats_host : "\r\nHost: id.test.invalid\r\n")) answer("421 Misdirected Request", "{}");
    else if (!at_seats && skip(r, "POST /identity/v1/presence HTTP/1.1\r\n")) {
        if (!contains(r, "\r\n\r\n{\"name\":\"TestPlayer\",\"pin\":\"" KEY "\"}")) { answer("401 Unauthorized", "{\"error\":{\"code\":\"PIN_WRONG\"}}"); return; }
        signed_in++;
        answer("200 OK", "{\"name\":\"TestPlayer\",\"token\":\"SECRET-PRESENCE\",\"ttlMs\":90000}");
    } else if (!at_seats && skip(r, "POST /identity/v1/tokens HTTP/1.1\r\n") && contains(r, "Authorization: Bearer SECRET-PRESENCE\r\n") &&
               contains(r, pass_for)) {
        Text c = text_in(claims, sizeof claims);
        add(&c, "{\"v\":1,\"sub\":\"testplayer\",\"uid\":\""), add(&c, pass_uid), add(&c, "\",\"name\":\"TestPlayer\",\"iat\":1700000000,\"exp\":1700000600}");
        add(&t, "{\"token\":\"nplnid1."), add_base64(&t, (const u8 *)claims, c.size), add(&t, ".SECRET-SIGNATURE\",\"name\":\"TestPlayer\"}");
        answer("200 OK", body);
    } else if (!at_seats && skip(r, "DELETE /identity/v1/presence HTTP/1.1\r\n") && contains(r, "Bearer SECRET-PRESENCE\r\n")) {
        signed_in--;
        answer("204 No Content", "");
    } else if (at_seats && skip(r, "GET /seat/v1/status HTTP/1.1\r\n")) {
        add(&t, "{\"lobbies\":{\"players\":{\"online\":2}},\"lobbyCa\":\""), add(&t, game_authority), add(&t, "\",\"lobbyEndpoint\":\""), add(&t, game_server);
        add(&t, "\",\"seated\":2}"), answer("200 OK", body);
    } else if (at_seats && skip(r, "POST /seat/v1/sessions HTTP/1.1\r\n") && contains(r, "\r\n\r\n{\"identityToken\":\"nplnid1.") && contains(r, ".SECRET-SIGNATURE\"}")) {
        if (seat_busy) { seat_busy--, answer("409 Conflict", "{\"error\":{\"code\":\"NAME_TAKEN\"}}"); return; }
        seats_taken++, seat_lost = 0;
        add(&t, "{\"bootId\":\"b\",\"sessionId\":\"abc123\",\"name\":\"TestPlayer\",\"nextPollMs\":20000,\"sessionKey\":\"SECRET-SEAT\"");
        if (!seat_full) add(&t, ",\"ticket\":{\"expiresAt\":1,\"lobby\":\"x\",\"token\":\"SECRET-TICKET-"), add_number(&t, (u64)seats_taken, 10, 1), add(&t, "\"}");
        add(&t, "}"), answer("201 Created", body);
    } else if (at_seats && skip(r, "GET /seat/v1/sessions/abc123 HTTP/1.1\r\n") && contains(r, "Bearer SECRET-SEAT\r\n") && !seat_lost) {
        seats_kept++;
        add(&t, "{\"sessionId\":\"abc123\",\"nextPollMs\":20000,\"ticket\":{\"token\":\"SECRET-TICKET-"), add_number(&t, (u64)seats_taken, 10, 1), add(&t, "\"}}");
        answer("200 OK", body);
    } else answer("404 Not Found", "{\"error\":{\"code\":\"SESSION_NOT_FOUND\"}}");
}
#if !GAME_SEAT
static u32 found_at;
static int finds;
static const char *moved = "";
static u32 web_find(const Site *site) { return finds++, (same(site->name, "play.test.invalid") || same(site->name, moved)) && found_at ? found_at : site->built_in; }
#endif
static void web_close(void) { web_site = 0; }
static _Bool web_open(const Site *site) {
    if (web_down) return 0;
    return web_opened++, web_site = site, web_gone = 0, web_asked = web_answered = web_told = 0, 1;
}
static _Bool web_write(const char *text, u32 size) {
    if (web_told == web_answered) web_asked = web_answered = web_told = 0;
    for (u32 i = 0; i < size && web_asked < sizeof web_request - 1; i++) web_request[web_asked++] = text[i];
    web_request[web_asked] = 0;
    return 1;  // (a connection that is gone only shows it when its answer doesn't come)
}
static int web_read(char *to, u32 room) {
    if (web_gone || web_down) return -1;
    if (!web_answered) web_calls++, answer_request();
    u32 n = 0;
    for (; n < 100 && n < room && web_told < web_answered; n++) to[n] = web_answer[web_told++];
    return n ? (int)n : -1;
}
static void copy_name(const char *name) {
    u32 i = 0;
    for (; name && name[i] && i < sizeof asked_name - 1; i++) asked_name[i] = name[i];
    asked_name[i] = 0;
}
int sdk_socket(int domain, int type, int protocol) {
    return domain == 2 && type == 2 && protocol == 17 ? 99 : -1;
}
int sdk_connect(int fd, const void *to, u32 size) {
    (void)fd;
    connect_calls++;
    read_address(to, size, &reached);
    return 0;
}
i64 sdk_send_to(int fd, const void *data, u64 size, int flags, const void *to, u32 to_size) {
    (void)flags;
    if (fd == 99) {
        last_error = 1;
        for (u64 i = 0; network_up && i < size && sent_log_size < sizeof sent_log - 1; i++) sent_log[sent_log_size++] = ((const char *)data)[i];
    } else {
        if (!read_address(to, to_size, &reached)) reached = (Endpoint){0, 0};
        memcpy(outgoing, data, size < sizeof outgoing ? size : sizeof outgoing), outgoing_size = (i64)size, sent_calls++;
    }
    if (fd != 99 && unreachable) return last_error = 65, -1;
    return (i64)size;
}
i64 sdk_receive_from(int fd, void *data, u64 size, int flags, void *from, u32 *from_size) {
    (void)fd, (void)flags;
    if (incoming_size < 0) return last_error = 11, -1;  // nothing there
    if (size > (u64)incoming_size) size = (u64)incoming_size;
    memcpy(data, incoming, size);
    if (from) make_address(from, incoming_from), *from_size = 16;
    return (i64)size;
}
int sdk_get_option(int fd, int level, int name, void *value, u32 *size) {
    (void)fd, (void)size;
    if (level != 0xFFFF || name != 0x1008) return -1;
    *(int *)value = socket_type;
    return 0;
}
i64 sdk_tick(void) { return clock_ms * 19200; }
int sdk_get_error(void) { return last_error; }
void sdk_set_error(int error) { last_error = error; }
int sdk_address_info(const char *node, const char *service, const void *hints, void **out) {
    (void)service, (void)hints;
    copy_name(node), *out = asked_name;
    return 0;
}
void *sdk_host_by_name_with(const char *name, const void *options, u64 count) { (void)options, (void)count; copy_name(name); return asked_name; }
void sdk_connection_construct(void *connection) { (void)connection; construct_calls++; }
u32 sdk_connection_create(void *connection, void *context) { (void)connection, (void)context; return 0; }
u32 sdk_connection_host(void *connection, const char *name, u32 size) {
    (void)connection;
    copy_name(name);
    return asked_name[size] ? 1 : 0;
}
u32 sdk_connection_handshake(void *connection, u32 *size, u32 *count) {
    (void)connection;
    *size = 1200, *count = 2;
    return handshake_result;
}
u32 sdk_context_trust(void *context, u64 *id, const char *data, u32 size, int format) {
    (void)context, (void)id;
    trust_calls++;
    return format == 1 && data[0] == '-' && size == sizeof INF_AUTHORITY - 1 ? trust_result : 1;
}
void sdk_event_create(void *event, int clear_mode, _Bool between) { (void)event; event_state = !clear_mode && !between ? 1 : -1; }
void sdk_event_signal(void *event) { (void)event; if (event_state == 1) event_state = 2; }

const char game_main[1], game_malloc[1], game_third[1];
static u8 image[GAME_NOTE + 0x1000];  // a made-up game, laid out like the real one

// ---- Tests ----

static int try_connect(int type, u32 ip, u16 port) {
    u8 a[16];
    make_address(a, (Endpoint){ip, port});
    socket_type = type, reached = (Endpoint){0, 0};
    int first = inf_connect(5, a, sizeof a);
    Endpoint r = reached;
    CHECK(inf_connect_c(5, a, sizeof a) == first && r.ip == reached.ip && r.port == reached.port);
    return first;
}

#include INF_GAME_TEST

static void game(void) {
    const char *base = (const char *)image, *main = base + GAME_MAIN, *alloc = base + GAME_MALLOC, *third = base + GAME_THIRD;
    CHECK(!known_game(main, alloc, third));  // the right layout, another build id
    memcpy(image + GAME_NOTE, game_note, sizeof game_note);
    CHECK(known_game(main, alloc, third));
    // A game laid out differently is refused before anything is read: these addresses can't be read at all.
    CHECK(!known_game(0, 0, 0) && !known_game((const char *)16, (const char *)32, (const char *)48));
    CHECK(!known_game(main, alloc + 4, third) && !known_game(main, alloc, third + 4) && !known_game(main + 4, alloc, third));
    for (u32 i = 0; i < sizeof game_note; i++) {
        image[GAME_NOTE + i] ^= 1;
        CHECK(!known_game(main, alloc, third));
        image[GAME_NOTE + i] ^= 1;
    }
}

// In any other build: nothing of ours is given away and nothing connects.
static void another_build(void) {
    Nickname name;
    _Bool yes = 1;
    u64 id = 5, size = 5, context = 42;
    char buffer[GAME_TOKEN_ROOM] = {1};
    void *out;
    u8 a[16], data[16];
    u32 from_size = 16;
    Endpoint seen;
    CHECK(!active && !inf_nickname(&name, 0) && same(name.text, "Wrong game version"));
    CHECK(!inf_available(&yes, 0) && !yes && inf_ensure(0) == CANCELLED && inf_account_id(&id, 0) == CANCELLED && !id);
    CHECK(inf_token_start(0, 0) == CANCELLED && inf_request_result(0) == CANCELLED && !inf_request_done(0, &yes) && yes);
    CHECK(inf_token(&size, buffer, sizeof buffer, 0) == CANCELLED && !size && !buffer[0]);
    CHECK(inf_address_info(A_NAME, 0, 0, &out) == 4 && !inf_host_by_name_with("203.0.113.20", 0, 0));
    make_address(a, (Endpoint){SERVER_SEEN, 443});
    socket_type = 1;
    CHECK(inf_connect(5, a, 16) == -1 && inf_connect_c(5, a, 16) == -1 && !connect_calls);
    make_address(a, (Endpoint){INF_SERVER_IP, 10025});  // its own UDP, such as play on a local network, is left alone
    CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == 5 && reached.port == 10025);
    incoming_from = (Endpoint){INF_SERVER_IP, 44302};
    CHECK(inf_receive_from(5, data, 16, 0, a, &from_size) == 16 && read_address(a, 16, &seen) && seen.port == 44302);
    CHECK(inf_tls_create(a, &context) == CANCELLED && !trust_calls && !construct_calls);
}

static void login_files(void) {
    static const char *const damaged[] = {
        "", "v=1\n", "v=2\nname=TestPlayer\nkey=" KEY "\nuid=" UID "\n#end\n", "v=1\nname=TestPlayer\nkey=" KEY "\nuid=" UID "\n",
        "v=1\nname=TestPlayer\nkey=" KEY "\nuid=" UID "\n#end", LOGIN "x", "v=1\nname=\nkey=" KEY "\nuid=" UID "\n#end\n",
        "v=1\nname=Test\"Player\nkey=" KEY "\nuid=" UID "\n#end\n", "v=1\nname=TestPlayer\nkey=123456\nuid=" UID "\n#end\n",
        "v=1\nname=TestPlayer\nkey=" KEY "0\nuid=" UID "\n#end\n", "v=1\nname=TestPlayer\nkey=" KEY "\nuid=0123\n#end\n",
        "v=1\nname=TestPlayer\nkey=" KEY "\nuid=0123456789ABCDEF0123456789abcdef\n#end\n",
        "v=1\nname=ANameOfMoreThanThirtyTwoCharacters\nkey=" KEY "\nuid=" UID "\n#end\n"};
    Login l;
    for (u32 i = 0; i < sizeof damaged / sizeof *damaged; i++) CHECK(!read_login(damaged[i], &l));
    CHECK(read_login(LOGIN, &l) && same(l.name, "TestPlayer") && same(l.key, KEY) && same(l.uid, UID));
    CHECK(account_number(UID) == 0x08123456789abcd8ull);  // the PC mod's own test has the same pair

    char v[16];
    CHECK(json_value("{\"a\":\"token\",\"token\": \"x-1\",\"n\" : 42}", "token", v, sizeof v) && same(v, "x-1"));
    CHECK(json_value("{\"a\":1,\"n\" : 42}", "n", v, sizeof v) && same(v, "42") && number_of(v) == 42);
    CHECK(!json_value("{\"a\":\"b\"}", "b", v, sizeof v) && !json_value("{\"a\":\"b", "a", v, sizeof v) && !json_value("{\"a\":null}", "a", v, sizeof v));
    CHECK(!json_value("{\"a\":\"0123456789abcdef\"}", "a", v, sizeof v) && !json_value("{\"a\":\"x\\u0041\"}", "a", v, sizeof v));
    CHECK(!read_pass("x", v, sizeof v) && !read_pass("nplnid1.e30", v, sizeof v) && !read_pass("nplnid1.e+0.x", v, sizeof v));
    CHECK(read_pass("nplnid1.e30.x", v, sizeof v) && same(v, "{}"));
}

static void choices(void) {
    static const char *const damaged[] = {
        "", "v=1\n", "v=1\n#end\n", "v=2\naddress=https://a.example\n#end\n", "v=1\naddress=https://a.example\nname=x\n", "v=1\naddress=https://a.example\n#end",
        "v=1\naddress=https://a.example\n#end\nx", "v=1\naddress=\n#end\n", "v=1\naddress=ftp://a.example\n#end\n", "v=1\naddress=a.example\n#end\n",
        "v=1\naddress=https://\n#end\n", "v=1\naddress=https://:443\n#end\n", "v=1\naddress=https://a.example/x\n#end\n", "v=1\naddress=https://a\"b.example\n#end\n",
        "v=1\naddress=https://a.example:\n#end\n", "v=1\naddress=https://a.example:0\n#end\n", "v=1\naddress=https://a.example:65533\n#end\n",
        "v=1\naddress=https://a.example:443x\n#end\n", "v=1\naddress=https://a.example:4294967739\n#end\n", "v=1\naddress=https://u@a.example\n#end\n"};
    Choice c;
    char text[700];
    for (u32 i = 0; i < sizeof damaged / sizeof *damaged; i++) CHECK(!read_choice(damaged[i], &c));
    CHECK(read_choice("v=1\naddress=https://Play.example:8460\nname=address=x\n#end\n", &c) && same(c.address, "https://Play.example:8460") && same(c.host, "Play.example") && c.port == 8460 && !c.ip);
    CHECK(read_choice("v=1\nlater=1\n\nname=\naddress=https://a.example\naddress=https://b.example\n#end\n", &c) && same(c.host, "a.example") && c.port == 443);
    CHECK(read_choice("v=1\naddress=http://203.0.113.9\n#end\n", &c) && c.ip == 0xCB007109u && c.port == 80 && same(c.host, "203.0.113.9"));
    CHECK(read_choice("v=1\naddress=https://1.2.3\n#end\n", &c) && !c.ip && read_choice("v=1\naddress=https://1.2.3.4.example\n#end\n", &c) && !c.ip);
    for (u32 size = 246; size <= 248; size++) {  // 255 letters are the most
        Text t = text_in(text, sizeof text);
        add(&t, "v=1\naddress=https://");
        for (u32 i = 0; i < size; i++) add_char(&t, 'a');
        add(&t, "\n#end\n");
        CHECK(read_choice(text, &c) == (size <= 247));
    }
}

// Asks as the game does. Returns whether it got a token.
static char got_token[GAME_TOKEN_ROOM];
static _Bool ask_token(void) {
    u64 size = 0;
    _Bool done = 0;
    if (inf_token_start(0, 0)) return 0;
    CHECK(!inf_request_done(0, &done) && !done);  // the game is never held up by the start itself
#if GAME_WAITS_BY_EVENT
    event_state = 0;
    CHECK(!inf_request_event(0, &size) && event_state == 2 && !inf_request_cancel(0));
    CHECK(!inf_request_done(0, &done) && done);
#else
    for (int i = 0; i < 100 && !done; i++) sdk_sleep(100 * MILLISECOND), inf_request_done(0, &done);
    CHECK(done);
#endif
    u32 result = inf_request_result(0);
    size = 1;
    CHECK(inf_token(&size, got_token, sizeof got_token, 0) == result && !size == !!result && !signed_in);
    return !result;
}

static void answers(void) {
    static char d[512];
    WebAnswer a;
    static const struct { const char *text, *body; int status, close; } whole[] = {
        {"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi", "hi", 200, 0}, {"HTTP/1.1 204 No Content\r\nDate: x\r\n\r\n", "", 204, 0},
        {"HTTP/1.1 200 OK\r\ncontent-length:2\r\nCONNECTION: Close\r\n\r\nhi", "hi", 200, 1}, {"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n", "", 404, 1},
        {"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nA;x=y\r\n0123456789\r\n0\r\n\r\n", "abc0123456789", 200, 0}};
    for (u32 i = 0; i < sizeof whole / sizeof *whole; i++) {
        Text t = text_in(d, sizeof d);
        add(&t, whole[i].text);
        const u32 size = t.size;
        for (u32 cut = 0; cut < size; cut++) {  // it comes in pieces, and breaks off at any place
            char kept[512];
            memcpy(kept, d, sizeof d);
            kept[cut] = 0;
            CHECK(!read_answer(kept, cut, 0, &a) && read_answer(kept, cut, 1, &a) == -1);
        }
        CHECK(read_answer(d, size, 0, &a) == 1 && a.status == whole[i].status && a.close == whole[i].close && same(d, whole[i].body));
    }
    static const char *const broken[] = {"HTTP/2 200\r\n\r\n", "SSH-2.0-x\r\n\r\n", "HTTP/1.1 999 x\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
                                         "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nxyz\r\n"};
    for (u32 i = 0; i < sizeof broken / sizeof *broken; i++) {
        Text t = text_in(d, sizeof d);
        add(&t, broken[i]);
        CHECK(read_answer(d, t.size, 0, &a) == -1);
    }
    Text t = text_in(d, sizeof d);  // no length: all until the server closes
    add(&t, "HTTP/1.1 200 OK\r\n\r\nhello");
    CHECK(!read_answer(d, t.size, 0, &a) && read_answer(d, t.size, 1, &a) == 1 && a.close && same(d, "hello"));

    char v[16];
    CHECK(json_lines("{\"a\":\"x\\ny\\n\"}", "a", v, sizeof v) == 4 && same(v, "x\ny\n") && !json_lines("{\"a\":\"x\\ty\"}", "a", v, sizeof v));
    CHECK(!json_lines("{\"a\":\"0123456789abcdef\"}", "a", v, sizeof v) && !json_lines("{\"a\":7}", "a", v, sizeof v) && !json_lines("{\"a\":\"x", "a", v, sizeof v));
}

static void lookups(void) {
    static const char *const no_names[] = {"", ".", "a..b", ".a", "a.", "0123456789012345678901234567890123456789012345678901234567890123.x"};
    u8 q[300], a[300];
    for (u32 i = 0; i < sizeof no_names / sizeof *no_names; i++) CHECK(!dns_question(no_names[i], 1, q, sizeof q));
    CHECK(!dns_question("id.test.invalid", 1, q, 32) && dns_question("id.test.invalid", 0x1234, q, 33) == 33);
    static const u8 asked[] = {0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 2, 105, 100, 4, 116, 101, 115, 116, 7, 105, 110, 118, 97, 108, 105, 100, 0, 0, 1, 0, 1};
    for (u32 i = 0; i < 33; i++) CHECK(q[i] == asked[i]);
    // Another name for it, an address at home (a lie or a blocker), then the real one.
    static const u8 records[] = {0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 9, 0, 4, 1, 120, 0xC0, 15, 0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 192, 168, 1, 7,
                                 1, 120, 0xC0, 15, 0, 1, 0, 1, 0, 0, 0, 9, 0, 4, 203, 0, 113, 5};
    memcpy(a, q, 33), memcpy(a + 33, records, sizeof records);
    a[2] = 0x81, a[3] = 0x80, a[7] = 3, a[13] = 73;  // (capitals may come back changed)
    const u32 size = 33 + sizeof records;
    CHECK(dns_address(q, 33, a, size) == 0xCB007105u);
    for (u32 cut = 0; cut < size; cut++) CHECK(!dns_address(q, 33, a, cut));
    static const struct { u32 at; u8 value; } wrong[] = {{0, 0}, {1, 0}, {2, 1}, {3, 3}, {5, 2}, {14, 120}, {30, 28}, {7, 2}, {33, 0x7F}};
    for (u32 i = 0; i < sizeof wrong / sizeof *wrong; i++) {
        const u8 was = a[wrong[i].at];
        a[wrong[i].at] = wrong[i].value;
        CHECK(!dns_address(q, 33, a, size));
        a[wrong[i].at] = was;
    }
}

static void account(void) {
    Nickname name;
    _Bool yes = 1;
    u64 id = 5, size = 0;
    char small[20];
    // Nobody is signed in to the app.
    CHECK(!inf_nickname(&name, 0) && same(name.text, "Not signed in") && !inf_available(&yes, 0) && !yes);
    CHECK(inf_ensure(0) == CANCELLED && inf_account_id(&id, 0) == CANCELLED && !id && inf_token_start(0, 0) == CANCELLED && !thread_runs);
    login_file = "v=1\nname=TestPlayer\n";
    CHECK(inf_ensure(0) == CANCELLED);
    login_file = LOGIN;
    CHECK(!inf_nickname(&name, 0) && same(name.text, "TestPlayer") && files_closed == 2);
    CHECK(!inf_available(&yes, 0) && yes && !inf_ensure(0) && !inf_account_id(&id, 0) && id == account_number(UID) && files_closed == 2);
    CHECK(!web_calls);

    web_down = 1;
    CHECK(!ask_token());
    web_down = 0, pass_uid = "fedcba98765432100123456789abcdef";  // the name is another account's by now
    CHECK(!ask_token());
    pass_uid = UID;
    login.key[42] = '0';
    CHECK(!ask_token());
    login.key[42] = 'f';
#if GAME_SEAT
    // Until the seat server has said where the game server is, the game reaches nobody. And it can't send the game home.
    u8 a[16];
    u64 context = 42;
    void *out;
    static const char *const nowhere[] = {"192.168.1.20:44300", "127.0.0.1:44300", "203.0.113.20", "203.0.113.20:0", "example.com:44300", ""};
    make_address(a, (Endpoint){0, 443});
    socket_type = 1;
    CHECK(inf_address_info(A_NAME, 0, 0, &out) == 4 && inf_connect(5, a, 16) == -1 && inf_tls_create(a, &context) == CANCELLED);
    for (u32 i = 0; i < sizeof nowhere / sizeof *nowhere; i++) { game_server = nowhere[i]; CHECK(!ask_token() && !server.ip && !seats_taken); }
    game_server = "203.0.113.20:44300";
    const char *right = game_authority;
    game_authority = "x";
    CHECK(!ask_token() && !seats_taken);
    game_authority = right;
#endif
    CHECK(ask_token() && ask_token());
#if GAME_SEAT
    CHECK(server.ip == INF_SERVER_IP && server.port == INF_SERVER_PORT && same(authority, INF_AUTHORITY) && authority_size == sizeof INF_AUTHORITY - 1);
    u32 opened = web_opened;
    CHECK(same(got_token, "SECRET-TICKET-1") && seats_taken == 1 && seats_kept == 1);  // asked twice, still the same seat
    for (int i = 0; i < 1000; i++) sdk_sleep(0);  // 100 seconds
    CHECK(seats_kept == 6 && seats_taken == 1 && web_opened == opened);  // all on one connection
    web_gone = 1;  // the server closed it meanwhile: a new one, and nothing is lost
    for (int i = 0; i < 200; i++) sdk_sleep(0);
    CHECK(seats_kept == 7 && seats_taken == 1 && web_opened == opened + 1);
    seat_lost = 1;  // the console slept, or the server started again
    for (int i = 0; i < 201; i++) sdk_sleep(0);
    CHECK(seats_taken == 2 && !signed_in);
    CHECK(!inf_token(&size, got_token, sizeof got_token, 0) && same(got_token, "SECRET-TICKET-2"));
    seat_lost = 1;
    CHECK(ask_token() && same(got_token, "SECRET-TICKET-3") && seats_taken == 3);  // noticed when the game asks
    seat_lost = 1, seat_busy = 3;  // the game was closed and opened again at once
    i64 before = slept;
    CHECK(ask_token() && same(got_token, "SECRET-TICKET-4") && slept - before >= 15000 && slept - before < 16000);
    seat_lost = 1, seat_full = 1;
    CHECK(!ask_token() && !seat_path[0]);
    seat_full = 0;
    CHECK(ask_token());
    web_down = 1;  // no answer to a heartbeat: the seat may still be ours
    for (int i = 0; i < 201; i++) sdk_sleep(0);
    web_down = 0;
    int kept = seats_kept, taken = seats_taken;
    for (int i = 0; i < 51; i++) sdk_sleep(0);
    CHECK(seats_kept == kept + 1 && seats_taken == taken && pass_there());
#else
    // The game's own token: a head, what it says and an empty signature, with the pass inside.
    char inside[GAME_TOKEN_ROOM + 8], text[1600];
    const char *rest = got_token;
    while (*rest && *rest != '.') rest++;
    Text t = text_in(inside, sizeof inside);
    add(&t, "nplnid1"), add(&t, rest);
    CHECK(read_pass(inside, text, sizeof text) && skip(text, "{\"iss\":\"https://") && contains(text, "\"sub\":\"08123456789abcd8\",\"aud\":\"01001b300b9be000\""));
    CHECK(contains(text, "\"iat\":1700000000,\"exp\":1700010800,") && contains(text, "\"d3mp_identity\":\"nplnid1.") && contains(text, ".SECRET-SIGNATURE\",\"d3mp_guest\":0}"));
    CHECK(times(got_token, ".") == 2);
#endif
    CHECK(!inf_token(&size, small, sizeof small, 0) || size == 0);
    small[0] = 'x';
    CHECK(!inf_token(&size, small, 0, 0) && size == 0 && small[0] == 'x');
    CHECK(!inf_token(&size, small, 1, 0) && size == 0 && !small[0]);
}

// The player chose a server in the app. The game reads that once, with the login.
static void choose(const char *address) {
    static char text[400];
    Text t = text_in(text, sizeof text);
    add(&t, "v=1\naddress="), add(&t, address), add(&t, "\nname=Chosen\n#end\n");
    server_file = address[0] ? text : 0;
    login_read = 0;
#if GAME_SEAT
    seat_path[0] = 0, web_site = 0;
    seats = (Site){INF_SEATS_NAME, INF_SEATS_PORT, INF_SEATS_IP};
#else
    chosen = (Site){INF_SERVER_NAME, INF_SERVER_PORT, INF_SERVER_IP}, server = (Endpoint){INF_SERVER_IP, INF_SERVER_PORT}, finds = 0;
#endif
    audience = INF_AUDIENCE;
}
static void chosen_server(void) {
    choose("https://play.test.invalid:8460");
#if GAME_SEAT
    CHECK(!ask_token());  // (the made-up provider gives no pass for that name)
    login_read = 0, seats_host = "\r\nHost: play.test.invalid:8460\r\n", pass_for = "\r\n\r\n{\"aud\":\"https://play.test.invalid:8460\"}";
    int taken = seats_taken;
    CHECK(ask_token() && seats_taken == taken + 1 && same(seats.name, "play.test.invalid") && seats.port == 8460 && !seats.built_in);
    choose("http://play.test.invalid"), seats_host = "\r\nHost: play.test.invalid:80\r\n", pass_for = "\r\n\r\n{\"aud\":\"http://play.test.invalid\"}";
    CHECK(ask_token() && seats.port == 80);
    choose("https://192.168.1.20");
    CHECK(have_login() && seats.port == 443 && !seats.built_in);  // at home: nobody is reached
    choose("https://203.0.113.9");
    CHECK(have_login() && seats.built_in == 0xCB007109u);
    seats_host = "\r\nHost: seats.test.invalid\r\n", pass_for = "\r\n\r\n{\"aud\":\"" INF_AUDIENCE "\"}";
    choose(INF_AUDIENCE);
    CHECK(ask_token() && seats.built_in == INF_SEATS_IP && seats.port == INF_SEATS_PORT);  // the same one, so its address is known
#else
    u8 a[16];
    void *out;
    CHECK(!ask_token() && finds == 1 && !server.ip);  // nobody knows where it is, and the game is let nowhere else
    make_address(a, (Endpoint){SERVER_INSIDE, 443}), socket_type = 1;
    CHECK(inf_address_info(A_NAME, 0, 0, &out) == 4 && inf_connect(5, a, 16) == -1);
    found_at = 0xCB007155u;
    CHECK(!ask_token());  // (the made-up provider gives no pass for that name)
    pass_for = "\r\n\r\n{\"aud\":\"https://play.test.invalid:8460\"}";
    CHECK(ask_token() && server.ip == 0xCB007155u && server.port == 8460);
    CHECK(!inf_address_info(A_NAME, 0, 0, &out) && !inf_connect(5, a, 16) && reached.ip == 0xCB007155u && reached.port == 8460);
    choose("https://192.168.1.20:8460");
    CHECK(have_login() && !server.ip && !ask_token());  // never into the player's own home
    pass_for = "\r\n\r\n{\"aud\":\"" INF_AUDIENCE "\"}";
    choose(INF_AUDIENCE);
    CHECK(have_login() && server.ip == INF_SERVER_IP && server.port == 443 && ask_token() && finds == 1);  // the same one, so its address is known
#endif
    choose(""), server_file = "v=1\naddress=https://play.test.invalid:8460\n";  // cut off
    CHECK(ask_token() && same(audience, INF_AUDIENCE));
    choose("");
    CHECK(ask_token() && same(audience, INF_AUDIENCE) && server.ip == INF_SERVER_IP && server.port == INF_SERVER_PORT);
#if !GAME_SEAT
    choose(""), moved = INF_SERVER_NAME, found_at = 0xCB007156u;  // the server that is built in lives elsewhere by now
    CHECK(ask_token() && finds == 1 && server.ip == 0xCB007156u && server.port == INF_SERVER_PORT && same(audience, INF_AUDIENCE));
    moved = "", found_at = 0, choose("");
    CHECK(ask_token() && server.ip == INF_SERVER_IP);
#endif
}

static void others(void) {
    u8 a[16];
    // Another player: packets pass unchanged, and a failure keeps the error that the game will ask for.
    make_address(a, (Endpoint){0x0A000009, 50001});
    CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == 5 && inf_send_to(5, "hello", 5, 0, a, 16) == 5);
    unreachable = 1, last_error = 0;
    CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == -1 && last_error == 65);
    unreachable = 0;
    for (u16 port = 1; port <= 100; port++) {  // more than the list holds
        make_address(a, (Endpoint){0x0A000008, port});
        CHECK(inf_send_to(5, "hello", 5, 0, a, 16) == 5 && reached.port == port);
    }
}

static void tls(void) {
    u64 context = 42, other = 43, connection[2];
    u32 size = 0, count = 0;
    trust_result = 5, log_settled = 0;
    CHECK(inf_tls_create(connection, &context) == 5 && !construct_calls && log_settled);  // no trust, no connection
    trust_result = 0;
    CHECK(!inf_tls_create(connection, &context) && construct_calls == 1 && trust_calls == 2);
    CHECK(!inf_tls_create(connection, &context) && trust_calls == 3);  // imported again: the ID may be a new context
    trust_result = 5;
    CHECK(!inf_tls_create(connection, &context) && inf_tls_create(connection, &other) == 5);
    CHECK(!inf_tls_host(connection, "203.0.113.20", 12) && same(asked_name, "server.test.invalid"));
    handshake_result = 0x1987B;
    CHECK(inf_tls_handshake(connection, &size, &count) == 0x1987B && size == 1200 && count == 2);
    handshake_result = 0;
    CHECK(!inf_tls_handshake(connection, &size, &count));
}

static void logs(void) {
    log_flush();
    sent_log[sent_log_size] = 0;
    CHECK(contains(sent_log, "module: loaded, but not in game " GAME_VERSION ": staying offline\n")); CHECK(contains(sent_log, "login: read\n") && contains(sent_log, "login: ready, ") && contains(sent_log, "login: failed, 0\n"));
    CHECK(contains(sent_log, "connect: 8.8.8.8:443 -> refused\n") && contains(sent_log, "tls: handshake ok 0x0\n"));
    CHECK(!contains(sent_log, "0x1987b") && !contains(sent_log, "SECRET") && !contains(sent_log, "d.0123") && !contains(sent_log, "nplnid1") && !contains(sent_log, "abc123"));
    CHECK(times(sent_log, " udp: to 10.0.0.9:50001, 5 bytes\n") == 1 && times(sent_log, " udp: to 10.0.0.9:50001 failed\n") == 1);
    CHECK(contains(sent_log, " udp: to 10.0.0.8:1, 5 bytes\n") && times(sent_log, " udp: ") == 48);
    CHECK(contains(sent_log, "server: no choice, 0x202, so it is the one built in\n") && contains(sent_log, "server: the choice is damaged, so it is the one built in\n") &&
          contains(sent_log, "server: https://play.test.invalid:8460, as chosen in the app\n"));
    game_logs();
    for (int i = 0; i < 1000; i++) LOG(put("a line that nobody collects"));
    CHECK(log_size == sizeof log_text);  // full, not overrun
}

__declspec(dllexport) const char *run_tests(int *failed) {
    _init();
    another_build(), game();
    CHECK(log_socket == 99 && log_size && !sent_log_size);  // sent, lost, and kept
    network_up = 1;
    log_flush();
    CHECK(log_size && sent_log_size == log_size);
    log_settled = 1, active = 1;
    login_files(), choices(), answers(), lookups(), account(), chosen_server(), names(), sockets(), others(), relays(), tls(), logs();
    report[report_size] = 0;
    *failed = failures;
    return report;
}
