/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells which font GDI takes for a name together with a character set, and what the bytes of the text mean then. Used by
 * windows-answers.py. The fonts are copies of Tahoma with other names, in a folder for temporary files.
 *
 * Another program adds a font for everybody before the fonts are asked for. The own fonts must all be there after that, also
 * those that become the default ones because there was no such font before.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

#define DOS_SET (1u << 30)
#define US_DOS_PAGE (1u << 31) /* in the second number: code page 437 */
#define WEST_DOS_PAGE (1u << 30) /* 850 */

struct font {
    const char *name;
    DWORD sets, pages; /* the flags in the OS/2 table */
    int is_default;    /* Windows has a font of this name */
};

static const struct font FONTS[] = {
    {"Zz Western", FS_LATIN1, 0, 0},
    {"Zz Japanese", FS_LATIN1 | FS_JISJAPAN, 0, 0},
    {"Zz Dos", FS_LATIN1 | DOS_SET, 0, 0},
    {"Zz Dos Page", FS_LATIN1, US_DOS_PAGE, 0},
    {"Zz Other Page", FS_LATIN1, WEST_DOS_PAGE, 0},
    {"Zz Sign", FS_SYMBOL, 0, 0},
    {"Arial", FS_LATIN1 | FS_CYRILLIC | FS_HEBREW | DOS_SET, US_DOS_PAGE, 1},
    {"Times New Roman", FS_LATIN1 | FS_CYRILLIC | FS_HEBREW | DOS_SET, US_DOS_PAGE, 1},
    {"Courier New", FS_LATIN1 | FS_CYRILLIC | FS_HEBREW | DOS_SET, US_DOS_PAGE, 1},
    {"Consolas", FS_LATIN1 | FS_CYRILLIC | DOS_SET, US_DOS_PAGE, 1},
    {"MS Gothic", FS_LATIN1 | FS_JISJAPAN, 0, 1},
    {"MS PGothic", FS_LATIN1 | FS_JISJAPAN, 0, 1},
    {"SimSun", FS_LATIN1 | FS_CHINESESIMP, 0, 1},
    {"NSimSun", FS_LATIN1 | FS_CHINESESIMP, 0, 1},
    {"Leelawadee UI", FS_LATIN1 | FS_THAI, 0, 1},
    {"Symbol", FS_SYMBOL, 0, 1},
    {"Wingdings", FS_SYMBOL, 0, 1},
};
static const struct font FOR_ALL = {"Zz For All", FS_LATIN1, 0, 0};

static const int KINDS[] = {FF_DONTCARE, FF_ROMAN | VARIABLE_PITCH, FF_MODERN | FIXED_PITCH, FIXED_PITCH};

/* The character sets to ask for, and for which of the kinds. Left out is what depends on more fonts than these: Windows takes
 * "MingLiU-ExtB", a font of rare characters, for all kinds of Asian text with serifs. */
