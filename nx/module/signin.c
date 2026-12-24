// SPDX-License-Identifier: GPL-3.0-or-later
// The game signs in to an Infinity server as the player who signed in to the Infinity app. This part is the same for
// every game; what differs is in the game's own header (common.h says what that must have).
//
// It asks Infinity's web servers itself, over HTTPS (https.h). A game with seats learns its game server's address and certificate
// there too; for the others they are built in (tools/build_module.py). Which server that is, the player chooses in the app (choice.h);
// without a choice it is the one that is built in.
// It exports SDK functions under their own names and reaches the originals through the SDK's second names.
// In any other build of that game it fails closed: no ticket, no names, no TCP. It can't simply step aside, because
// the account functions have no second name to pass a call on to.
#ifndef INF_GAME
#include "inf_config.h"
#endif
#include INF_GAME
#include "choice.h"
#include "dns.h"
#if GAME_RELAY
#include "relay.h"
#endif
#ifndef INF_HOME_SERVER
#define INF_HOME_SERVER 0  // 1: the seat server may send the game to a server at home. For tests on this PC
#endif

#define EXPORT __attribute__((visibility("default"), used))
#define NAME(symbol) __asm__(symbol)

static const char certificate_name[] = INF_CERTIFICATE_NAME;
#if GAME_SEAT  // told by the seat server, before the game gets its token (get_server). Until then the game reaches nobody.
static _Alignas(8) Endpoint server;
static char authority[16 * 1024 + 1];  // PEM. NPLN's servers give no longer one
static u32 authority_size;
#else
static _Alignas(8) Endpoint server = {INF_SERVER_IP, INF_SERVER_PORT};  // where it was when this module was built (find_server asks where it is)
static const char authority[] = INF_AUTHORITY;
static const u32 authority_size = sizeof authority - 1;
#endif

// The game's own symbols. Weak: a game without them is just another build.
extern const char game_main[] NAME("nnMain") __attribute__((weak));
extern const char game_malloc[] NAME("malloc") __attribute__((weak));
extern const char game_third[] NAME(GAME_THIRD_NAME) __attribute__((weak));
static _Bool active;  // set once, before the game starts

// Their distances are compared first, so nothing is read from a game that is laid out differently.
static int known_game(const char *main, const char *alloc, const char *third) {
    u64 a = (u64)main, b = (u64)alloc, c = (u64)third;
    if (!a || b - a != GAME_MALLOC - GAME_MAIN || c - a != GAME_THIRD - GAME_MAIN) return 0;
    const u8 *note = (const u8 *)(a - GAME_MAIN + GAME_NOTE);
    for (u32 i = 0; i < sizeof game_note; i++) if (note[i] != game_note[i]) return 0;
    return 1;
}

#define CANCELLED 0x27C  // 2124-0001, "cancelled by the player": the game checks for it after asking for an account

// The compiler may turn loops into calls to these. They stay private to the module.
typedef __SIZE_TYPE__ Size;
__attribute__((used, no_builtin)) void *memset(void *to, int value, Size size) {
    for (u64 i = 0; i < size; i++) ((volatile u8 *)to)[i] = (u8)value;
    return to;
}
__attribute__((used, no_builtin)) void *memcpy(void *to, const void *from, Size size) {
    for (u64 i = 0; i < size; i++) ((volatile u8 *)to)[i] = ((const u8 *)from)[i];
    return to;
}
#ifndef INF_MADE_UP_WEB  // BearSSL's
__attribute__((used, no_builtin)) void *memmove(void *to, const void *from, Size size) {
    if ((u64)to <= (u64)from) return memcpy(to, from, size);
    while (size--) ((volatile u8 *)to)[size] = ((const u8 *)from)[size];
    return to;
}
__attribute__((used, no_builtin)) int memcmp(const void *a, const void *b, Size size) {
    for (u64 i = 0; i < size; i++) if (((const volatile u8 *)a)[i] != ((const u8 *)b)[i]) return ((const u8 *)a)[i] < ((const u8 *)b)[i] ? -1 : 1;
    return 0;
}
__attribute__((used, no_builtin)) Size strlen(const char *s) {
    Size n = 0;
    while (((const volatile char *)s)[n]) n++;
    return n;
}
#endif

// ---- The SDK, under names that this module does not replace ----
// Not every second name is safe: nnsocketSendTo calls nn::socket::SendTo by name, which is ours, and would never
// return. tools/link_model.py follows the SDK's calls and fails the build on such a loop.

int sdk_socket(int domain, int type, int protocol) NAME("nnsocketSocket");
int sdk_connect(int fd, const void *to, u32 size) NAME("_ZN2nn6socket6detail7ConnectEiPK8sockaddrj");
i64 sdk_send_to(int fd, const void *data, u64 size, int flags, const void *to, u32 to_size)
    NAME("_ZN2nn6socket6detail6SendToEiPKvmiPK8sockaddrj");
i64 sdk_receive_from(int fd, void *data, u64 size, int flags, void *from, u32 *from_size)
    NAME("_ZN2nn6socket6detail8RecvFromEiPvmiP8sockaddrPj");
int sdk_get_option(int fd, int level, int name, void *value, u32 *size) NAME("nnsocketGetSockOpt");
int sdk_get_error(void) NAME("nnsocketGetLastErrno");
void sdk_set_error(int error) NAME("nnsocketSetLastErrno");
int sdk_address_info(const char *node, const char *service, const void *hints, void **out) NAME("nnsocketGetAddrInfo");
void *sdk_host_by_name_with(const char *name, const void *options, u64 count)
    NAME("_ZN2nn6socket13GetHostByNameEPKcPKNS0_14ResolverOptionEm");
