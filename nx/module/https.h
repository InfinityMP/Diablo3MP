// SPDX-License-Identifier: GPL-3.0-or-later
// HTTPS from inside the game straight to Infinity's own web servers and the one that the player chose. Included by signin.c, after the SDK's functions.
//
// BearSSL (bearssl/) does the TLS: 1.2 with forward secrecy only. The server must show a certificate for its name from one of the
// authorities in inf_roots.h (made by tools/build_module.py from roots.pem), valid by the console's clock. There is no way
// around that check. One connection at a time, kept open: a new one costs the console a lot of arithmetic, and the seat's
// heartbeat comes in the middle of a race. Nothing here waits inside a call to the network, which the game shares with us.
#pragma once
#include "bearssl.h"
#include "dns.h"
#include "inf_roots.h"

#define WEB_PAUSE (20 * MILLISECOND)

int sdk_fcntl(int fd, int command, ...) NAME("nnsocketFcntl");
int sdk_poll(void *polls, u64 count, int milliseconds) NAME("nnsocketPoll");
void sdk_random(void *to, u64 size) NAME("_ZN2nn6crypto36GenerateCryptographicallyRandomBytesEPvm");
_Bool sdk_time_ready(void) NAME("_ZN2nn4time13IsInitializedEv");
u32 sdk_time_start(void) NAME("_ZN2nn4time10InitializeEv");  // counts its users, so the game may still start it itself
u32 sdk_time_now(i64 *seconds) NAME("_ZN2nn4time23StandardUserSystemClock14GetCurrentTimeEPNS0_9PosixTimeE");
u32 sdk_ip_config(u8 ip[4], u8 mask[4], u8 router[4], u8 dns[4], u8 dns2[4]) NAME("_ZN2nn4nifm22GetCurrentIpConfigInfoEP7in_addrS2_S2_S2_S2_");

static struct {
    br_ssl_client_context client;
    br_x509_minimal_context chain;
    u8 room[BR_SSL_BUFSIZE_MONO];
} web;
static int web_socket = -1;

static void web_close(void) {
    if (web_socket >= 0) sdk_close(web_socket);
    web_socket = -1, web_site = 0;
    memset(&web, 0, sizeof web);
}

// The server's address: asked of the player's router and of public name servers, for those servers' names only. The console's
// setting is not used. Nobody answers: the address that the server had when this module was built, 0 without one.
static u32 web_find(const Site *site) {
    const char *end = site->name;
    while (end[0] && end[1]) end++;
    if (*end >= '0' && *end <= '9') return site->built_in;  // a number is no name
    static u8 question[300], answer[DNS_ROOM];
    u8 random[2] = {0}, own[4], mask[4], router[4] = {0}, dns[4], dns2[4], to[16], from[16];
    u32 found = 0;
    sdk_random(random, sizeof random);
    const u32 asked = dns_question(site->name, (u32)random[0] << 8 | random[1], question, sizeof question);
    const u32 home = sdk_ip_config(own, mask, router, dns, dns2) ? 0 : (u32)router[0] << 24 | (u32)router[1] << 16 | (u32)router[2] << 8 | router[3];
    const int fd = asked ? sdk_socket(2, 2, 17) : -1;
    for (u32 turn = 0; fd >= 0 && !found && turn < 150; turn++) {  // 3 s
        if (turn % 50 == 0) {  // again every second: a packet can get lost
            for (u32 i = 0; i < DNS_PUBLIC; i++) make_address(to, (Endpoint){dns_public[i].ip, dns_public[i].port}), sdk_send_to(fd, question, asked, 0, to, sizeof to);
            if (home) make_address(to, (Endpoint){home, DNS_PORT}), sdk_send_to(fd, question, asked, 0, to, sizeof to);
        }
        u32 from_size = sizeof from;
        const i64 n = sdk_receive_from(fd, answer, sizeof answer, 0x80, from, &from_size);  // MSG_DONTWAIT
        if (n > 0 && n <= (i64)sizeof answer) found = dns_address(question, asked, answer, (u32)n);
        else sdk_sleep(WEB_PAUSE);
    }
    if (fd >= 0) sdk_close(fd);
    LOG(put("web: "), put(site->name), put(" is at "), put_address((Endpoint){found ? found : site->built_in, site->port}), put(found ? "" : site->built_in ? ", as built in" : ": nobody knows it"));
    return found ? found : site->built_in;
}

static int web_connect(Endpoint e) {
    struct { int fd; short wanted, happened; } p = {sdk_socket(2, 1, 6), 4, 0};  // 4: it can be written to
    u8 to[16];
    const int yes = 1;
    int error = 0;
    u32 size = sizeof error;
    if (p.fd < 0) return -1;
    if (!e.ip) return sdk_close(p.fd), -1;
    make_address(to, e);
    sdk_set_option(p.fd, 6, 1, &yes, sizeof yes);  // TCP_NODELAY
    if (sdk_fcntl(p.fd, 4, 0x800) >= 0) {  // F_SETFL, O_NONBLOCK, as the games themselves do
        if (!sdk_connect(p.fd, to, sizeof to)) return p.fd;
        for (u32 turn = 0; sdk_get_error() == 115 && turn < 400; turn++) {  // EINPROGRESS; 8 s
            if (sdk_poll(&p, 1, 0) > 0) {
                if (!sdk_get_option(p.fd, 0xFFFF, 0x1007, &error, &size) && !error) return p.fd;  // SO_ERROR
                break;
            }
            sdk_sleep(WEB_PAUSE);
            sdk_set_error(115);  // (the calls between may have left their own)
        }
    }
    sdk_close(p.fd);
    return -1;
}

