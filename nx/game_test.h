// SPDX-License-Identifier: GPL-3.0-or-later
// This game's part of the SDK's tests: the token must be the one that the PC mod makes and the server reads.
static void game_token_test(const char *token) {
    static char inside[4096], text[2000];
    const char *rest = token;
    while (*rest && *rest != '.') rest++;
    Text t = text_in(inside, sizeof inside);
    add(&t, "nplnid1"), add(&t, rest);  // (so that read_pass reads its middle)
    CHECK(times(token, ".") == 2 && read_pass(inside, text, sizeof text) && skip(text, "{\"iss\":\"https://"));
    CHECK(contains(text, "\"sub\":\"08123456789abcd8\",\"aud\":\"01001b300b9be000\"") && contains(text, "\"iat\":1700000000,\"exp\":1700010800,"));
    CHECK(contains(text, "\"d3mp_identity\":\"nplnid1.") && contains(text, ".SECRET-SIGNATURE\",\"d3mp_guest\":0}"));
}