void sdk_connection_construct(void *connection) NAME("_ZN2nn3ssl10ConnectionC1Ev");
u32 sdk_connection_create(void *connection, void *context) NAME("_ZN2nn3ssl10Connection6CreateEPNS0_7ContextE");
u32 sdk_connection_host(void *connection, const char *name, u32 size) NAME("_ZN2nn3ssl10Connection11SetHostNameEPKcj");
// Uses the buffer that the connection already has. The variant with a buffer of its own is another C function.
u32 sdk_connection_handshake(void *connection, u32 *size, u32 *count) NAME("_ZN2nn3ssl10Connection11DoHandshakeEPjS2_");
u32 sdk_context_trust(void *context, u64 *id, const char *data, u32 size, int format)
    NAME("_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE");
void sdk_event_create(void *event, int clear_mode, _Bool between_processes)
    NAME("_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb");
void sdk_event_signal(void *event) NAME("_ZN2nn2os17SignalSystemEventEPNS0_15SystemEventTypeE");
u32 sdk_file_open(u64 *file, const char *path, int mode) NAME("_ZN2nn2fs8OpenFileEPNS0_10FileHandleEPKci");
u32 sdk_file_read(u64 *got, u64 file, i64 from, void *to, u64 size) NAME("_ZN2nn2fs8ReadFileEPmNS0_10FileHandleElPvm");
void sdk_file_close(u64 file) NAME("_ZN2nn2fs9CloseFileENS0_10FileHandleE");
int sdk_set_option(int fd, int level, int name, const void *value, u32 size) NAME("nnsocketSetSockOpt");
i64 sdk_send(int fd, const void *data, u64 size, int flags) NAME("nnsocketSend");
i64 sdk_receive(int fd, void *data, u64 size, int flags) NAME("nnsocketRecv");
int sdk_close(int fd) NAME("nnsocketClose");
u32 sdk_thread_create(void *thread, void (*run)(void *), void *with, void *stack, u64 size, int priority)
    NAME("_ZN2nn2os12CreateThreadEPNS0_10ThreadTypeEPFvPvES3_S3_mi");
void sdk_thread_start(void *thread) NAME("_ZN2nn2os11StartThreadEPNS0_10ThreadTypeE");
void sdk_sleep(i64 nanoseconds) NAME("_ZN2nn2os11SleepThreadENS_8TimeSpanE");

// ---- Log: UDP lines to the test PC. Never a ticket, only its length ----

static char log_text[4096];
static u32 log_size;
static int log_socket = -1;
static _Bool log_busy;
static u32 log_line;
static _Bool log_settled;  // packets reach the network. The first ones got lost on the console, so until then they are sent again

static void put(const char *s) {
    while (*s && log_size < sizeof log_text) log_text[log_size++] = *s++;
}
static void put_number(u64 value, u32 base) {
    char digits[24];
    int n = sizeof digits;
    digits[--n] = 0;
    do digits[--n] = "0123456789abcdef"[value % base]; while (value /= base);
    put(digits + n);
}
static void put_address(Endpoint e) {
    for (int shift = 24; shift >= 0; shift -= 8) put_number(e.ip >> shift & 255, 10), put(shift ? "." : ":");
    put_number(e.port, 10);
}
// A busy or full log loses a line; the game is never held up.
static _Bool log_begin(void) { return !__atomic_test_and_set(&log_busy, __ATOMIC_ACQUIRE); }
static void log_end(void) {
    put("\n");
    __atomic_clear(&log_busy, __ATOMIC_RELEASE);
}
#define LOG(...) do { if (log_begin()) { put_number(++log_line, 10), put(" "); __VA_ARGS__; log_end(); } } while (0)

static void make_address(u8 out[16], Endpoint e) {
    const u8 v[16] = {16, 2, (u8)(e.port >> 8), (u8)e.port, (u8)(e.ip >> 24), (u8)(e.ip >> 16), (u8)(e.ip >> 8), (u8)e.ip};
    memcpy(out, v, 16);
}
static _Bool read_address(const u8 *a, u32 size, Endpoint *e) {
    if (!a || size < 8 || a[1] != 2) return 0;
    e->port = (u16)(a[2] << 8 | a[3]);
    e->ip = (u32)a[4] << 24 | (u32)a[5] << 16 | (u32)a[6] << 8 | a[7];
    return 1;
}

// Another sender in an address that the system wrote.
static void put_sender(u8 *from, Endpoint sender) {
    from[2] = (u8)(sender.port >> 8), from[3] = (u8)sender.port;
    for (int i = 0; i < 4; i++) from[4 + i] = (u8)(sender.ip >> (24 - 8 * i));
}

// Called only from the game's own network calls, so its sockets are ready. A module built without --log sends nothing.
static void log_flush(void) {
    if (!INF_LOG_PORT || !log_size || !log_begin()) return;
    if (log_socket < 0) log_socket = sdk_socket(2, 2, 17);
    if (log_socket >= 0) {
        u8 to[16];
        make_address(to, (Endpoint){INF_LOG_IP, INF_LOG_PORT});
        sdk_send_to(log_socket, log_text, log_size, 0, to, sizeof to);
        if (log_settled || log_size > sizeof log_text * 3 / 4) log_size = 0;
    }
    __atomic_clear(&log_busy, __ATOMIC_RELEASE);
}

