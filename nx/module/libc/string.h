// SPDX-License-Identifier: GPL-3.0-or-later
// All that BearSSL needs of a C library. signin.c has the functions themselves.
#pragma once
#include <stddef.h>
void *memcpy(void *to, const void *from, size_t size);
void *memmove(void *to, const void *from, size_t size);
void *memset(void *to, int value, size_t size);
int memcmp(const void *a, const void *b, size_t size);
size_t strlen(const char *s);
