/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if a text whose letters are from several fonts is drawn like its letters one after the other (issue #242), if
 * it has one underline (issue #243), and if its font depends on the texts before it (issue #244).
 * Used by windows-answers.py. A label is drawn with ExtTextOutW(), a text field with ScriptStringOut().
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <usp10.h>

#define WIDTH 900
#define HEIGHT 80
#define LEFT 8

/* | is between the letters, and is not drawn */
static const struct
{
    const char *name;
    const WCHAR *text;
} texts[] = {
    {"emoji, bold letters", L"\xd83d\xde00|\xd835\xddd5|\xd835\xddfc|\xd835\xddf9|\xd835\xddf1|\xd83c\xdf89"},
    {"emoji, spaces", L"\xd83d\xde00| |\xd83d\xde00| |\xd83d\xde00"},
    {"Latin, emoji, bold letter", L"H|i| |\xd83d\xde00| |\xd835\xdc00| |o|k"},
    {"Chinese, emoji", L"\x4e2d|\x6587|\xd83d\xde00|\x4e2d"},
    {"Chinese, rare letter", L"\x4e2d|\xd840\xdc00|\x6587"},
    {"rare letters of two fonts", L"\xd840\xdc00|\xd880\xdc01"},
    {"rare letters, commas", L"\xd840\xdc00|\xff0c|\xd840\xdc01|\x3002|\xd83d\xde00"},
    {"clef, emoji", L"\xd834\xdd1e| |\xd834\xdd22| |\xd83d\xde00"},
    {"domino, card, emoji", L"\xd83c\xdc30|\xd83c\xdca1|\xd83d\xde00"},
    {"joker, card", L"\xd83c\xdccf|\xd83c\xdca1|\xd83c\xdccf"},
    {"star, card, umbrella, emoji", L"\x2605|\xd83c\xdca1|\x2602|\xd83d\xde00|\x260e"},
    {"mahjong, emoji", L"\xd83c\xdc04|\xd83c\xdc00|\xd83d\xde00"},
    {"Gothic, runes, emoji", L"\xd800\xdf30|\x16a0|\xd800\xdf31|\xd83d\xde00"},
    {"hieroglyph, bold letter, cuneiform", L"\xd80c\xdc00|\xd835\xdc00|\xd80c\xdc01|\xd808\xdc00"},
    {"Korean, emoji", L"\xd55c|\xae00|\xd83d\xde00|\xd55c"},
    {"Japanese, emoji, bold letter", L"\x3042|\x30a2|\xd83d\xde00|\xd835\xddd5|\x3042"},
    {"squared letters, bold letters", L"\xd83c\xdd70|\xd835\xdc00|\xd83c\xdd97|\xd835\xdc01|\xd83c\xdd70\xfe0f"},
    {"bold letters, comma, emoji", L"\xd835\xdc00|,| |\xd835\xdc01|.| |\xd83d\xde00|!"},
    {"bold digits, emoji", L"\xd835\xdfcf|\xd835\xdfd0|\xd83d\xde00|\xd835\xdfd1"},
    {"accent on a bold letter, emoji", L"\xd835\xdc00\x0302|\xd83d\xde00"},
    {"skin color, bold letter", L"\xd83d\xdc4d\xd83c\xdffd|\xd835\xdc00|\xd83d\xdc4d\xd83c\xdffd"},
    {"emoji of two, bold letter", L"\xd83d\xdc69\x200d\xd83d\xdcbb|\xd835\xdc00|\xd83d\xde00"},
    {"flag, bold letter", L"\xd83c\xdde9\xd83c\xddea|\xd835\xdc00|\xd83c\xdde9\xd83c\xddea"},
    {"Arabic, emoji", L"\x0645\x0631\x062d\x0628\x0627 |\xd83d\xde00"},
    {"Hebrew, emoji, bold letter", L"\x05e9\x05dc\x05d5\x05dd |\xd83d\xde00|\xd835\xdc00"},
    {"Hindi, emoji", L"\x0928\x092e\x0938\x094d\x0924\x0947 |\xd83d\xde00"},
    {"Thai, emoji, bold letter", L"\x0e2a\x0e27\x0e31\x0e2a\x0e14\x0e35|\xd83d\xde00|\xd835\xdc00"},
    {"Ethiopic, spaces, emoji", L"\x1230\x120b\x121d| |\x12d3\x1208\x121d|,| |\xd83d\xde00"},
};

static HDC dc;
static DWORD *pixels, whole[WIDTH * HEIGHT];

static BOOL analyse(const WCHAR *text, int count, SCRIPT_STRING_ANALYSIS *analysis)
{
    return SUCCEEDED(ScriptStringAnalyse(dc, text, count, 3 * count + 16, -1, SSA_GLYPHS | SSA_FALLBACK | SSA_LINK, 0,
                                         NULL, NULL, NULL, NULL, NULL, analysis));
}

/* draw a text and return its width */
static int draw(int x, const WCHAR *text, int count, BOOL field)
{
    SCRIPT_STRING_ANALYSIS analysis;
    SIZE size = {0, 0};

    if (!field)
    {
        ExtTextOutW(dc, x, LEFT, 0, NULL, text, count, NULL);
        GetTextExtentPoint32W(dc, text, count, &size);
    }
    else if (analyse(text, count, &analysis))
    {
        ScriptStringOut(analysis, x, LEFT, 0, NULL, 0, 0, FALSE);
        size = *ScriptString_pSize(analysis);
        ScriptStringFree(&analysis);
    }
    GdiFlush();
    return size.cx;
}

static void clear(void)
{
    memset(pixels, 0xff, WIDTH * HEIGHT * sizeof(*pixels));
}

static int without_marks(const WCHAR *text, WCHAR *result)
{
    int count = 0;

    for (; *text; text++)
        if (*text != '|') result[count++] = *text;
    return count;
}

static const char *like_its_letters(const WCHAR *text, BOOL field)
{
    WCHAR plain[64];
    int length, x = LEFT;

    clear();
    draw(LEFT, plain, without_marks(text, plain), field);
    memcpy(whole, pixels, sizeof(whole));
    clear();
    for (; *text; text += length + (text[length] == '|'))
    {
        length = wcscspn(text, L"|");
        x += draw(x, text, length, field);
    }
    return memcmp(whole, pixels, sizeof(whole)) ? "different" : "same";
}

/* Is there a line from the start to the end of the text? */
static const char *line_below(const WCHAR *text, BOOL field)
{
    WCHAR plain[64];
    int x, y, width;

    clear();
    width = draw(LEFT, plain, without_marks(text, plain), field);
    for (y = 0; y < HEIGHT; y++)
    {
        for (x = LEFT; x < LEFT + width && (pixels[y * WIDTH + x] & 0xffffff) != 0xffffff; x++)
            ;
        if (width && x >= LEFT + width - 1) return "one line";
    }
    return "pieces";
}

static void select_font(int height, BOOL underline, BOOL strikeout)
{
    DeleteObject(SelectObject(dc, CreateFontW(height, 0, 0, 0, FW_NORMAL, FALSE, underline, strikeout, DEFAULT_CHARSET,
                                              0, 0, NONANTIALIASED_QUALITY, 0, L"Tahoma")));
}

int main(void)
{
    static const WCHAR arabic[] = L"\x0645\x0631\x062d\x0628\x0627";
    BITMAPINFO info = {{sizeof(info.bmiHeader), WIDTH, -HEIGHT, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0, 0, 0, 0}}};
    unsigned int i;
    SIZE before, after;

    dc = CreateCompatibleDC(NULL);
    SelectObject(dc, CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0));
    SetBkMode(dc, TRANSPARENT);

    /* the first text in this font, and again after a text with other letters */
    select_font(-28, FALSE, FALSE);
    draw(LEFT, L"\x4e2d\x6587 ab", 5, FALSE);
    GetTextExtentPoint32W(dc, arabic, 5, &before);
    select_font(-29, FALSE, FALSE);
    select_font(-28, FALSE, FALSE);
    draw(LEFT, arabic, 5, TRUE);
    draw(LEFT, arabic, 4, FALSE);
    draw(LEFT, arabic, 5, TRUE);
    {
        SCRIPT_STRING_ANALYSIS analysis;

        after.cx = 0;
        if (analyse(arabic, 5, &analysis))
        {
            after = *ScriptString_pSize(analysis);
            ScriptStringFree(&analysis);
        }
    }
    printf("Arabic after Chinese: %s\n", before.cx == after.cx ? "same" : "different");

    for (i = 0; i < ARRAYSIZE(texts); i++)
    {
        printf("%s: label %s, field %s\n", texts[i].name, like_its_letters(texts[i].text, FALSE),
               like_its_letters(texts[i].text, TRUE));
    }
    for (i = 0; i < ARRAYSIZE(texts); i++)
    {
        printf("%s:", texts[i].name);
        select_font(-28, TRUE, FALSE);
        printf(" underline %s %s,", line_below(texts[i].text, FALSE), line_below(texts[i].text, TRUE));
        select_font(-28, FALSE, TRUE);
        printf(" strikeout %s %s\n", line_below(texts[i].text, FALSE), line_below(texts[i].text, TRUE));
    }
    return 0;
}
