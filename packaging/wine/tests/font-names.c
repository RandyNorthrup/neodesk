/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells how DirectWrite names and groups fonts, and which bold and slanted styles it adds.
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
    const char *names[] = {style->family, style->style, style->full, style->typographic_family,
                           style->typographic_style};
    static const int ids[] = {1, 2, 4, 16, 17};
    DWORD count = style->typographic_family ? 5 : 3, text = 0, i, j;
    BYTE *texts = table + 6 + 12 * count;

    put16(table, 0);
    put16(table + 2, count);
    put16(table + 4, 6 + 12 * count);
    for (i = 0; i < count; i++) {
        BYTE *record = table + 6 + 12 * i;
        DWORD length = (DWORD)strlen(names[i]);

        put16(record, 3);
        put16(record + 2, 1);
        put16(record + 4, 0x409);
        put16(record + 6, ids[i]);
        put16(record + 8, 2 * length);
        put16(record + 10, text);
        for (j = 0; j < length; j++) put16(texts + text + 2 * j, (BYTE)names[i][j]);
        text += 2 * length;
    }
    return 6 + 12 * count + text;
}

/* Make a font with this style from another font. The new names are at the end of the file. */
static DWORD make_font(BYTE *made, const BYTE *font, DWORD size, const struct style *style)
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
            put32(entry + 12, make_names(made + end, style));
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

static void name_file(WCHAR path[MAX_PATH + 32], int group, int style)
{
    WCHAR folder[MAX_PATH];

    GetTempPathW(MAX_PATH, folder);
    swprintf(path, MAX_PATH + 32, L"%lsfont-names-%lu-%d-%d.ttf", folder, GetCurrentProcessId(), group, style);
}

int main(void)
{
    WCHAR path[MAX_PATH + 32];
    HDC dc = CreateCompatibleDC(NULL);
    IDWriteFactory5 *factory;
    BYTE *font, *made;
    DWORD size;
    size_t i, j;

    SelectObject(dc, CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(font = malloc(size)) || GetFontData(dc, 0, 0, font, size) != size) return 1;
    if (!(made = malloc(size + 4096))) return 1;
    if (FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED, &IID_IDWriteFactory5, (IUnknown **)&factory)))
        return 1;

    for (i = 0; i < ARRAYSIZE(GROUPS); i++) {
        IDWriteFontSetBuilder1 *builder;
        IDWriteFontCollection1 *fonts;
        IDWriteFontSet *set;

        printf("%s\n", GROUPS[i].title);
        IDWriteFactory5_CreateFontSetBuilder(factory, &builder);
        for (j = 0; j < ARRAYSIZE(GROUPS[i].styles) && GROUPS[i].styles[j].family; j++) {
            DWORD length = make_font(made, font, size, &GROUPS[i].styles[j]), written;
            IDWriteFontFile *file;
            HANDLE handle;

            name_file(path, (int)i, (int)j);
            handle = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
            WriteFile(handle, made, length, &written, NULL);
            CloseHandle(handle);
            if (FAILED(IDWriteFactory5_CreateFontFileReference(factory, path, NULL, &file))) return 1;
            if (FAILED(IDWriteFontSetBuilder1_AddFontFile(builder, file))) printf("  not a font: %d\n", (int)j);
            IDWriteFontFile_Release(file);
        }
        IDWriteFontSetBuilder1_CreateFontSet(builder, &set);
        if (FAILED(IDWriteFactory5_CreateFontCollectionFromFontSet(factory, set, &fonts))) return 1;
        print_families(fonts);
        IDWriteFontCollection1_Release(fonts);
        IDWriteFontSet_Release(set);
        IDWriteFontSetBuilder1_Release(builder);
    }
    IDWriteFactory5_Release(factory);
    for (i = 0; i < ARRAYSIZE(GROUPS); i++) {
        for (j = 0; j < ARRAYSIZE(GROUPS[i].styles) && GROUPS[i].styles[j].family; j++) {
            name_file(path, (int)i, (int)j);
            DeleteFileW(path);
        }
    }
    return 0;
}