// ---- What the app left: the player's own login (login.h) and the server to play on (choice.h) ----

typedef struct { const char *name; u16 port; u32 built_in; } Site;  // `built_in`: its address when this module was built, 0: not known
static Login login;
static _Bool login_read;
static Choice choice;
static const char *audience = INF_AUDIENCE;  // the server's name in a pass
#if GAME_SEAT
static Site seats = {INF_SEATS_NAME, INF_SEATS_PORT, INF_SEATS_IP};
#else
static Site chosen = {INF_SERVER_NAME, INF_SERVER_PORT, INF_SERVER_IP};  // the server that is built in, until the player's choice is read
#endif

// A small file among the game's own ones. Returns the system's error, or 0 with all of it in `text` ("" when it is too long).
static u32 read_own(const char *path, char *text, u32 room) {
    u64 file, got = 0;
    u32 result = sdk_file_open(&file, path, 1);  // 1: to read
    if (!result) {
        result = sdk_file_read(&got, file, 0, text, room - 1);
        sdk_file_close(file);
    }
    text[result || got >= room ? 0 : got] = 0;
    return result;
}

// Always over https with a game's seat server, also when it announces http: then its certificate is what is missing.
static void take_choice(void) {
    char text[640];
    Choice c;
    const u32 result = read_own(GAME_FILES "infinity/server.txt", text, sizeof text);
    if (result || !read_choice(text, &c)) {
        LOG(put(result ? "server: no choice, 0x" : "server: the choice is damaged"), result ? put_number(result, 16) : (void)0, put(", so it is the one built in"));
        return;
    }
    const _Bool at_home = c.ip && !dns_public_address(c.ip) && !INF_HOME_SERVER;  // never into the player's own home
    const char *a = skip(c.address, INF_AUDIENCE);
    choice = c, audience = choice.address;
#if GAME_SEAT
    seats = (Site){choice.host, c.port, at_home ? 0 : c.ip ? c.ip : a && !*a ? INF_SEATS_IP : 0};
#else
    chosen = (Site){choice.host, c.port, at_home ? 0 : c.ip ? c.ip : a && !*a ? INF_SERVER_IP : 0};
    Endpoint e = {chosen.built_in, c.port};
    __atomic_store(&server, &e, __ATOMIC_RELEASE);
#endif
    LOG(put("server: "), put(choice.address), put(", as chosen in the app"));
}

// Both games open their own files at their very start, long before they ask for a player. Two threads at once write the same.
static _Bool have_login(void) {
    if (!active) return 0;
    if (__atomic_load_n(&login_read, __ATOMIC_ACQUIRE)) return 1;
    static u32 tries;
    char text[256];
    const u32 result = read_own(GAME_FILES "infinity/login.txt", text, sizeof text);
    Login l;
    _Bool good = !result && read_login(text, &l);
    memset(text, 0, sizeof text);
    if (good) login = l, take_choice(), __atomic_store_n(&login_read, 1, __ATOMIC_RELEASE);
    if (good || tries++ < 3) LOG(put(good ? "login: read" : result ? "login: none, 0x" : "login: damaged"), result ? put_number(result, 16) : (void)0);
    return good;
}

// One thread of our own asks the servers, from the game's first request until the game ends. The game only sees the outcome.
enum { PASS_NONE, PASS_ASKED, PASS_THERE, PASS_FAILED };
static int pass_state;
static _Bool pass_wanted, pass_lock, thread_made;
static char pass_token[GAME_TOKEN_ROOM];  // what the game gets
static u32 pass_size;
static _Alignas(16) u8 thread_object[1024];
static _Alignas(4096) u8 thread_stack[0x10000];

#define MILLISECOND 1000000ll
static void lock(void) { while (__atomic_test_and_set(&pass_lock, __ATOMIC_ACQUIRE)) sdk_sleep(MILLISECOND); }
static void unlock(void) { __atomic_clear(&pass_lock, __ATOMIC_RELEASE); }

// The thread's own, too large for its stack.
static char ask_body[1600], ask_answer[48 * 1024], ask_bearer[512], ask_pass[1400], ask_claims[1024];

// ---- The web: only the Identity Provider and the server that the game plays on ----

static const Site identity = {INF_IDENTITY_NAME, INF_IDENTITY_PORT, INF_IDENTITY_IP};
static const Site *web_site;  // who the open connection leads to

#ifdef INF_MADE_UP_WEB  // signin_test.c has its own servers. The real thing is tested by tools/login_test.py
static _Bool web_open(const Site *site);
static void web_close(void);
static _Bool web_write(const char *text, u32 size);
static int web_read(char *to, u32 room);
#if !GAME_SEAT
static u32 web_find(const Site *site);
#endif
#else
#include "https.h"
#endif

