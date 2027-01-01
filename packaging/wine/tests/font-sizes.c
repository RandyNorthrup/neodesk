/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells what a program learns about the size of a font: the numbers in its tables, the lines and letters for a height,
 * and the widths. Used by windows-answers.py. The fonts are copies of Tahoma with other numbers, in a folder for
 * temporary files. Their widths are only shown where the instructions of the letters have no say.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

#define EM 2048
#define MAX_TABLES 40
#define SCALED 0x0009 /* flags of a font whose widths follow the height exactly, */
#define WHOLE 0x0019  /* and of one with the widths of whole letter sizes */

struct font {
    int up, down; /* the design height of a line */
    WORD flags;
    int first, last, gap; /* sizes in the table with line heights; each gap-th one is left out */
    int linear;           /* size from which on the letters have exact widths */
    int recorded;         /* size with a list of widths */
};

struct table {
    char tag[5];
    const BYTE *data;
    DWORD size;
};

/* The 64-bit and the 32-bit program run at the same time and have fonts of their own. */
static const char NAME[] = {sizeof(void *) == 8 ? 'P' : 'Q', 's', 'z', 0};

static const struct font FONTS[] = {
    {2049, 423, SCALED, 0, 0, 0, 0, 0},   {1900, 700, WHOLE, 8, 100, 0, 0, 0},  {1900, 700, WHOLE, 4, 60, 5, 0, 0},
    {2300, 500, WHOLE, 255, 255, 0, 0, 0}, {1500, 400, WHOLE, 0, 0, 0, 20, 31}, {1800, 0, SCALED, 7, 254, 0, 0, 0},
};

static const int HEIGHTS[] = {0,  1,  2,  3,  5,  8,  9,  10,  11,  12,  13,  14,  15,  16,  17,  18,  19,  20,
                              21, 22, 23, 24, 25, 26, 27, 28,  29,  30,  31,  32,  35,  36,  37,  38,  44,  57,
                              58, 75, 76, 77, 80, 99, 100, 130, 254, 255, 256, 300, -1,  -2,  -8,  -12, -31, -254};

static void put16(BYTE *at, int value)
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

static int compare_tags(const void *left, const void *right)
{
    return memcmp(left, right, 4);
}

static void put_words(BYTE *at, const int *values, int count)
{
    int i;

    for (i = 0; i < count; i++) put16(at + 2 * i, values[i]);
}

/* Write the family name in US English for Windows, also as style, full name, and so on, and return the size. */
static DWORD make_name(BYTE *table, int number)
{
    static const int IDS[] = {1, 2, 3, 4, 6};
    const int count = ARRAYSIZE(IDS);
    BYTE *text = table + 6 + 12 * count;
    char name[8];
    int length = sprintf(name, "%s%d", NAME, number), i;

    put_words(table, (const int[]){0, count, 6 + 12 * count}, 3);
    for (i = 0; i < count; i++)
        put_words(table + 6 + 12 * i, (const int[]){3, 1, 0x409, IDS[i], 2 * length, 0}, 6);
    for (i = 0; i < length; i++) put16(text + 2 * i, name[i]);
    return 6 + 12 * count + 2 * length;
}

static DWORD make_line_heights(BYTE *table, const struct font *font)
{
    int size, count = 0;
    BYTE *group = table + 12;

    memset(table, 0, 12);
    put_words(table, (const int[]){1, 1, 1}, 3);
    table[6] = 1;
    put16(table + 10, 12);
    for (size = font->first; size <= font->last; size++) {
        int up = MulDiv(font->up, size, EM) + (size % 3 == 0), down = MulDiv(font->down, size, EM);

        if (font->gap && size % font->gap == 0) continue;
        put_words(group + 4 + 6 * count++, (const int[]){size, up, -down}, 3);
    }
    put16(group, count);
    group[2] = (BYTE)font->first;
    group[3] = (BYTE)font->last;
    return 12 + 4 + 6 * count;
}

