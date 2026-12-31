/* The names that each style of a Windows font has, as DirectWrite reports them. Input: "family|weight|italic" lines.
 * family|weight|italic|DirectWrite family|style|weight stretch slant simulated|then the names in the font: family|style|typographic family|typographic style|full name|PostScript name */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <dwrite_2.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void print_name(IDWriteLocalizedStrings *names)
{
    UINT32 index = 0;
    BOOL exists = FALSE;
    WCHAR name[256] = L"";
    char text[768];

    IDWriteLocalizedStrings_FindLocaleName(names, L"en-us", &index, &exists);
    if (!exists) index = 0;
    IDWriteLocalizedStrings_GetString(names, index, name, 256);
    WideCharToMultiByte(CP_UTF8, 0, name, -1, text, sizeof(text), NULL, NULL);
    printf("|%s", text);
    IDWriteLocalizedStrings_Release(names);
}

int main(int argc, char **argv)
{
    static const DWRITE_INFORMATIONAL_STRING_ID ids[] = {
        DWRITE_INFORMATIONAL_STRING_WIN32_FAMILY_NAMES, DWRITE_INFORMATIONAL_STRING_WIN32_SUBFAMILY_NAMES,
        DWRITE_INFORMATIONAL_STRING_PREFERRED_FAMILY_NAMES, DWRITE_INFORMATIONAL_STRING_PREFERRED_SUBFAMILY_NAMES,
        DWRITE_INFORMATIONAL_STRING_FULL_NAME, DWRITE_INFORMATIONAL_STRING_POSTSCRIPT_NAME};
    IDWriteFactory *factory;
    IDWriteGdiInterop *gdi;
    char line[256];
    FILE *list = argc > 1 ? fopen(argv[1], "r") : stdin;

    if (!list || FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWriteFactory, (IUnknown **)&factory))) return 1;
    IDWriteFactory_GetGdiInterop(factory, &gdi);
    while (fgets(line, sizeof(line), list))
    {
        LOGFONTW wanted = {0};
        WCHAR name[256];
        IDWriteLocalizedStrings *names;
        IDWriteFontFamily *family;
        IDWriteFont *font;
        char *weight, *italic;
        unsigned int i;
        BOOL exists;

        line[strcspn(line, "\r\n")] = 0;
        if (!(weight = strchr(line, '|')) || !(italic = strchr(weight + 1, '|'))) continue;
        *weight++ = *italic++ = 0;
        MultiByteToWideChar(CP_UTF8, 0, line, -1, name, ARRAYSIZE(name));
        lstrcpynW(wanted.lfFaceName, name, LF_FACESIZE);
        wanted.lfWeight = atoi(weight);
        wanted.lfItalic = atoi(italic);
        wanted.lfHeight = -20;
        wanted.lfCharSet = DEFAULT_CHARSET;
        printf("%s|%s|%s", line, weight, italic);
        if (FAILED(IDWriteGdiInterop_CreateFontFromLOGFONT(gdi, &wanted, &font)))
        {
            printf("|none\n");
            continue;
        }
        IDWriteFont_GetFontFamily(font, &family);
        IDWriteFontFamily_GetFamilyNames(family, &names);
        print_name(names);
        IDWriteFont_GetFaceNames(font, &names);
        print_name(names);
        printf("|%d %d %d %d", IDWriteFont_GetWeight(font), IDWriteFont_GetStretch(font), IDWriteFont_GetStyle(font),
               IDWriteFont_GetSimulations(font));
        for (i = 0; i < ARRAYSIZE(ids); i++)
        {
            if (SUCCEEDED(IDWriteFont_GetInformationalStrings(font, ids[i], &names, &exists)) && exists) print_name(names);
            else printf("|-");
        }
        printf("\n");
        IDWriteFontFamily_Release(family);
        IDWriteFont_Release(font);
    }
    return 0;
}