// One request. Returns the HTTP status, 0 without a whole answer; ask_answer gets the answer's body. `path` starts with "/".
static int ask(const Site *site, const char *method, const char *path, const char *bearer, const char *body) {
    static char request[2400];
    WebAnswer a = {0, 0, 0};
    u32 length = 0;
    while (body[length]) length++;
    Text t = text_in(request, sizeof request);
    add(&t, method), add(&t, " "), add(&t, path), add(&t, " HTTP/1.1\r\nHost: "), add(&t, site->name);
    if (site->port != 443) add_char(&t, ':'), add_number(&t, site->port, 10, 1);
    add(&t, "\r\nUser-Agent: infinity-switch-game\r\nContent-Type: application/json\r\n");
    if (bearer) add(&t, "Authorization: Bearer "), add(&t, bearer), add(&t, "\r\n");
    add(&t, "Content-Length: "), add_number(&t, length, 10, 1), add(&t, "\r\n\r\n"), add(&t, body);
    for (int i = 0; i < 2 && !t.full; i++) {
        const _Bool kept = web_site == site;
        u32 got = 0;
        int whole = 0;
        if (!kept && !web_open(site)) break;
        for (int n = web_write(request, t.size) ? 1 : -1; n > 0 && !whole;) {
            n = got < sizeof ask_answer - 1 ? web_read(ask_answer + got, sizeof ask_answer - 1 - got) : -1;
            if (n > 0) got += (u32)n;
            ask_answer[got] = 0;
            if (n >= 0) whole = read_answer(ask_answer, got, !n, &a);
        }
        if (whole != 1) a.status = 0;
        if (whole != 1 || a.close) web_close();
        if (whole == 1 || got || !kept) break;  // a connection that was idle may be gone by now: once more on a new one
    }
    if (!a.status) ask_answer[0] = 0;
    memset(request, 0, sizeof request);
    return a.status;
}
static void log_ask(const char *what, int status) {
    LOG(put("login: "), put(what), put(" -> "), put_number((u64)status, 10));
    log_flush();
}

// ask_pass: the Identity Provider's word on who this is, for this one server. Signs in for a moment and out again.
static _Bool get_pass(void) {
    Text t = text_in(ask_body, sizeof ask_body);
    add(&t, "{\"name\":\""), add(&t, login.name), add(&t, "\",\"pin\":\""), add(&t, login.key), add(&t, "\"}");
    int status = ask(&identity, "POST", "/identity/v1/presence", 0, ask_body);
    log_ask("sign in", status);
    if (status != 200 || !json_value(ask_answer, "token", ask_bearer, sizeof ask_bearer)) return 0;
    t = text_in(ask_body, sizeof ask_body);
    add(&t, "{\"aud\":\""), add(&t, audience), add(&t, "\"}");
    status = ask(&identity, "POST", "/identity/v1/tokens", ask_bearer, ask_body);
    log_ask("pass", status);
    _Bool good = status == 200 && json_value(ask_answer, "token", ask_pass, sizeof ask_pass);
    ask(&identity, "DELETE", "/identity/v1/presence", ask_bearer, "");
    char uid[33];
    good = good && read_pass(ask_pass, ask_claims, sizeof ask_claims) && json_value(ask_claims, "uid", uid, sizeof uid);
    for (u32 i = 0; good && i < 32; i++) good = uid[i] == login.uid[i];  // the game was told this account's number
    return good;
}

#if GAME_SEAT
static char seat_path[80], seat_key[128];  // "" without a seat
static i64 seat_wait;                      // milliseconds until the server must hear of us again

// The ticket in the server's answer. 0: only a place in line.
static _Bool read_seat(void) {
    char number[24], ticket[512];
    seat_wait = json_value(ask_answer, "nextPollMs", number, sizeof number) ? (i64)number_of(number) : 20000;
    if (seat_wait < 1000 || seat_wait > 20000) seat_wait = 20000;
    if (!json_value(ask_answer, "token", ticket, sizeof ticket)) return 0;
    lock();
    Text t = text_in(pass_token, sizeof pass_token);
    add(&t, ticket);
    pass_size = t.size;
    unlock();
    return 1;
}

// Tells the server that this player is still here. Returns its status; without the seat, seat_path is empty.
static int keep_seat(void) {
    int status = ask(&seats, "GET", seat_path, seat_key, "");
    if (status == 401 || status == 404) seat_path[0] = 0;
    if (status != 200) log_ask("seat kept", status);
    if (status == 200) read_seat();
    else seat_wait = 5000;
    return status;
}

// Where the game itself has to go, and whose certificate is right there. Asked anew for every seat, so the server may move.
static _Bool get_server(void) {
    char where[32];
    Endpoint e;
    const int status = ask(&seats, "GET", "/seat/v1/status", 0, "");
    log_ask("server", status);
    if (status != 200 || !json_value(ask_answer, "lobbyEndpoint", where, sizeof where) || !read_endpoint(where, &e)) return 0;
    if (!INF_HOME_SERVER && !dns_public_address(e.ip)) return 0;  // never into the player's own home
    lock();
    authority_size = json_lines(ask_answer, "lobbyCa", authority, sizeof authority);
    const _Bool good = skip(authority, "-----BEGIN CERTIFICATE-----") != 0;
    __atomic_store(&server, &e, __ATOMIC_RELEASE);
    unlock();
    LOG(put("login: the game server is "), put_address(e));
    return good;
}

static int take_seat(void) {
    char id[48];
    Text t = text_in(ask_body, sizeof ask_body);
    add(&t, "{\"identityToken\":\""), add(&t, ask_pass), add(&t, "\"}");
    int status = ask(&seats, "POST", "/seat/v1/sessions", 0, ask_body);
    log_ask("seat", status);
    if (status != 200 && status != 201) return status;
    if (!json_value(ask_answer, "sessionId", id, sizeof id) || !json_value(ask_answer, "sessionKey", seat_key, sizeof seat_key)) return 0;
    t = text_in(seat_path, sizeof seat_path);
    add(&t, "/seat/v1/sessions/"), add(&t, id);
    if (read_seat()) return status;
    LOG(put("login: the server is full"));
    ask(&seats, "DELETE", seat_path, seat_key, "");
    seat_path[0] = 0;
    return 0;
}

