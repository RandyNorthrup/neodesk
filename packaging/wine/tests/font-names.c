/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells how DirectWrite names and groups fonts, which bold and slanted styles it adds, and which of a font's names find it.
 * Used by windows-answers.py. The fonts are copies of Tahoma with other names, in a folder for temporary files.
 */
#define INITGUID
#define COBJMACROS
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <dwrite_3.h>

struct style {
    int weight, width, bold, italic;
    const char *family, *style, *full, *typographic_family, *typographic_style; /* names 1, 2, 4, 16 and 17 */
};

/* What the same font is called in other languages: names 1 and 4. */
struct other_names {
    const char *german_family, *german_full, *japanese_family, *japanese_full;
};

struct group {
    const char *title;
    struct style styles[4];
};

static const struct group GROUPS[] = {
    {"four styles",
     {{400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL},
      {700, 5, 1, 0, "Zz", "Bold", "Zz Bold", NULL, NULL},
      {400, 5, 0, 1, "Zz", "Italic", "Zz Italic", NULL, NULL},
      {700, 5, 1, 1, "Zz", "Bold Italic", "Zz Bold Italic", NULL, NULL}}},
    {"one style", {{400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL}}},
    {"weight in the family",
     {{400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL},
      {300, 5, 0, 0, "Zz Light", "Regular", "Zz Light", NULL, NULL},
      {900, 5, 0, 0, "Zz Black", "Regular", "Zz Black", NULL, NULL}}},
    {"typographic names",
     {{400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL},
      {600, 5, 0, 0, "Zz Semibold", "Regular", "Zz Semibold", "Zz", "Semibold"},
      {350, 5, 0, 1, "Zz Semilight", "Italic", "Zz Semilight Italic", "Zz", "Semilight Italic"}}},
    {"narrow",
     {{400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL},
      {400, 3, 0, 0, "Zz Narrow", "Regular", "Zz Narrow", NULL, NULL},
      {700, 3, 1, 0, "Zz Narrow", "Bold", "Zz Narrow Bold", NULL, NULL}}},
    {"other words",
     {{400, 5, 0, 0, "Zz Rounded MT Bold", "Regular", "Zz Rounded MT Bold", NULL, NULL},
      {400, 5, 0, 0, "Zz Book", "Regular", "Zz Book", NULL, NULL}}},
    {"italic in the family", {{400, 5, 0, 0, "Zz Old Italic", "Regular", "Zz Old Italic", NULL, NULL}}},
};

/* Fonts to look for by all of their names. Adobe's fonts have full names like the third one. */
static const struct style NAMED[] = {
    {400, 5, 0, 0, "Zz", "Regular", "Zz", NULL, NULL},
    {700, 5, 1, 0, "Zz", "Bold", "Zz Bold", NULL, NULL},
    {400, 5, 0, 0, "Zz Post", "Regular", "ZzPost-Regular", NULL, NULL},
    {400, 5, 0, 0, "Zz Zoo", "Regular", "Another Name", NULL, NULL},
    {400, 5, 0, 0, "Zz Light", "Regular", "Zz Light", "Zz Typographic", "Light"},
    {400, 5, 0, 0, "Zz Short", "Regular", "Zz Short With A Very Long Full Name", NULL, NULL},
};

static const struct other_names OTHER_NAMES[ARRAYSIZE(NAMED)] = {
    {"Haus", "Haus", "Ie", "Ie"},
    {"Haus", "Haus Fett", "Ie", "Ie Futoi"},
};

static const char *const LOOK_FOR[] = {
    "Zz", "zz", "Haus", "Ie", "Zz Bold", "ZZ BOLD", "Haus Fett", "Ie Futoi", "Zz Post", "ZzPost-Regular",
    "Zz Zoo", "Another Name", "Zz Light", "Zz Typographic", "Zz Regular", "Zz Short With A Very Long Full",
    "Zz Short With A Very Long Full Name",
};

static const WCHAR *const SYSTEM_FONTS[] = {L"Tahoma", L"Tahoma Bold", L"Tahoma Light"};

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

