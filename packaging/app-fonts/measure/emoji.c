/* The size of each emoji, and which groups of characters become one picture, as DirectWrite reports them for a font.
 * Arguments: the font's name. Input: one group per line, characters as hex numbers with "-" between them.
 * group|glyphs|advance|x y width height of the picture (y is the upper edge), in units of the font; first line: em ascent descent gap */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <dwrite.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(int argc, char **argv)
{
    static UINT16 clusters[64], glyphs[256];
    static DWRITE_SHAPING_TEXT_PROPERTIES text_props[64];
    static DWRITE_SHAPING_GLYPH_PROPERTIES glyph_props[256];
    static FLOAT advances[256];
    static DWRITE_GLYPH_OFFSET offsets[256];
    static DWRITE_GLYPH_METRICS metrics[256];
    DWRITE_SCRIPT_ANALYSIS script = {0};
    IDWriteFontCollection *fonts;
    IDWriteTextAnalyzer *analyzer;
    IDWriteFactory *factory;
    IDWriteFontFamily *family;
    DWRITE_FONT_METRICS size;
    IDWriteFontFace *face;
    IDWriteFont *font;
    WCHAR name[64];
    char line[256];
    UINT32 index;
    BOOL exists;

    if (argc < 2 || FAILED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWriteFactory, (IUnknown **)&factory))) return 1;
    MultiByteToWideChar(CP_UTF8, 0, argv[1], -1, name, ARRAYSIZE(name));
    IDWriteFactory_GetSystemFontCollection(factory, &fonts, FALSE);
    IDWriteFontCollection_FindFamilyName(fonts, name, &index, &exists);
    if (!exists) return 2;
    IDWriteFontCollection_GetFontFamily(fonts, index, &family);
    IDWriteFontFamily_GetFont(family, 0, &font);
    IDWriteFont_CreateFontFace(font, &face);
    IDWriteFactory_CreateTextAnalyzer(factory, &analyzer);
    IDWriteFontFace_GetMetrics(face, &size);
    printf("%u %u %u %d\n", size.designUnitsPerEm, size.ascent, size.descent, size.lineGap);
    while (fgets(line, sizeof(line), stdin))
    {
        UINT32 count = 0, got = 0, i, advance = 0;
        int left = 0, upper = 0, right = 0, lower = 0, seen = 0;
        WCHAR text[64];
        char *part;

        line[strcspn(line, "\r\n")] = 0;
        printf("%s|", line);
        for (part = strtok(line, "-"); part; part = strtok(NULL, "-"))
        {
            UINT32 c = strtoul(part, NULL, 16);
            if (c > 0xffff) text[count++] = 0xd7c0 + (c >> 10), text[count++] = 0xdc00 | (c & 0x3ff);
            else text[count++] = c;
        }
        if (FAILED(IDWriteTextAnalyzer_GetGlyphs(analyzer, text, count, face, FALSE, FALSE, &script, L"en-us", NULL, NULL, NULL, 0, 256,
                                                 clusters, text_props, glyphs, glyph_props, &got)))
        {
            printf("error\n");
            continue;
        }
        IDWriteTextAnalyzer_GetGlyphPlacements(analyzer, text, clusters, text_props, count, glyphs, glyph_props, got, face,
                                               size.designUnitsPerEm, FALSE, FALSE, &script, L"en-us", NULL, NULL, 0, advances, offsets);
        IDWriteFontFace_GetDesignGlyphMetrics(face, glyphs, got, metrics, FALSE);
        for (i = exists = 0; i < got; i++)
        {
            int x = advance + metrics[i].leftSideBearing + (int)offsets[i].advanceOffset, y = metrics[i].verticalOriginY - metrics[i].topSideBearing;
            int w = (int)metrics[i].advanceWidth - metrics[i].leftSideBearing - metrics[i].rightSideBearing;
            int h = (int)metrics[i].advanceHeight - metrics[i].topSideBearing - metrics[i].bottomSideBearing;

            if (!glyphs[i]) exists = 1;
            advance += (int)advances[i];
            if (w <= 0 || h <= 0) continue;
            if (!seen || x < left) left = x;
            if (!seen || y > upper) upper = y;
            if (!seen || x + w > right) right = x + w;
            if (!seen || y - h < lower) lower = y - h;
            seen++;
        }
        printf("%u%s|%u|%d %d %d %d\n", got, exists ? " missing" : "", advance, left, upper, right - left, upper - lower);
    }
    return 0;
}