static _Bool renew(void) {
    if (seat_path[0] && keep_seat() == 200) return 1;
    seat_path[0] = 0;
    int status = get_pass() && get_server() ? take_seat() : 0;
    // 409: the seat of the game's last run. The server gives it up 25 s after it last heard from it.
    for (u32 i = 0; status == 409 && i < 6; i++) {
        sdk_sleep(5000 * MILLISECOND);
        status = take_seat();
    }
    return seat_path[0];
}
#else
// Where the server is now. In a test at home it has no name.
static _Bool find_server(void) {
    if (!chosen.name) return 1;
    Endpoint e = {web_find(&chosen), chosen.port};
    if (!e.ip) return 0;
    __atomic_store(&server, &e, __ATOMIC_RELEASE);
    return 1;
}

static _Bool renew(void) {
    static char work[2048];
    if (!find_server() || !get_pass()) return 0;
    lock();
    pass_size = game_token(ask_pass, ask_claims, login.uid, work, sizeof work, pass_token, sizeof pass_token);
    unlock();
    memset(work, 0, sizeof work);
    return pass_size;
}
#endif

static void login_step(void) {
    sdk_sleep(100 * MILLISECOND);
    _Bool asked = __atomic_exchange_n(&pass_wanted, 0, __ATOMIC_ACQ_REL);
#if GAME_SEAT
    // (a sleeping console says nothing, so after it the seat may be gone: then a new one is taken here, or when the game asks)
    if (!asked && seat_path[0] && (seat_wait -= 100) <= 0) asked = keep_seat() != 200 && !seat_path[0];
#endif
    if (!asked) return;
    _Bool good = renew();
    LOG(put(good ? "login: ready, " : "login: failed, "), put_number(good ? pass_size : 0, 10));
    log_flush();
    memset(ask_body, 0, sizeof ask_body), memset(ask_answer, 0, sizeof ask_answer), memset(ask_bearer, 0, sizeof ask_bearer);
    memset(ask_pass, 0, sizeof ask_pass), memset(ask_claims, 0, sizeof ask_claims);
    __atomic_store_n(&pass_state, good ? PASS_THERE : PASS_FAILED, __ATOMIC_RELEASE);
}

static void login_thread(void *unused) {
    (void)unused;
    for (;;) login_step();
}

static _Bool pass_start(void) {
    if (!have_login()) return 0;
    __atomic_store_n(&pass_state, PASS_ASKED, __ATOMIC_RELEASE);
    __atomic_store_n(&pass_wanted, 1, __ATOMIC_RELEASE);
    if (__atomic_exchange_n(&thread_made, 1, __ATOMIC_ACQ_REL)) return 1;
    u32 result = sdk_thread_create(thread_object, login_thread, 0, thread_stack, sizeof thread_stack, 28);  // after the game's own threads (16; 31 is the last)
    if (result) {
        LOG(put("login: no thread, 0x"), put_number(result, 16));
        __atomic_store_n(&pass_state, PASS_FAILED, __ATOMIC_RELEASE);
        __atomic_store_n(&thread_made, 0, __ATOMIC_RELEASE);
        return 0;
    }
    sdk_thread_start(thread_object);
    return 1;
}

static _Bool pass_there(void) { return __atomic_load_n(&pass_state, __ATOMIC_ACQUIRE) == PASS_THERE; }
static _Bool pass_pending(void) { return __atomic_load_n(&pass_state, __ATOMIC_ACQUIRE) == PASS_ASKED; }
static void pass_wait(void) { for (u32 i = 0; i < 4500 && pass_pending(); i++) sdk_sleep(10 * MILLISECOND); }  // 45 s at most

// ---- Account ----

typedef struct { char text[33]; } Nickname;

EXPORT u32 inf_nickname(Nickname *out, const void *user) NAME("_ZN2nn7account11GetNicknameEPNS0_8NicknameERKNS0_3UidE");
u32 inf_nickname(Nickname *out, const void *user) {
    (void)user;
    static const char wrong[] = "Wrong game version";
    static const char nobody[] = "Not signed in";
    _Static_assert(sizeof login.name <= sizeof *out, "the gamertag is too long");
    memset(out, 0, sizeof *out);
    if (have_login()) memcpy(out, login.name, sizeof login.name);
    else if (active) memcpy(out, nobody, sizeof nobody);
    else memcpy(out, wrong, sizeof wrong);
    return 0;
}

EXPORT u32 inf_available(_Bool *out, const void *user)
    NAME("_ZN2nn7account32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE");
u32 inf_available(_Bool *out, const void *user) {
    (void)user;
    *out = have_login();
    return 0;
}

EXPORT u32 inf_ensure(const void *user) NAME("_ZN2nn7account36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE");
u32 inf_ensure(const void *user) {
    (void)user;
    _Bool in = have_login();
    LOG(put(in ? "account: ensure -> ok" : "account: ensure -> refused"));
    return in ? 0 : CANCELLED;
}

EXPORT u32 inf_account_id(u64 *out, const void *user)
    NAME("_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE");
u32 inf_account_id(u64 *out, const void *user) {
    (void)user;
    _Bool in = have_login();
    *out = in ? account_number(login.uid) : 0;
    return in ? 0 : CANCELLED;
}