/* Write a table of names for Windows and return its size. It has to be in the order of the languages. GDI takes no font without
 * a unique name (3) and a PostScript name (6). */
static DWORD make_names(BYTE *table, const struct style *style, const struct other_names *other)
{
    const struct {
        int language, id;
        const char *text;
    } names[] = {
        {0x407, 1, other->german_family},
        {0x407, 4, other->german_full},
        {0x409, 1, style->family},
        {0x409, 2, style->style},
        {0x409, 3, style->full},
        {0x409, 4, style->full},
        {0x409, 6, "ZzFont"},
        {0x409, 16, style->typographic_family},
        {0x409, 17, style->typographic_style},
        {0x411, 1, other->japanese_family},
        {0x411, 4, other->japanese_full},
    };
    DWORD count = 0, text = 0, i, j;
    BYTE *record = table + 6, *texts;

    for (i = 0; i < ARRAYSIZE(names); i++) count += names[i].text != NULL;
    texts = table + 6 + 12 * count;
    put16(table, 0);
    put16(table + 2, count);
    put16(table + 4, 6 + 12 * count);
    for (i = 0; i < ARRAYSIZE(names); i++) {
        DWORD length;

        if (!names[i].text) continue;
        length = (DWORD)strlen(names[i].text);
        put16(record, 3);
        put16(record + 2, 1);
        put16(record + 4, names[i].language);
        put16(record + 6, names[i].id);
        put16(record + 8, 2 * length);
        put16(record + 10, text);
        for (j = 0; j < length; j++) put16(texts + text + 2 * j, (BYTE)names[i].text[j]);
        text += 2 * length;
        record += 12;
    }
    return 6 + 12 * count + text;
}

/* Make a font with this style from another font. The new names are at the end of the file. */
static DWORD make_font(BYTE *made, const BYTE *font, DWORD size, const struct style *style,
                       const struct other_names *other)
{
    DWORD end = (size + 3) & ~3u, i;

    memset(made + size, 0, end - size);
    memcpy(made, font, size);
    for (i = 0; i < get16(font + 4); i++) {
        BYTE *entry = made + 12 + 16 * i, *table = made + get32(entry + 8);

        if (!memcmp(entry, "OS/2", 4)) {
            put16(table + 4, style->weight);
            put16(table + 6, style->width);
            put16(table + 62, style->bold << 5 | style->italic | (style->bold || style->italic ? 0 : 0x40));
        } else if (!memcmp(entry, "head", 4)) {
            put16(table + 44, style->bold | style->italic << 1);
        } else if (!memcmp(entry, "name", 4)) {
            put32(entry + 8, end);
            put32(entry + 12, make_names(made + end, style, other));
            size = end + get32(entry + 12);
        }
    }
    return size;
}

static void print_name(IDWriteLocalizedStrings *names)
{
    WCHAR name[128] = L"";
    BOOL exists = FALSE;
    UINT32 index = 0;

    IDWriteLocalizedStrings_FindLocaleName(names, L"en-us", &index, &exists);
    IDWriteLocalizedStrings_GetString(names, exists ? index : 0, name, ARRAYSIZE(name));
    IDWriteLocalizedStrings_Release(names);
    printf("%ls", name);
}

static void print_families(IDWriteFontCollection1 *fonts)
{
    UINT32 i, j;

    for (i = 0; i < IDWriteFontCollection1_GetFontFamilyCount(fonts); i++) {
        IDWriteLocalizedStrings *names;
        IDWriteFontFamily1 *family;

        IDWriteFontCollection1_GetFontFamily(fonts, i, &family);
        IDWriteFontFamily1_GetFamilyNames(family, &names);
        printf("  ");
        print_name(names);
        printf("\n");
        for (j = 0; j < IDWriteFontFamily1_GetFontCount(family); j++) {
            IDWriteFont3 *font;

            IDWriteFontFamily1_GetFont(family, j, &font);
            IDWriteFont3_GetFaceNames(font, &names);
            printf("    ");
            print_name(names);
            printf(" %d/%d/%d", IDWriteFont3_GetWeight(font), IDWriteFont3_GetStretch(font),
                   IDWriteFont3_GetStyle(font));
            if (IDWriteFont3_GetSimulations(font)) printf(" made %d", IDWriteFont3_GetSimulations(font));
            printf("\n");
            IDWriteFont3_Release(font);
        }
        IDWriteFontFamily1_Release(family);
    }
}

