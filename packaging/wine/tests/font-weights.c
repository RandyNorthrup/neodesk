/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells which style of a font a program gets for each weight, and when Windows makes the letters bolder itself.
 * Used by windows-answers.py. The fonts are copies of Tahoma with other names, in a folder for temporary files.
 */
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

struct style {
    int weight, bold, italic;
};

/* The 64-bit and the 32-bit program run at the same time and have fonts of their own. */
static const char NAME[] = {sizeof(void *) == 8 ? 'P' : 'Q', 'p', 0};

/* in the order in which they are added */
static const struct style FAMILIES[][4] = {
    {{300, 0, 0}},
    {{600, 0, 0}},
    {{900, 1, 0}},
    {{400, 0, 0}, {700, 1, 0}},
    {{700, 1, 0}, {400, 0, 0}},
    {{300, 0, 0}, {400, 0, 0}},
    {{400, 0, 0}, {600, 0, 0}},
    {{400, 0, 0}, {900, 1, 0}},
    {{400, 0, 0}, {700, 1, 0}, {400, 0, 1}},
    {{400, 0, 0}, {700, 1, 0}, {400, 0, 1}, {700, 1, 1}},
};

static void put16(BYTE *at, DWORD value)
{
    at[0] = (BYTE)(value >> 8);
    at[1] = (BYTE)value;
}

static void put32(BYTE *at, DWORD value)
{
    put16(at, value >> 16);
    put16(at + 2, value & 0xffff);
}

static DWORD get16(const BYTE *at)
{
    return at[0] << 8 | at[1];
}

static DWORD get32(const BYTE *at)
{
    return get16(at) << 16 | get16(at + 2);
}

/* Write a table of names in US English for Windows and return its size. */
static DWORD make_names(BYTE *table, const struct style *style)
{
    static const char *const STYLES[] = {"Regular", "Bold", "Italic", "Bold Italic"};
    char full[32];
    const char *names[] = {NAME, STYLES[style->bold | style->italic << 1], full, full, "Version 1.0", full};
    DWORD count = ARRAYSIZE(names), text = 0, i, j;
    BYTE *texts = table + 6 + 12 * count;

    sprintf(full, "%s%d%s", NAME, style->weight, style->italic ? "Italic" : "");
    put16(table, 0);
    put16(table + 2, count);
    put16(table + 4, 6 + 12 * count);
    for (i = 0; i < count; i++) {
        BYTE *record = table + 6 + 12 * i;
        DWORD length = (DWORD)strlen(names[i]);

        put16(record, 3);
        put16(record + 2, 1);
        put16(record + 4, 0x409);
        put16(record + 6, i + 1);
        put16(record + 8, 2 * length);
        put16(record + 10, text);
        for (j = 0; j < length; j++) put16(texts + text + 2 * j, (BYTE)names[i][j]);
        text += 2 * length;
    }
    return 6 + 12 * count + text;
}

/* Make a font with this style from another font. The new names are at the end of the file. The version is the number. */
static DWORD make_font(BYTE *made, const BYTE *font, DWORD size, const struct style *style, int number)
{
    DWORD end = (size + 3) & ~3u, i;

    memset(made + size, 0, end - size);
    memcpy(made, font, size);
    for (i = 0; i < get16(font + 4); i++) {
        BYTE *entry = made + 12 + 16 * i, *table = made + get32(entry + 8);

        if (!memcmp(entry, "OS/2", 4)) {
            put16(table + 4, style->weight);
            put16(table + 62, style->bold << 5 | style->italic | (style->bold || style->italic ? 0 : 0x40));
        } else if (!memcmp(entry, "head", 4)) {
            put32(table + 4, number << 16);
            put16(table + 44, style->bold | style->italic << 1);
        } else if (!memcmp(entry, "name", 4)) {
            put32(entry + 8, end);
            put32(entry + 12, make_names(made + end, style));
            size = end + get32(entry + 12);
        }
    }
    return size;
}

static void print_style(const struct style *style)
{
    printf("%d%s%s", style->weight, style->bold ? "b" : "", style->italic ? "i" : "");
}

/* Ask for a font and print which one it is, and the weight that the program is told, if that is not the last one. */
static void show(HDC dc, const struct style *family, int weight, BOOL italic, int *last)
{
    HGDIOBJ old;
    BYTE head[8] = {0};
    TEXTMETRICW metrics;
    WCHAR name[8];
    int found;

    swprintf(name, ARRAYSIZE(name), L"%hs", NAME);
    old = SelectObject(dc, CreateFontW(-20, 0, 0, 0, weight, italic, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name));
    GetTextMetricsW(dc, &metrics);
    GetFontData(dc, 0x64616568, 0, head, sizeof(head)); /* "head" */
    found = head[5] << 16 | metrics.tmWeight << 1 | !!metrics.tmItalic;
    if (found != *last && head[5] < 4) {
        printf(" %d:", weight);
        print_style(&family[head[5]]);
        printf("/%ld%s", metrics.tmWeight, metrics.tmItalic ? "i" : "");
    }
    *last = found;
    DeleteObject(SelectObject(dc, old));
}

/* The weights from which on the font changes, and weights that no program should ask for. */
static void show_weights(const struct style *family)
{
    static const int unusual[] = {0, -1, -1000, INT_MIN, 2000, 29500000, INT_MAX};
    HDC dc = CreateCompatibleDC(NULL);
    int weight, italic, last;
    size_t i;

    for (italic = 0; italic < 2; italic++) {
        printf(italic ? "  italic " : "  upright");
        for (last = -1, weight = 1; weight <= 1100; weight++) show(dc, family, weight, italic, &last);
        printf("\n");
    }
    printf("  unusual");
    for (last = -1, i = 0; i < ARRAYSIZE(unusual); i++) show(dc, family, unusual[i], FALSE, &last);
    printf("\n");
    DeleteDC(dc);
}

int main(void)
{
    HDC dc = CreateCompatibleDC(NULL);
    WCHAR folder[MAX_PATH], paths[4][MAX_PATH + 32];
    DWORD size, written;
    BYTE *data, *made;
    size_t i;
    int j;

    SelectObject(dc, CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size)) || GetFontData(dc, 0, 0, data, size) != size) return 1;
    if (!(made = malloc(size + 4096))) return 1;
    GetTempPathW(MAX_PATH, folder);

    for (i = 0; i < ARRAYSIZE(FAMILIES); i++) {
        const struct style *family = FAMILIES[i];

        for (j = 0; j < 4 && family[j].weight; j++) {
            DWORD length = make_font(made, data, size, &family[j], j);
            HANDLE file;

            swprintf(paths[j], ARRAYSIZE(paths[j]), L"%ls%hs weight %d.ttf", folder, NAME, j);
            file = CreateFileW(paths[j], GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
            WriteFile(file, made, length, &written, NULL);
            CloseHandle(file);
            if (AddFontResourceExW(paths[j], FR_PRIVATE, NULL) != 1) printf("not added ");
            print_style(&family[j]);
            printf(j < 3 && family[j + 1].weight ? " " : "\n");
        }
        show_weights(family);
        while (j--) {
            RemoveFontResourceExW(paths[j], FR_PRIVATE, NULL);
            DeleteFileW(paths[j]);
        }
    }
    return 0;
}