// The request object stays as the SDK constructed it, empty. The SDK's destructor accepts that.
EXPORT u32 inf_token_start(void *request, const void *user)
    NAME("_ZN2nn7account44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE");
u32 inf_token_start(void *request, const void *user) {
    (void)request, (void)user;
    LOG(put("token: requested"));
    return pass_start() ? 0 : CANCELLED;
}

#if GAME_WAITS_BY_EVENT
EXPORT u32 inf_request_event(void *request, void *event) NAME("_ZN2nn7account12AsyncContext14GetSystemEventEPNS_2os11SystemEventE");
u32 inf_request_event(void *request, void *event) {
    (void)request;
    // The game only looks at the outcome after this event. Waiting here and not signalling later: by then the event, which is
    // the game's own, could be gone.
    pass_wait();
    sdk_event_create(event, 0, 0);  // 0: stays signalled until cleared, as the SDK's own does
    sdk_event_signal(event);
    return 0;
}
#endif

EXPORT u32 inf_request_done(void *request, _Bool *out) NAME("_ZN2nn7account12AsyncContext7HasDoneEPb");
u32 inf_request_done(void *request, _Bool *out) {
    (void)request;
    *out = !pass_pending();
    return 0;
}

EXPORT u32 inf_request_result(void *request) NAME("_ZN2nn7account12AsyncContext9GetResultEv");
u32 inf_request_result(void *request) {
    (void)request;
    return pass_there() ? 0 : CANCELLED;
}

#if GAME_WAITS_BY_EVENT
EXPORT u32 inf_request_cancel(void *request) NAME("_ZN2nn7account12AsyncContext6CancelEv");
u32 inf_request_cancel(void *request) {
    (void)request;
    return 0;
}
#endif

#if GAME_MEMBERSHIP
// The console would open its shop's page about a paid membership here. Infinity has none.
EXPORT u32 inf_membership(const void *user) NAME("_ZN2nn7account40ShowLicenseRequirementsForNetworkServiceERKNS0_10UserHandleE");
u32 inf_membership(const void *user) {
    (void)user;
    LOG(put("account: membership asked"));
    return active ? 0 : CANCELLED;
}
#endif

EXPORT u32 inf_token(u64 *size, char *buffer, u64 capacity, const void *user)
    NAME("_ZN2nn7account37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE");
u32 inf_token(u64 *size, char *buffer, u64 capacity, const void *user) {
    (void)user;
    pass_wait();
    _Bool in = pass_there();
    lock();
    u64 length = in ? pass_size : 0;
    if (length >= capacity) length = 0;  // no token: the game shows its own sign-in error
    if (capacity) {
        memcpy(buffer, pass_token, length);
        buffer[length] = 0;
    }
    unlock();
    *size = length;
    LOG(put("token: asked, room for "), put_number(capacity, 10), put(", gave "), put_number(length, 10));
    return in ? 0 : CANCELLED;
}

// ---- Names ----

// The address to look up in place of the name; NULL when the name is refused.
static const char *resolve(const char *name, char out[16]) {
    log_flush();
    int rule = active ? name_rule(name) : NAME_REFUSED;
    LOG(put("name: "), put(name), put(rule == NAME_REFUSED ? " -> refused" : rule == NAME_NUMERIC ? " -> as is"
        : rule == NAME_SERVER ? " -> server" : " -> NAT check"));
    log_flush();
    if (rule == NAME_REFUSED || (rule == NAME_SERVER && !server.ip)) return 0;
    if (rule == NAME_NUMERIC) return name;
    u32 ip = name_address(server, rule);
    int n = 0;
    for (int shift = 24; shift >= 0; shift -= 8) {
        u32 part = ip >> shift & 255;
        if (part >= 100) out[n++] = (char)('0' + part / 100);
        if (part >= 10) out[n++] = (char)('0' + part / 10 % 10);
        out[n++] = (char)('0' + part % 10);
        out[n++] = shift ? '.' : 0;
    }
    return out;
}

EXPORT int inf_address_info(const char *node, const char *service, const void *hints, void **out)
    NAME("_ZN2nn6socket11GetAddrInfoEPKcS2_PK8addrinfoPPS3_");
int inf_address_info(const char *node, const char *service, const void *hints, void **out) {
    char text[16];
    if (node && !(node = resolve(node, text))) {
        *out = 0;
        return 4;  // EAI_FAIL
    }
    return sdk_address_info(node, service, hints, out);
}

static void *host_by_name(const char *name, const void *options, u64 count) {
    char text[16];
    return name && (name = resolve(name, text)) ? sdk_host_by_name_with(name, options, count) : 0;
}

EXPORT void *inf_host_by_name_with(const char *name, const void *options, u64 count) NAME("nnsocketGetHostByNameWithOptions");
void *inf_host_by_name_with(const char *name, const void *options, u64 count) { return host_by_name(name, options, count); }

#if GAME_OLD_LOOKUP
EXPORT void *inf_host_by_name(const char *name) NAME("_ZN2nn6socket13GetHostByNameEPKc");
void *inf_host_by_name(const char *name) { return host_by_name(name, 0, 0); }
#endif

// ---- Sockets ----

static _Bool is_udp(int fd) {
    int type = 0;
    u32 size = sizeof type;
    return !sdk_get_option(fd, 0xFFFF, 0x1008, &type, &size) && type == 2;  // SOL_SOCKET, SO_TYPE, SOCK_DGRAM
}