// Moves the connection on until `wanted` (BR_SSL_SENDAPP or BR_SSL_RECVAPP) is possible. 0: it is over, or 10 s passed in silence.
static _Bool web_run(u32 wanted) {
    br_ssl_engine_context *e = &web.client.eng;
    for (u32 silent = 0; silent < 500;) {
        const u32 state = br_ssl_engine_current_state(e);
        size_t size = 0;
        i64 n;
        if (state & BR_SSL_CLOSED) return 0;
        if (state & BR_SSL_SENDREC) {
            const u8 *from = br_ssl_engine_sendrec_buf(e, &size);
            if ((n = sdk_send(web_socket, from, size, 0x80)) > 0) br_ssl_engine_sendrec_ack(e, (size_t)n);
        } else if (state & wanted) return 1;
        else if (state & BR_SSL_RECVREC) {
            u8 *to = br_ssl_engine_recvrec_buf(e, &size);
            if ((n = sdk_receive(web_socket, to, size, 0x80)) > 0) br_ssl_engine_recvrec_ack(e, (size_t)n);
            else if (!n) return 0;  // gone without a goodbye
        } else return 0;
        if (n > 0) { silent = 0; continue; }
        if (sdk_get_error() != 11) return 0;  // EAGAIN: nothing yet
        silent++, sdk_sleep(WEB_PAUSE);
    }
    return 0;
}

static _Bool web_open(const Site *site) {
    static const u16 suites[] = {BR_TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, BR_TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
                                 BR_TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256, BR_TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
                                 BR_TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384, BR_TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384};
    static const struct { int id; const br_hash_class *hash; } hashes[] = {
        {br_sha256_ID, &br_sha256_vtable}, {br_sha384_ID, &br_sha384_vtable}, {br_sha512_ID, &br_sha512_vtable}};
    br_ssl_engine_context *e = &web.client.eng;
    u8 random[48];
    i64 now = 0;
    web_close();
    if (!sdk_time_ready()) sdk_time_start();
    if (sdk_time_now(&now) || now < 0) now = 0;  // without a clock every certificate is refused
    if ((web_socket = web_connect((Endpoint){web_find(site), site->port})) < 0) {
        LOG(put("web: no connection to "), put(site->name));
        return 0;
    }
    br_ssl_client_zero(&web.client);
    br_ssl_engine_set_versions(e, BR_TLS12, BR_TLS12);
    br_ssl_engine_set_suites(e, suites, sizeof suites / sizeof *suites);
    br_ssl_engine_set_default_rsavrfy(e);
    br_ssl_engine_set_default_ecdsa(e);
    br_ssl_engine_set_default_aes_gcm(e);
    br_ssl_engine_set_default_chapol(e);
    br_ssl_engine_set_prf_sha256(e, &br_tls12_sha256_prf);
    br_ssl_engine_set_prf_sha384(e, &br_tls12_sha384_prf);
    br_x509_minimal_init(&web.chain, &br_sha256_vtable, web_roots, sizeof web_roots / sizeof *web_roots);
    br_x509_minimal_set_rsa(&web.chain, br_ssl_engine_get_rsavrfy(e));
    br_x509_minimal_set_ecdsa(&web.chain, br_ssl_engine_get_ec(e), br_ssl_engine_get_ecdsa(e));
    br_x509_minimal_set_minrsa(&web.chain, 256);  // 2048 bits
    for (u32 i = 0; i < sizeof hashes / sizeof *hashes; i++) {
        br_ssl_engine_set_hash(e, hashes[i].id, hashes[i].hash);
        br_x509_minimal_set_hash(&web.chain, hashes[i].id, hashes[i].hash);
    }
    br_x509_minimal_set_time(&web.chain, (u32)(now / 86400 + 719528), (u32)(now % 86400));  // days since the year 0
    br_ssl_engine_set_x509(e, &web.chain.vtable);
    br_ssl_engine_set_buffer(e, web.room, sizeof web.room, 0);
    sdk_random(random, sizeof random);
    br_ssl_engine_inject_entropy(e, random, sizeof random);
    memset(random, 0, sizeof random);
    if (br_ssl_client_reset(&web.client, site->name, 0) && web_run(BR_SSL_SENDAPP)) return web_site = site, 1;
    const int error = br_ssl_engine_last_error(e);
    LOG(put("web: "), put(site->name), put(error == BR_ERR_X509_EXPIRED ? " isn't accepted: look at the console's date and time" : " isn't accepted: "),
        error == BR_ERR_X509_EXPIRED ? (void)0 : put_number((u64)error, 10));
    web_close();
    return 0;
}

static _Bool web_write(const char *text, u32 size) {
    br_ssl_engine_context *e = &web.client.eng;
    while (size) {
        size_t room = 0;
        if (!web_run(BR_SSL_SENDAPP)) return 0;
        u8 *to = br_ssl_engine_sendapp_buf(e, &room);
        const u32 n = room < size ? (u32)room : size;
        memcpy(to, text, n);
        br_ssl_engine_sendapp_ack(e, n);
        text += n, size -= n;
    }
    br_ssl_engine_flush(e, 0);
    return 1;
}

// The next bytes of an answer. 0: the server said that this was all. -1: it broke off.
static int web_read(char *to, u32 room) {
    br_ssl_engine_context *e = &web.client.eng;
    size_t size = 0;
    if (!web_run(BR_SSL_RECVAPP)) return br_ssl_engine_current_state(e) & BR_SSL_CLOSED && !br_ssl_engine_last_error(e) ? 0 : -1;
    const u8 *from = br_ssl_engine_recvapp_buf(e, &size);
    const u32 n = size < room ? (u32)size : room;
    memcpy(to, from, n);
    br_ssl_engine_recvapp_ack(e, n);
    return n ? (int)n : -1;
}