static const struct {
    int set, kinds;
} SETS[] = {
    {ANSI_CHARSET, 0xf}, {DEFAULT_CHARSET, 0xf},  {RUSSIAN_CHARSET, 0xf}, {HEBREW_CHARSET, 0xf},
    {THAI_CHARSET, 0x1}, {SHIFTJIS_CHARSET, 0xd}, {GB2312_CHARSET, 0xd},  {SYMBOL_CHARSET, 0xf},
    {OEM_CHARSET, 0xf},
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

/* Write a table of names for Windows and return its size. */
static DWORD make_names(BYTE *table, const char *name)
{
    static const int IDS[] = {1, 2, 3, 4, 6};
    DWORD text = 0, i, j;
    BYTE *record = table + 6, *texts = record + 12 * ARRAYSIZE(IDS);

    put16(table, 0);
    put16(table + 2, ARRAYSIZE(IDS));
    put16(table + 4, 6 + 12 * ARRAYSIZE(IDS));
    for (i = 0; i < ARRAYSIZE(IDS); i++, record += 12) {
        const char *value = IDS[i] == 2 ? "Regular" : name;
        DWORD length = (DWORD)strlen(value);

        put16(record, 3);
        put16(record + 2, 1);
        put16(record + 4, 0x409);
        put16(record + 6, IDS[i]);
        put16(record + 8, 2 * length);
        put16(record + 10, text);
        for (j = 0; j < length; j++) put16(texts + text + 2 * j, (BYTE)value[j]);
        text += 2 * length;
    }
    return 6 + 12 * ARRAYSIZE(IDS) + text;
}

/* Make a font with this name and these character sets from another font. The new names are at the end of the file. */
static DWORD make_font(BYTE *made, const BYTE *original, DWORD size, const struct font *font)
{
    DWORD end = (size + 3) & ~3u, i;

    memset(made + size, 0, end - size);
    memcpy(made, original, size);
    for (i = 0; i < get16(original + 4); i++) {
        BYTE *entry = made + 12 + 16 * i, *table = made + get32(entry + 8);

        if (!memcmp(entry, "OS/2", 4)) {
            put32(table + 78, font->sets);
            put32(table + 82, font->pages);
        } else if (!memcmp(entry, "name", 4)) {
            put32(entry + 8, end);
            put32(entry + 12, make_names(made + end, font->name));
            size = end + get32(entry + 12);
        }
    }
    return size;
}

static void name_file(WCHAR path[MAX_PATH + 32], size_t number)
{
    WCHAR folder[MAX_PATH];

    GetTempPathW(MAX_PATH, folder);
    swprintf(path, MAX_PATH + 32, L"%lsfont-choice-%lu-%u.ttf", folder, GetCurrentProcessId(), (unsigned)number);
}

static void write_font(const WCHAR *path, const void *font, DWORD size)
{
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written;

    WriteFile(file, font, size, &written, NULL);
    CloseHandle(file);
}

/* Let another program add a font for everybody, or remove it. */
static int let_do(const WCHAR *action, const WCHAR *path)
{
    STARTUPINFOW start = {.cb = sizeof(start)};
    WCHAR command[2 * MAX_PATH + 64], self[MAX_PATH];
    PROCESS_INFORMATION process;
    DWORD result = 0;

    GetModuleFileNameW(NULL, self, MAX_PATH);
    swprintf(command, ARRAYSIZE(command), L"\"%ls\" %ls \"%ls\"", self, action, path);
    if (!CreateProcessW(self, command, NULL, NULL, FALSE, 0, NULL, NULL, &start, &process)) return 0;
    WaitForSingleObject(process.hProcess, INFINITE);
    GetExitCodeProcess(process.hProcess, &result);
    CloseHandle(process.hProcess);
    CloseHandle(process.hThread);
    return (int)result;
}

static int CALLBACK found(const LOGFONTA *font, const TEXTMETRICA *metrics, DWORD type, LPARAM result)
{
    (void)font, (void)metrics, (void)type;
    *(int *)result = 1;
    return 0;
}

static int exists(HDC dc, const char *name)
{
    LOGFONTA wanted = {.lfCharSet = DEFAULT_CHARSET};
    int result = 0;

    lstrcpynA(wanted.lfFaceName, name, LF_FACESIZE);
    EnumFontFamiliesExA(dc, &wanted, found, (LPARAM)&result, 0);
    return result;
}

/* Print the font that comes for a name, and its character set if it isn't the wanted one. */
static void print_choice(HDC dc, const char *name, int set, int kind)
{
    LOGFONTA wanted = {.lfHeight = -20, .lfWeight = 400, .lfCharSet = set, .lfPitchAndFamily = kind};
    char face[LF_FACESIZE * 2] = "";
    HGDIOBJ old;

    lstrcpynA(wanted.lfFaceName, name, LF_FACESIZE);
    old = SelectObject(dc, CreateFontIndirectA(&wanted));
    GetTextFaceA(dc, ARRAYSIZE(face), face);
    printf("%s", face);
    if (GetTextCharset(dc) != set) printf(" (%d)", GetTextCharset(dc));
    DeleteObject(SelectObject(dc, old));
}

/* Tell which character the byte C9 is: a letter in the code page of Windows, the corner of a frame in that of DOS. */
static void print_byte(HDC dc, const char *name, int set)
{
    LOGFONTA wanted = {.lfHeight = -20, .lfWeight = 400, .lfCharSet = set};
    WORD byte = 0, letter = 0, corner = 0;
    HGDIOBJ old;

    lstrcpynA(wanted.lfFaceName, name, LF_FACESIZE);
    old = SelectObject(dc, CreateFontIndirectA(&wanted));
    GetGlyphIndicesA(dc, "\xc9", 1, &byte, 0);
    GetGlyphIndicesW(dc, L"\u00c9", 1, &letter, 0);
    GetGlyphIndicesW(dc, L"\u2554", 1, &corner, 0);
    printf(" %s", byte == letter ? "letter" : byte == corner ? "corner" : "other");
    DeleteObject(SelectObject(dc, old));
}

int main(int count, char **words)
{
    static const char *const ASKED[] = {"Zz Western",    "Zz Japanese", "Zz Dos",       "Zz Dos Page",
                                        "Zz Other Page", "Zz Sign",     "No Such Font", "@No Such Font"};
    HDC dc = CreateCompatibleDC(NULL);
    BYTE *original, *made;
    size_t i, set, kind;
    WCHAR path[MAX_PATH + 32];
    DWORD size;
    HGDIOBJ old;

    if (count == 3) return strcmp(words[1], "adds") ? RemoveFontResourceA(words[2]) : AddFontResourceA(words[2]);

    old = SelectObject(dc, CreateFontA(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, "Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(original = malloc(size)) || !(made = malloc(size + 4096))) return 1;
    GetFontData(dc, 0, 0, original, size);
    DeleteObject(SelectObject(dc, old));

    for (i = 0; i < ARRAYSIZE(FONTS); i++) {
        if (FONTS[i].is_default && exists(dc, FONTS[i].name)) continue;
        name_file(path, i);
        write_font(path, made, make_font(made, original, size, &FONTS[i]));
        if (!AddFontResourceExW(path, FR_PRIVATE, NULL)) printf("not a font: %s\n", FONTS[i].name);
    }
    name_file(path, ARRAYSIZE(FONTS));
    write_font(path, made, make_font(made, original, size, &FOR_ALL));
    if (!let_do(L"adds", path)) printf("not added for everybody\n");

    for (i = 0; i < ARRAYSIZE(ASKED); i++) {
        printf("%s\n", ASKED[i]);
        for (set = 0; set < ARRAYSIZE(SETS); set++) {
            /* fonts for vertical text are only there for Asian text */
            if (ASKED[i][0] == '@' && SETS[set].set != SHIFTJIS_CHARSET && SETS[set].set != GB2312_CHARSET) continue;
            printf("  %d: ", SETS[set].set);
            for (kind = 0; kind < ARRAYSIZE(KINDS); kind++) {
                if (!(SETS[set].kinds >> kind & 1)) continue;
                if (kind) printf(", ");
                print_choice(dc, ASKED[i], SETS[set].set, KINDS[kind]);
            }
            printf("\n");
        }
    }
    printf("byte C9:");
    print_byte(dc, "Zz Dos", ANSI_CHARSET);
    print_byte(dc, "Zz Dos", DEFAULT_CHARSET);
    print_byte(dc, "Zz Dos", OEM_CHARSET);
    print_byte(dc, "Zz Dos Page", OEM_CHARSET);
    printf("\n");

    name_file(path, ARRAYSIZE(FONTS));
    if (!let_do(L"removes", path)) printf("not removed\n");
    DeleteFileW(path);
    for (i = 0; i < ARRAYSIZE(FONTS); i++) {
        name_file(path, i);
        RemoveFontResourceExW(path, FR_PRIVATE, NULL);
        DeleteFileW(path);
    }
    DeleteDC(dc);
    return 0;
}