// Private, because an exported function that calls another exported one would need a lazy-binding table.
static int do_connect(int fd, const u8 *to, u32 size) {
    Endpoint asked = {0, 0}, real;
    u8 copy[16];
    _Bool known = read_address(to, size, &asked), udp = is_udp(fd);
    real = asked;
    if (udp) {
        if (known && active) nat_out(server, &real);
    } else if (!active || !known || !server.ip || !tcp_out(server, &real)) {
        LOG(put("connect: "), put_address(asked), put(" -> refused"));
        log_flush();
        sdk_set_error(111);  // ECONNREFUSED
        return -1;
    }
    if (!known) return sdk_connect(fd, to, size);
    LOG(put(udp ? "connect (udp): " : "connect: "), put_address(asked), put(" -> "), put_address(real));
    log_flush();
    make_address(copy, real);
    return sdk_connect(fd, copy, sizeof copy);
}

EXPORT int inf_connect(int fd, const u8 *to, u32 size) NAME("_ZN2nn6socket7ConnectEiPK8sockaddrj");
int inf_connect(int fd, const u8 *to, u32 size) { return do_connect(fd, to, size); }

EXPORT int inf_connect_c(int fd, const u8 *to, u32 size) NAME("nnsocketConnect");
int inf_connect_c(int fd, const u8 *to, u32 size) { return do_connect(fd, to, size); }

// Each address once per direction and outcome: who the game plays with, and who can't be reached.
static void log_peer(_Bool out, Endpoint peer, i64 result) {
    static struct { Endpoint peer; u8 kind; } seen[48];
    static u32 count;
    u8 kind = (u8)(1 + out * 2 + (result < 0));
    for (u32 i = 0; i < count; i++) if (seen[i].kind == kind && seen[i].peer.ip == peer.ip && seen[i].peer.port == peer.port) return;
    if (!log_begin()) return;  // busy: the next packet tries again
    if (count < sizeof seen / sizeof *seen) {
        seen[count].peer = peer, seen[count].kind = kind, count++;
        put_number(++log_line, 10), put(out ? " udp: to " : " udp: from "), put_address(peer);
        if (result < 0) put(" failed");
        else put(", "), put_number((u64)result, 10), put(" bytes");
        put("\n");
    }
    __atomic_clear(&log_busy, __ATOMIC_RELEASE);
    log_flush();
}

#if GAME_RELAY
// ---- Players that can't reach each other (relay.h) ----

i64 sdk_tick(void) NAME("_ZN2nn2os13GetSystemTickEv");  // 19.2 million a second
static i64 relay_now(void) { return sdk_tick() / 19200; }
static _Bool relay_lock;
static void relay_enter(void) { while (__atomic_test_and_set(&relay_lock, __ATOMIC_ACQUIRE)) sdk_sleep(10000); }
static void relay_leave(void) { __atomic_clear(&relay_lock, __ATOMIC_RELEASE); }

// Room for a packet with its head. The game's own is for exactly its largest packet, and the stack of its thread is not ours.
typedef struct { u8 bytes[RELAY_HEAD + RELAY_LARGEST]; _Bool busy; } RelayRoom;
static RelayRoom relay_rooms[4];
static RelayRoom *relay_room(void) {
    for (u32 i = 0; i < sizeof relay_rooms / sizeof *relay_rooms; i++)
        if (!__atomic_test_and_set(&relay_rooms[i].busy, __ATOMIC_ACQUIRE)) return &relay_rooms[i];
    return 0;
}

static i64 relay_out(int fd, const void *data, u64 size, int flags) {
    u8 to[16];
    Endpoint e = {SERVER_INSIDE, LOBBY_PORT};
    nat_out(server, &e), make_address(to, e);
    return sdk_send_to(fd, data, size, flags, to, sizeof to);
}

// Sends the packet through the server if this player needs that. Returns whether it did; the game's own answer is in `sent`.
static _Bool relay_send(int fd, const void *data, u64 size, int flags, Endpoint to, i64 *sent) {
    if (size > RELAY_LARGEST) return 0;
    relay_enter();
    const int through = relay_through(fd, to, relay_now());
    relay_leave();
    if (!through) return 0;
    if (through == 2) LOG(put("relay: no answer from "), put_address(to), put(", through the server from now on"));
    RelayRoom *room = relay_room();
    *sent = (i64)size;
    if (!room) return 1;  // lost on the way, as any packet may be
    relay_head(room->bytes, to);
    memcpy(room->bytes + RELAY_HEAD, data, size);
    const i64 result = relay_out(fd, room->bytes, size + RELAY_HEAD, flags);
    __atomic_clear(&room->busy, __ATOMIC_RELEASE);
    if (result < 0) *sent = result;
    return 1;
}

