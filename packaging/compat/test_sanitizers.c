// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/*
 * Dynamic analysis (AddressSanitizer + UndefinedBehaviorSanitizer) verification harness
 * for NeoDesk OS native C utility algorithms (UTF-16 command-line argument splitting,
 * HCI H4 packet framing bounds, and constant-time digest comparison).
 *
 * Compiled and executed on every CI run via `just sanitizers` with:
 *   clang -O2 -g -fsanitize=address,undefined -fno-omit-frame-pointer \
 *         -fstack-protector-strong -D_FORTIFY_SOURCE=2 -Wall -Wextra -Werror
 */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int ct_memeq(const uint8_t *a, const uint8_t *b, size_t n)
{
    uint8_t diff = 0;
    for (size_t i = 0; i < n; i++) {
        diff |= (uint8_t)(a[i] ^ b[i]);
    }
    return diff == 0;
}

static size_t u16_len(const uint16_t *s)
{
    size_t n = 0;
    while (s && s[n] != 0) n++;
    return n;
}

static void u16_append_bounded(uint16_t *dst, size_t cap, const uint16_t *src)
{
    if (!dst || cap == 0 || !src) return;
    size_t len = u16_len(dst);
    if (len >= cap) return;
    size_t i = 0;
    while (src[i] != 0 && len + i + 1 < cap) {
        dst[len + i] = src[i];
        i++;
    }
    dst[len + i] = 0;
}

static const uint16_t *u16_skip_argv0(const uint16_t *cmd)
{
    if (!cmd) return NULL;
    while (*cmd == ' ' || *cmd == '\t') cmd++;
    if (*cmd == '"') {
        cmd++;
        while (*cmd && *cmd != '"') cmd++;
        if (*cmd == '"') cmd++;
    } else {
        while (*cmd && *cmd != ' ' && *cmd != '\t') cmd++;
    }
    while (*cmd == ' ' || *cmd == '\t') cmd++;
    return cmd;
}

static int validate_h4_frame(const uint8_t *buf, size_t len, size_t *out_total)
{
    if (!buf || len < 1 || !out_total) return 0;
    uint8_t ptype = buf[0];
    if (ptype == 0x01) { /* HCI Command: 1 + 3 + param_len */
        if (len < 4) return 0;
        size_t total = 4u + (size_t)buf[3];
        if (total > len) return 0;
        *out_total = total;
        return 1;
    }
    if (ptype == 0x02) { /* HCI ACL: 1 + 4 + data_len(u16 le) */
        if (len < 5) return 0;
        size_t payload = (size_t)buf[3] | ((size_t)buf[4] << 8);
        size_t total = 5u + payload;
        if (total > len) return 0;
        *out_total = total;
        return 1;
    }
    if (ptype == 0x04) { /* HCI Event: 1 + 2 + param_len */
        if (len < 3) return 0;
        size_t total = 3u + (size_t)buf[2];
        if (total > len) return 0;
        *out_total = total;
        return 1;
    }
    return 0;
}

int main(void)
{
    /* 1. Constant-time comparison checks under ASan/UBSan. */
    uint8_t d1[32], d2[32];
    memset(d1, 0xA5, sizeof(d1));
    memset(d2, 0xA5, sizeof(d2));
    assert(ct_memeq(d1, d2, sizeof(d1)) == 1);
    d2[31] ^= 0x01;
    assert(ct_memeq(d1, d2, sizeof(d1)) == 0);

    /* 2. Bounded UTF-16 bridge argument forwarding (mirrors pkgmgr_bridge.c). */
    const uint16_t cmd_quoted[] = {'"', 'C', ':', '\\', 'w', 'i', 'n', 'g', 'e', 't', '.', 'e', 'x', 'e', '"', ' ', '-', '-', 'v', 'e', 'r', 0};
    const uint16_t *rest = u16_skip_argv0(cmd_quoted);
    assert(rest != NULL && rest[0] == '-' && rest[1] == '-' && rest[2] == 'v');

    uint16_t *small = (uint16_t *)calloc(8, sizeof(uint16_t));
    assert(small != NULL);
    u16_append_bounded(small, 8, cmd_quoted);
    assert(u16_len(small) == 7);
    assert(small[7] == 0);
    free(small);

    /* 3. H4 HCI packet bounds checks across valid & truncated frames. */
    uint8_t hci_cmd[6] = {0x01, 0x03, 0x0C, 0x02, 0xAA, 0xBB};
    size_t total = 0;
    assert(validate_h4_frame(hci_cmd, sizeof(hci_cmd), &total) == 1);
    assert(total == 6);
    assert(validate_h4_frame(hci_cmd, 5, &total) == 0); /* truncated */

    uint8_t hci_acl[7] = {0x02, 0x40, 0x20, 0x02, 0x00, 0xDE, 0xAD};
    assert(validate_h4_frame(hci_acl, sizeof(hci_acl), &total) == 1);
    assert(total == 7);
    assert(validate_h4_frame(hci_acl, 6, &total) == 0);

    uint8_t hci_evt[5] = {0x04, 0x0E, 0x02, 0x01, 0x00};
    assert(validate_h4_frame(hci_evt, sizeof(hci_evt), &total) == 1);
    assert(total == 5);

    puts("neodesk C ASan+UBSan sanitizer checks passed");
    return 0;
}