/* Copy a font with other numbers. The letters are the glyphs of H and e. */
static DWORD make_font(BYTE *made, const BYTE *base, const struct font *font, int number, const WORD *letters)
{
    /* what is made anew here, the signature, and letters that are pictures in the Tahoma of Wine or Windows */
    static const char *const LEFT_OUT[] = {"VDMX", "hdmx", "LTSH", "name", "DSIG", "EBDT", "EBLC", "bdat", "bloc"};
    static BYTE name[256], lines[2048], linear[0x10004], record[0x1000c], numbers[4][256], widths[0x40000];
    struct table tables[MAX_TABLES];
    int count = 0, copies = 0, glyphs = 0, i, j;
    DWORD end;

    for (i = 0; i < (int)get16(base + 4) && count < MAX_TABLES - 4; i++) {
        const BYTE *entry = base + 12 + 16 * i;
        struct table *table = &tables[count];

        memcpy(table->tag, entry, 4);
        table->tag[4] = 0;
        table->data = base + get32(entry + 8);
        table->size = get32(entry + 12);
        for (j = 0; j < (int)ARRAYSIZE(LEFT_OUT) && strcmp(table->tag, LEFT_OUT[j]); j++) continue;
        if (j < (int)ARRAYSIZE(LEFT_OUT)) continue;
        count++;
        if (!strcmp(table->tag, "maxp")) glyphs = get16(table->data + 4);
        if (!strcmp(table->tag, "hmtx") && table->size <= sizeof(widths)) {
            table->data = memcpy(widths, table->data, table->size);
            put16(widths + 4 * letters[0], 1385);
            put16(widths + 4 * letters[1], 1079);
        }
        if (strcmp(table->tag, "OS/2") && strcmp(table->tag, "head") && strcmp(table->tag, "hhea") &&
            strcmp(table->tag, "post"))
            continue;
        table->size = min(table->size, sizeof(numbers[0]));
        table->data = memcpy(numbers[copies], table->data, table->size);
        if (!strcmp(table->tag, "OS/2")) {
            /* size and place of small letters below and above the line */
            put_words(numbers[copies] + 10, (const int[]){1301, 1202, 31, 153, 1301, 1202, -41, 754}, 8);
            put_words(numbers[copies] + 62, (const int[]){number % 2 ? 0x40 : 0x80}, 1);
            put_words(numbers[copies] + 74, (const int[]){font->up, font->down}, 2);
        } else if (!strcmp(table->tag, "head")) {
            put16(numbers[copies] + 16, font->flags);
            put16(numbers[copies] + 46, 5 + number);
        } else if (!strcmp(table->tag, "hhea")) {
            put_words(numbers[copies] + 4, (const int[]){1700 + number, -300 - number, 97}, 3);
            put_words(numbers[copies] + 18, (const int[]){1000, 100 * number}, 2);
        } else {
            put32(numbers[copies] + 4, number == 2 ? (DWORD)-0xc8000 : 0); /* 12.5 degrees */
        }
        copies++;
    }
    tables[count++] = (struct table){"name", name, make_name(name, number)};
    if (font->last) tables[count++] = (struct table){"VDMX", lines, make_line_heights(lines, font)};
    if (font->linear) {
        put_words(linear, (const int[]){0, glyphs}, 2);
        memset(linear + 4, font->linear, glyphs);
        tables[count++] = (struct table){"LTSH", linear, 4 + glyphs};
    }
    if (font->recorded) {
        DWORD size = (2 + glyphs + 3) & ~3u;

        put_words(record, (const int[]){0, 1}, 2);
        put32(record + 4, size);
        memset(record + 8, font->recorded + 2, size);
        record[8] = (BYTE)font->recorded;
        tables[count++] = (struct table){"hdmx", record, 8 + size};
    }

    qsort(tables, count, sizeof(*tables), compare_tags);
    memcpy(made, base, 12);
    put16(made + 4, count);
    end = 12 + 16 * count;
    for (i = 0; i < count; i++) {
        BYTE *entry = made + 12 + 16 * i;

        memcpy(entry, tables[i].tag, 4);
        put32(entry + 4, 0);
        put32(entry + 8, end);
        put32(entry + 12, tables[i].size);
        memcpy(made + end, tables[i].data, tables[i].size);
        end = (end + tables[i].size + 3) & ~3u;
    }
    return end;
}