// Receives as the game would. A packet that came through the server looks as if it came from the player who sent it.
static i64 relay_receive(int fd, void *data, u64 size, int flags, u8 *from, u32 *from_size) {
    static const u8 keep[RELAY_HEAD] = {'D', '3', 'R', '1'};
    relay_enter();
    const _Bool silent = relay_silent(fd, relay_now());
    relay_leave();
    if (silent) relay_out(fd, keep, sizeof keep, 0);  // (the game asks for packets all the time)
    RelayRoom *room = !flags && from && from_size && size <= RELAY_LARGEST ? relay_room() : 0;
    if (!room) return sdk_receive_from(fd, data, size, flags, from, from_size);
    i64 got = sdk_receive_from(fd, room->bytes, size + RELAY_HEAD, flags, from, from_size);
    const u8 *packet = room->bytes;
    Endpoint sender, player;
    if (got > 0 && read_address(from, *from_size, &sender)) {
        Endpoint inside = sender;
        const _Bool ours = nat_in(server, &inside, room->bytes, got), relayed = ours && relay_from(room->bytes, got, &player);
        if (relayed) packet += RELAY_HEAD, got -= RELAY_HEAD, put_sender(from, player);
        if (relayed || !ours) {
            relay_enter();
            const _Bool changes = relay_heard(fd, relayed ? player : sender, relayed, relay_now());
            relay_leave();
            if (changes) LOG(put("relay: "), put_address(player), put(" sends through the server, so we do too"));
        }
    }
    if (got > (i64)size) got = (i64)size;
    if (got > 0) memcpy(data, packet, (u64)got);
    __atomic_clear(&room->busy, __ATOMIC_RELEASE);
    return got;
}
#endif

EXPORT i64 inf_send_to(int fd, const void *data, u64 size, int flags, const u8 *to, u32 to_size)
    NAME("_ZN2nn6socket6SendToEiPKvmiPK8sockaddrj");
i64 inf_send_to(int fd, const void *data, u64 size, int flags, const u8 *to, u32 to_size) {
    Endpoint real;
    if (!active || !read_address(to, to_size, &real)) return sdk_send_to(fd, data, size, flags, to, to_size);
    u8 copy[16];
    const _Bool ours = nat_out(server, &real);
    if (ours) make_address(copy, real), to = copy, to_size = sizeof copy;
#if GAME_RELAY
    i64 through;
    if (!ours && relay_send(fd, data, size, flags, real, &through)) return through;
    if (ours) relay_enter(), relay_talked(fd, relay_now()), relay_leave();
#endif
    i64 sent = sdk_send_to(fd, data, size, flags, to, to_size);
    if (sent < 0) {
        int error = sdk_get_error();  // logging sends a packet of its own, and the game must still see its own error
        log_peer(1, real, sent);
        sdk_set_error(error);
    } else log_peer(1, real, sent);
    return sent;
}

EXPORT i64 inf_receive_from(int fd, void *data, u64 size, int flags, u8 *from, u32 *from_size)
    NAME("_ZN2nn6socket8RecvFromEiPvmiP8sockaddrPj");
i64 inf_receive_from(int fd, void *data, u64 size, int flags, u8 *from, u32 *from_size) {
#if GAME_RELAY
    i64 got = active ? relay_receive(fd, data, size, flags, from, from_size) : sdk_receive_from(fd, data, size, flags, from, from_size);
#else
    i64 got = sdk_receive_from(fd, data, size, flags, from, from_size);
#endif
    Endpoint sender;
    if (!active || got <= 0 || !from || !from_size || !read_address(from, *from_size, &sender)) return got;
    log_peer(0, sender, got);
    if (nat_in(server, &sender, data, got)) put_sender(from, sender);
    return got;
}

// ---- TLS: the server's own certificate authority and name, for the game's connections only ----

EXPORT u32 inf_tls_create(void *connection, void *context) NAME("nnsslConnectionCreate");
u32 inf_tls_create(void *connection, void *context) {
    // Imported for every connection: an ID can come back for a new context after the old one is destroyed, so "seen
    // before" proves nothing. A context takes 71 imports at most; a refusal is fine if this ID took one earlier.
    static u64 trusted[8];
    static u32 next;
    if (!active || !authority_size) return CANCELLED;
    log_settled = 1;  // the game has a TCP connection by now
    u64 context_id = *(const u64 *)context, id;
    _Bool seen = 0;
    for (int i = 0; i < 8; i++) seen |= context_id && trusted[i] == context_id;
    lock();
    u32 result = sdk_context_trust(context, &id, authority, authority_size, 1);  // 1: PEM
    unlock();
    LOG(put("tls: trust the server's authority -> 0x"), put_number(result, 16));
    log_flush();
    if (result && !seen) return result;
    if (!seen) trusted[next++ % 8] = context_id;
    sdk_connection_construct(connection);
    return sdk_connection_create(connection, context);
}

EXPORT u32 inf_tls_host(void *connection, const char *name, u32 size) NAME("nnsslConnectionSetHostName");
u32 inf_tls_host(void *connection, const char *name, u32 size) {
    (void)name, (void)size;
    u32 result = sdk_connection_host(connection, certificate_name, sizeof certificate_name - 1);
    if (result) LOG(put("tls: name failed 0x"), put_number(result, 16));
    return result;
}

EXPORT u32 inf_tls_handshake(void *connection, u32 *size, u32 *count)
    NAME("nnsslConnectionDoHandshakeWithCertBuffer");
u32 inf_tls_handshake(void *connection, u32 *size, u32 *count) {
    u32 result = sdk_connection_handshake(connection, size, count);
    if (result != 0x1987B) {  // 2123-0204: not finished yet
        LOG(put("tls: handshake "), put(result ? "failed 0x" : "ok 0x"), put_number(result, 16));
        log_flush();
    }
    return result;
}

__attribute__((used)) void _init(void) {
    active = known_game(game_main, game_malloc, game_third);
    LOG(put(active ? "module: loaded, game " GAME_VERSION : "module: loaded, but not in game " GAME_VERSION ": staying offline"));
}
__attribute__((used)) void _fini(void) {}