/* Look for a font in this collection, or in that of the system. */
static void print_logfont(IDWriteGdiInterop1 *interop, const LOGFONTW *wanted, IDWriteFontCollection *fonts)
{
    IDWriteLocalizedStrings *names;
    IDWriteFontFamily *family;
    IDWriteFont *font = NULL;

    printf("LOGFONT ");
    IDWriteGdiInterop1_CreateFontFromLOGFONT(interop, wanted, fonts, &font);
    if (!font) {
        printf("none");
        return;
    }
    IDWriteFont_GetFontFamily(font, &family);
    IDWriteFontFamily_GetFamilyNames(family, &names);
    printf("\"");
    print_name(names);
    printf("\" %d", IDWriteFont_GetWeight(font));
    IDWriteFontFamily_Release(family);
    IDWriteFont_Release(font);
}

/* Look for the fonts by each name: in GDI, by a LOGFONT in DirectWrite, and as a family there. */
static void print_lookups(IDWriteFactory5 *factory, IDWriteFontCollection1 *fonts)
{
    HDC dc = CreateCompatibleDC(NULL);
    IDWriteGdiInterop1 *interop1;
    IDWriteGdiInterop *interop;
    size_t i;

    IDWriteFactory5_GetGdiInterop(factory, &interop);
    if (FAILED(IDWriteGdiInterop_QueryInterface(interop, &IID_IDWriteGdiInterop1, (void **)&interop1))) return;
    for (i = 0; i < ARRAYSIZE(LOOK_FOR); i++) {
        LOGFONTW wanted = {.lfHeight = -20, .lfWeight = 400, .lfCharSet = DEFAULT_CHARSET};
        WCHAR name[64], face[64] = L"";
        OUTLINETEXTMETRICW *metrics;
        BOOL exists = FALSE;
        UINT32 index;
        HFONT old;
        UINT size;

        MultiByteToWideChar(CP_ACP, 0, LOOK_FOR[i], -1, name, ARRAYSIZE(name));
        lstrcpynW(wanted.lfFaceName, name, LF_FACESIZE);
        printf("  %s: GDI ", LOOK_FOR[i]);
        old = SelectObject(dc, CreateFontIndirectW(&wanted));
        GetTextFaceW(dc, ARRAYSIZE(face), face);
        size = GetOutlineTextMetricsW(dc, 0, NULL);
        metrics = calloc(1, size + sizeof(*metrics));
        GetOutlineTextMetricsW(dc, size, metrics);
        /* Another font comes for a name that no font has. */
        if (size && !wcsncmp((WCHAR *)((char *)metrics + (size_t)metrics->otmpFamilyName), L"Zz", 2))
            printf("\"%ls\" %ld", face, metrics->otmTextMetrics.tmWeight);
        else
            printf("none");
        free(metrics);
        DeleteObject(SelectObject(dc, old));

        printf(", ");
        print_logfont(interop1, &wanted, (IDWriteFontCollection *)fonts);
        IDWriteFontCollection1_FindFamilyName(fonts, name, &index, &exists);
        printf(", family %s\n", exists ? "yes" : "no");
    }
    for (i = 0; i < ARRAYSIZE(SYSTEM_FONTS); i++) {
        LOGFONTW wanted = {.lfHeight = -20, .lfWeight = 400, .lfCharSet = DEFAULT_CHARSET};

        lstrcpyW(wanted.lfFaceName, SYSTEM_FONTS[i]);
        printf("  %ls of the system: ", SYSTEM_FONTS[i]);
        print_logfont(interop1, &wanted, NULL);
        printf("\n");
    }
    IDWriteGdiInterop1_Release(interop1);
    IDWriteGdiInterop_Release(interop);
    DeleteDC(dc);
}