static HFONT make_handle(const WCHAR *family, int height)
{
    return CreateFontW(height, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_ONLY_PRECIS, 0, 0, 0, family);
}

static void show_numbers(HDC dc)
{
    static BYTE buffer[4096];
    OUTLINETEXTMETRICW *metrics = (OUTLINETEXTMETRICW *)buffer;

    if (!GetOutlineTextMetricsW(dc, sizeof(buffer), metrics)) {
        printf("no numbers\n");
        return;
    }
    printf("flags %x, slope %d %d, angle %d, smallest %u, capitals %u, small %u\n", metrics->otmfsSelection,
           metrics->otmsCharSlopeRise, metrics->otmsCharSlopeRun, metrics->otmItalicAngle, metrics->otmusMinimumPPEM,
           metrics->otmsCapEmHeight, metrics->otmsXHeight);
    printf("  other line %d %d %u, small letters %ld %ld at %ld %ld and %ld %ld\n", metrics->otmMacAscent,
           metrics->otmMacDescent, metrics->otmMacLineGap, metrics->otmptSubscriptSize.x,
           metrics->otmptSubscriptSize.y, metrics->otmptSubscriptOffset.x, metrics->otmptSubscriptOffset.y,
           metrics->otmptSuperscriptOffset.x, metrics->otmptSuperscriptOffset.y);
}

/* For each height: the line above and below the base line, the size of the letters, and the widths of H and e. */
static void show_lines(const struct font *font, const WCHAR *family)
{
    HDC dc = CreateCompatibleDC(NULL);
    int i;

    for (i = 0; i < (int)ARRAYSIZE(HEIGHTS); i++) {
        HFONT handle = make_handle(family, HEIGHTS[i]);
        HGDIOBJ old = SelectObject(dc, handle);
        INT widths[2] = {0}, size;
        TEXTMETRICW metrics;

        GetTextMetricsW(dc, &metrics);
        size = metrics.tmHeight - metrics.tmInternalLeading;
        printf("%s%d:%ld+%ld/%d", i % 5 ? " " : "  ", HEIGHTS[i], metrics.tmAscent, metrics.tmDescent, size);
        if (font->flags == SCALED || (font->linear && size >= font->linear)) {
            GetCharWidth32W(dc, 'H', 'H', &widths[0]);
            GetCharWidth32W(dc, 'e', 'e', &widths[1]);
            printf(",%d,%d", widths[0], widths[1]);
        }
        if (i % 5 == 4 || i == (int)ARRAYSIZE(HEIGHTS) - 1) printf("\n");
        SelectObject(dc, old);
        DeleteObject(handle);
    }
    DeleteDC(dc);
}

int main(void)
{
    HDC dc = CreateCompatibleDC(NULL);
    WCHAR folder[MAX_PATH], path[MAX_PATH + 32], family[8];
    DWORD size, written;
    BYTE *data, *made;
    WORD letters[2];
    int i;

    SelectObject(dc, make_handle(L"Tahoma", -20));
    GetGlyphIndicesW(dc, L"He", 2, letters, 0);
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size)) || GetFontData(dc, 0, 0, data, size) != size) return 1;
    if (!(made = malloc(size + 0x40000))) return 1;
    GetTempPathW(MAX_PATH, folder);

    for (i = 0; i < (int)ARRAYSIZE(FONTS); i++) {
        DWORD length = make_font(made, data, &FONTS[i], i, letters);
        HANDLE file;
        HGDIOBJ old;

        swprintf(family, ARRAYSIZE(family), L"%hs%d", NAME, i);
        swprintf(path, ARRAYSIZE(path), L"%ls%ls.ttf", folder, family);
        file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(file, made, length, &written, NULL);
        CloseHandle(file);
        if (AddFontResourceExW(path, FR_PRIVATE, NULL) != 1) printf("not added ");
        old = SelectObject(dc, make_handle(family, -EM));
        printf("font %d: ", i);
        show_numbers(dc);
        DeleteObject(SelectObject(dc, old));
        show_lines(&FONTS[i], family);
        RemoveFontResourceExW(path, FR_PRIVATE, NULL);
        DeleteFileW(path);
    }
    return 0;
}
