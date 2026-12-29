/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if the letters of many languages are shown, in labels and in text fields (issue #194).
 * Used by windows-answers.py. The font has only Latin, Greek and Cyrillic letters, all others come from other fonts.
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <usp10.h>

#define WIDTH 400
#define HEIGHT 64

static const struct
{
    const char *language;
    const WCHAR *text;
} languages[] = {
    {"Arabic", L"\x0627\x0644\x0633\x0644\x0627\x0645 \x0639\x0644\x064a\x0643\x0645"},
    {"Persian", L"\x0633\x0644\x0627\x0645 \x06af\x0686 \x067e\x0698"},
    {"Urdu", L"\x06c1\x06cc\x0644\x0648 \x0679\x06be\x06cc\x06a9"},
    {"Hebrew", L"\x05e9\x05dc\x05d5\x05dd \x05e2\x05d5\x05dc\x05dd"},
    {"Syriac", L"\x072b\x0720\x0721\x0710"},
    {"Dhivehi", L"\x078b\x07a8\x0788\x07ac\x0780\x07a8"},
    {"N'Ko", L"\x07d2\x07de\x07cf \x07db\x07d3\x07cd"},
    {"Hindi", L"\x0928\x092e\x0938\x094d\x0924\x0947 \x0915\x094d\x0937"},
    {"Bengali", L"\x09ac\x09be\x0982\x09b2\x09be \x09b8\x09cd\x09ac\x09be"},
    {"Punjabi", L"\x0a38\x0a24 \x0a38\x0a4d\x0a30\x0a40"},
    {"Gujarati", L"\x0aa8\x0aae\x0ab8\x0acd\x0aa4\x0ac7"},
    {"Odia", L"\x0b28\x0b2e\x0b38\x0b4d\x0b15\x0b3e\x0b30"},
    {"Tamil", L"\x0bb5\x0ba3\x0b95\x0bcd\x0b95\x0bae\x0bcd"},
    {"Telugu", L"\x0c28\x0c2e\x0c38\x0c4d\x0c15\x0c3e\x0c30\x0c02"},
    {"Kannada", L"\x0ca8\x0cae\x0cb8\x0ccd\x0c95\x0cbe\x0cb0"},
    {"Malayalam", L"\x0d28\x0d2e\x0d38\x0d4d\x0d15\x0d3e\x0d30\x0d02"},
    {"Sinhala", L"\x0d86\x0dba\x0dd4\x0db6\x0ddd\x0dc0\x0db1\x0dca"},
    {"Thai", L"\x0e2a\x0e27\x0e31\x0e2a\x0e14\x0e35"},
    {"Lao", L"\x0eaa\x0eb0\x0e9a\x0eb2\x0e8d\x0e94\x0eb5"},
    {"Khmer", L"\x179f\x17bd\x179f\x17d2\x178f\x17b8"},
    {"Burmese", L"\x1019\x1004\x103a\x1039\x1002\x101c\x102c\x1015\x102b"},
    {"Tibetan", L"\x0f56\x0f40\x0fb2\x0f0b\x0f64\x0f72\x0f66"},
    {"Mongolian", L"\x182e\x1823\x1829\x182d\x1823\x182f"},
    {"Georgian", L"\x10d2\x10d0\x10db\x10d0\x10e0\x10ef\x10dd\x10d1\x10d0"},
    {"Armenian", L"\x0532\x0561\x0580\x0565\x0582"},
    {"Amharic", L"\x1230\x120b\x121d"},
    {"Cherokee", L"\x13a3\x13cf\x13f2"},
    {"Inuktitut", L"\x1403\x14c4\x1483\x144e\x1450\x1466"},
    {"Yi", L"\xa188\xa320\xa071\xa0b7"},
    {"Vietnamese", L"Ti\x1ebfng Vi\x1ec7t"},
    {"Chinese", L"\x4f60\x597d\x4e16\x754c"},
    {"Rare Chinese", L"\xd842\xdfb7\xd840\xdc0b\xd844\xde3d"}, /* most others need another font (#200) */
    {"Japanese", L"\x3053\x3093\x306b\x3061\x306f"},
    {"Korean", L"\xc548\xb155\xd558\xc138\xc694"},
    {"Emoji", L"\xd83d\xde00\xd83d\xdc4d\x2764"},
    {"Egyptian", L"\xd80c\xdc00\xd80c\xdc50\xd80c\xdced"},
    /* one letter of every font that NeoDesk links, and that Windows 11 shows too */
    {"Other scripts", L"\x1100\x2316\x0904\x0e01\x05ef\x0d85\x0f00\x0780\xfb05\x219a\xa000\xd80c\xdc00\x1401\x1200\x216c"
     L"\xa500\x060b\x1000\x10a0\x13a0\x1810\x1780\x2c80\x0d04\xd804\xdc03\x0c05\x0980\x0531\x2c00\x0b05"
     L"\x0c80\x0a85\xa984\x16a0\xd83a\xdd00\xa6a0\x0e81\x1980\xd801\xdc00\x0a05\x0710\xd803\xdc00"
     L"\xd801\xdcb0\x0b83\xd804\xdd03\xd802\xde00\xabc0\x07c0\x2d30\xa840\xa4d0\x1c50\xd801\xdd00"
     L"\xd800\xdf00\x1950\xd804\xdcd0\xd802\xde60\xd802\xdc40\xd801\xdc80\x1a00\xd802\xdf40\x1681"
     L"\xd800\xdf30\xd802\xdf60\xd802\xdda0\x23ba\x23eb"},
};

static HDC dc;
static DWORD *pixels;
static DWORD boxes[2][WIDTH * HEIGHT];

static void draw(const WCHAR *text, int length, BOOL field)
{
    SCRIPT_STRING_ANALYSIS analysis;

    memset(pixels, 0xff, WIDTH * HEIGHT * sizeof(*pixels));
    if (field)
    {
        if (FAILED(ScriptStringAnalyse(dc, text, length, 3 * length + 16, -1, SSA_GLYPHS | SSA_FALLBACK | SSA_LINK,
                                       0, NULL, NULL, NULL, NULL, NULL, &analysis)))
            return;
        ScriptStringOut(analysis, 8, 8, 0, NULL, 0, 0, FALSE);
        ScriptStringFree(&analysis);
    }
    else
        ExtTextOutW(dc, 8, 8, 0, NULL, text, length, NULL);
    GdiFlush();
}

/* Count the characters that come out as nothing, or like one that no font has. */
static int count_missing(const WCHAR *text, BOOL field)
{
    int i, j, length, ink, missing = 0;

    /* U+0378 and U+1FFF0 are not assigned. The second one can come out as two boxes. */
    draw(L"\x0378", 1, field);
    memcpy(boxes[0], pixels, sizeof(boxes[0]));
    draw(L"\xd83f\xdff0", 2, field);
    memcpy(boxes[1], pixels, sizeof(boxes[1]));
    for (i = 0; text[i]; i += length)
    {
        length = IS_HIGH_SURROGATE(text[i]) ? 2 : 1;
        if (text[i] == ' ') continue;
        draw(text + i, length, field);
        for (j = ink = 0; j < WIDTH * HEIGHT; j++) ink += (pixels[j] & 0xffffff) != 0xffffff;
        missing += !ink || !memcmp(boxes[length - 1], pixels, sizeof(boxes[0]));
    }
    return missing;
}

static int CALLBACK count_texts(HDC target, HANDLETABLE *table, const ENHMETARECORD *record, int handles, LPARAM count)
{
    (void)target, (void)table, (void)handles;
    *(int *)count += record->iType == EMR_EXTTEXTOUTW;
    return 1;
}

int main(void)
{
    BITMAPINFO info = {{sizeof(BITMAPINFOHEADER), WIDTH, -HEIGHT, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0, 0, 0, 0}}};
    int count = 0, field;
    HENHMETAFILE file;
    HDC screen = dc = CreateCompatibleDC(NULL);
    HFONT font;
    size_t i;
    WCHAR c;

    SelectObject(dc, CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0));
    font = CreateFontW(-32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, NONANTIALIASED_QUALITY, 0, L"Tahoma");
    SelectObject(dc, font);
    for (i = 0; i < ARRAYSIZE(languages); i++)
    {
        printf("%s", languages[i].language);
        for (field = 0; field < 2; field++)
            printf(", %s: %d missing", field ? "text field" : "label", count_missing(languages[i].text, field));
        printf("\n");
        fflush(stdout);
    }

    dc = CreateEnhMetaFileW(NULL, NULL, NULL, NULL);
    SelectObject(dc, font);
    ExtTextOutW(dc, 0, 0, 0, NULL, languages[0].text, lstrlenW(languages[0].text), NULL);
    file = CloseEnhMetaFile(dc);
    EnumEnhMetaFile(NULL, file, count_texts, &count, NULL);
    printf("texts in a metafile: %d\n", count);

    /* A few of these have no picture, or are marks without a letter to put them on. */
    dc = screen;
    for (c = 0x0590; c < 0x1900; c++) draw(&c, 1, FALSE);
    printf("every character alone: done\n");
    return 0;
}