static void name_file(WCHAR path[MAX_PATH + 32], int group, int style)
{
    WCHAR folder[MAX_PATH];

    GetTempPathW(MAX_PATH, folder);
    swprintf(path, MAX_PATH + 32, L"%lsfont-names-%lu-%d-%d.ttf", folder, GetCurrentProcessId(), group, style);
}

/* Make a font collection from new fonts, in files whose names have this number. */
static IDWriteFontCollection1 *make_fonts(IDWriteFactory5 *factory, const BYTE *font, DWORD size, int group,
                                          const struct style *styles, const struct other_names *others, size_t count)
{
    static const struct other_names none;
    IDWriteFontSetBuilder1 *builder;
    IDWriteFontCollection1 *fonts;
    WCHAR path[MAX_PATH + 32];
    IDWriteFontSet *set;
    BYTE *made;
    size_t i;

    if (!(made = malloc(size + 4096))) exit(1);
    IDWriteFactory5_CreateFontSetBuilder(factory, &builder);
    for (i = 0; i < count && styles[i].family; i++) {
        DWORD length = make_font(made, font, size, &styles[i], others ? &others[i] : &none), written;
        IDWriteFontFile *file;
        HANDLE handle;

        name_file(path, group, (int)i);
        handle = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(handle, made, length, &written, NULL);
        CloseHandle(handle);
        if (FAILED(IDWriteFactory5_CreateFontFileReference(factory, path, NULL, &file))) exit(1);
        if (FAILED(IDWriteFontSetBuilder1_AddFontFile(builder, file))) printf("  not a font: %d\n", (int)i);
        IDWriteFontFile_Release(file);
    }
    IDWriteFontSetBuilder1_CreateFontSet(builder, &set);
    if (FAILED(IDWriteFactory5_CreateFontCollectionFromFontSet(factory, set, &fonts))) exit(1);
    IDWriteFontSet_Release(set);
    IDWriteFontSetBuilder1_Release(builder);
    free(made);
    return fonts;
}

int main(void)
{
    WCHAR path[MAX_PATH + 32];
    HDC dc = CreateCompatibleDC(NULL);
    IDWriteFontCollection1 *fonts;
    IDWriteFactory5 *factory;
    BYTE *font;
    DWORD size;
    int i, j;

    SelectObject(dc, CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(font = malloc(size)) || GetFontData(dc, 0, 0, font, size) != size) return 1;
    if (FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED, &IID_IDWriteFactory5, (IUnknown **)&factory)))
        return 1;

    for (i = 0; i < (int)ARRAYSIZE(GROUPS); i++) {
        printf("%s\n", GROUPS[i].title);
        fonts = make_fonts(factory, font, size, i, GROUPS[i].styles, NULL, ARRAYSIZE(GROUPS[i].styles));
        print_families(fonts);
        IDWriteFontCollection1_Release(fonts);
    }

    printf("names that find a font\n");
    fonts = make_fonts(factory, font, size, i, NAMED, OTHER_NAMES, ARRAYSIZE(NAMED));
    for (j = 0; j < (int)ARRAYSIZE(NAMED); j++) {
        name_file(path, i, j);
        if (AddFontResourceExW(path, FR_PRIVATE, NULL) != 1) printf("  not a font for GDI: %d\n", j);
    }
    print_lookups(factory, fonts);
    for (j = 0; j < (int)ARRAYSIZE(NAMED); j++) {
        name_file(path, i, j);
        RemoveFontResourceExW(path, FR_PRIVATE, NULL);
    }
    IDWriteFontCollection1_Release(fonts);

    IDWriteFactory5_Release(factory);
    for (i = 0; i <= (int)ARRAYSIZE(GROUPS); i++) {
        for (j = 0; j < (int)max(ARRAYSIZE(GROUPS[0].styles), ARRAYSIZE(NAMED)); j++) {
            name_file(path, i, j);
            DeleteFileW(path);
        }
    }
    return 0;
}
