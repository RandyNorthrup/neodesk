/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if a text is measured and drawn at the right place: the widths of its letters (issue #251), a selection (issue
 * #245), a box that cuts it off (issue #246), turned text (issue #247), mirrored windows (issue #248), and metafiles,
 * which are used for printing (issue #250). Syllables that begin with a vowel letter must not freeze it (issue #252).
 * Used by windows-answers.py.
 */
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>
#include <usp10.h>

#define WIDTH 700
#define HEIGHT 700
#define WHITE 0xffffff
#define GREEN 0x00ff00
#define LEFT 300
#define TOP 300

static const struct
{
    const char *name;
    const WCHAR *text;
    int first, last; /* letters to select */
} texts[] = {
    {"Latin", L"Hello world", 2, 7},
    {"accent", L"ae\x0301z", 1, 3},
    {"emoji", L"a\xd83d\xde00z", 1, 3},
    {"emoji, bold letter", L"Hi \xd83d\xde00 \xd835\xdc00 ok", 3, 8},
    {"Arabic", L"\x0645\x0631\x062d\x0628\x0627", 1, 3},
    {"Hebrew", L"ab \x05e9\x05dc\x05d5\x05dd cd", 4, 6},
    {"Hindi", L"\x0928\x092e\x0938\x094d\x0924\x0947", 1, 2},
    {"Bengali", L"\x0995\x09bf\x09a4\x09cb", 0, 2},
    {"Tamil", L"\x0ba4\x0bca\x0bb2\x0bc8", 0, 2},
    {"Khmer", L"\x1781\x17d2\x1798\x17c2\x179a", 0, 4},
    {"Thai", L"\x0e01\x0e33\x0e19\x0e49", 0, 2},
    {"Burmese", L"\x1019\x103c\x1014\x103a", 0, 2},
    {"Chinese", L"\x4e2d\x6587\x4e2d", 1, 2},
};

/* a vowel letter, a sign that joins, and a consonant that is written below the vowel */
static const WCHAR *const vowels[] = {
    L"\x0905\x094d\x0930", L"\x0a05\x0a4d\x0a30", L"\x0a85\x0acd\x0ab0", L"\x0b06\x0b4d\x0b5f",
    L"\x0c06\x0c4d\x0c1b", L"\x0c86\x0ccd\x0caf", L"\x0d05\x0d4d\x0d2f",
};

static HDC dc;
static DWORD *pixels, other[WIDTH * HEIGHT];

static void clear(void)
{
    int i;

    for (i = 0; i < WIDTH * HEIGHT; i++) pixels[i] = WHITE;
}

/* the smallest box around all pixels of a color, or around everything that is not white */
static RECT find_box(DWORD color)
{
    RECT box = {WIDTH, HEIGHT, 0, 0};
    int x, y;

    GdiFlush();
    for (y = 0; y < HEIGHT; y++)
        for (x = 0; x < WIDTH; x++)
        {
            DWORD pixel = pixels[y * WIDTH + x] & 0xffffff;

            if (color == WHITE ? pixel == WHITE : pixel != color) continue;
            box.left = min(box.left, x);
            box.top = min(box.top, y);
            box.right = max(box.right, x + 1);
            box.bottom = max(box.bottom, y + 1);
        }
    return box;
}

static BOOL near_to(const RECT *box, double left, double top, double right, double bottom, int distance)
{
    return fabs(box->left - left) <= distance && fabs(box->top - top) <= distance &&
           fabs(box->right - right) <= distance && fabs(box->bottom - bottom) <= distance;
}

static void select_font(int angle, BOOL underline)
{
    DeleteObject(SelectObject(dc, CreateFontW(-28, 0, angle, angle, FW_NORMAL, FALSE, underline, FALSE, DEFAULT_CHARSET,
                                              0, 0, NONANTIALIASED_QUALITY, 0, L"Tahoma")));
}

static SCRIPT_STRING_ANALYSIS analyse(const WCHAR *text, DWORD flags)
{
    int count = wcslen(text);
    SCRIPT_STRING_ANALYSIS analysis;
    HRESULT result = ScriptStringAnalyse(dc, text, count, 3 * count + 16, -1,
                                         SSA_GLYPHS | SSA_FALLBACK | SSA_LINK | flags, 0, NULL, NULL, NULL, NULL, NULL,
                                         &analysis);

    if (SUCCEEDED(result)) return analysis;
    printf("ScriptStringAnalyse: %08lx\n", result);
    exit(1);
}

static const char *answer(BOOL right)
{
    return right ? "right" : "WRONG";
}

static BOOL letters_add_up(const WCHAR *text)
{
    int i, sum = 0, count = wcslen(text), ends[16], widths[16];
    SCRIPT_STRING_ANALYSIS analysis = analyse(text, 0);
    BOOL right;
    SIZE size;

    GetTextExtentExPointW(dc, text, count, 0, NULL, ends, &size);
    ScriptStringGetLogicalWidths(analysis, widths);
    for (i = 0; i < count; i++) sum += widths[i];
    right = ends[count - 1] == size.cx && sum == ScriptString_pSize(analysis)->cx;
    ScriptStringFree(&analysis);
    return right;
}

static BOOL is_selected(const WCHAR *text, int first, int last)
{
    COLORREF color = GetSysColor(COLOR_HIGHLIGHT);
    SCRIPT_STRING_ANALYSIS analysis = analyse(text, 0);
    int start, end, height = ScriptString_pSize(analysis)->cy;
    RECT box;

    ScriptStringCPtoX(analysis, first, FALSE, &start);
    ScriptStringCPtoX(analysis, last - 1, TRUE, &end);
    clear();
    ScriptStringOut(analysis, LEFT, TOP, 0, NULL, first, last, FALSE);
    ScriptStringFree(&analysis);
    box = find_box(RGB(GetBValue(color), GetGValue(color), GetRValue(color)));
    return near_to(&box, LEFT + min(start, end), TOP, LEFT + max(start, end), TOP + height, 2);
}

/* underlined, selected or not, as a label or as a text field */
static BOOL is_cut_off(const WCHAR *text)
{
    static const RECT clip = {LEFT + 10, TOP + 10, LEFT + 30, TOP + 40};
    SCRIPT_STRING_ANALYSIS analysis = analyse(text, 0);
    RECT box;

    clear();
    ExtTextOutW(dc, LEFT, TOP, ETO_CLIPPED, &clip, text, wcslen(text), NULL);
    ScriptStringOut(analysis, LEFT, TOP, ETO_CLIPPED, &clip, 0, 0, FALSE);
    ScriptStringOut(analysis, LEFT, TOP, ETO_CLIPPED, &clip, 0, 2, FALSE);
    ScriptStringFree(&analysis);
    box = find_box(WHITE);
    return box.left >= clip.left && box.top >= clip.top && box.right <= clip.right && box.bottom <= clip.bottom;
}

/* The background is a box that is turned with the text. */
static BOOL is_turned(const WCHAR *text, int degrees)
{
    double angle = degrees * 3.14159265358979 / 180, x = cos(angle), y = -sin(angle);
    SIZE size;
    RECT box;

    clear();
    SetBkMode(dc, OPAQUE);
    ExtTextOutW(dc, LEFT, TOP, 0, NULL, text, wcslen(text), NULL);
    SetBkMode(dc, TRANSPARENT);
    GetTextExtentPoint32W(dc, text, wcslen(text), &size);
    box = find_box(GREEN);
    return near_to(&box, LEFT + min(x * size.cx, 0) + min(-y * size.cy, 0),
                   TOP + min(y * size.cx, 0) + min(x * size.cy, 0),
                   LEFT + max(x * size.cx, 0) + max(-y * size.cy, 0),
                   TOP + max(y * size.cx, 0) + max(x * size.cy, 0), 5);
}

static void draw(const WCHAR *text, BOOL right_to_left, BOOL field)
{
    clear();
    if (field)
    {
        SCRIPT_STRING_ANALYSIS analysis = analyse(text, right_to_left ? SSA_RTL : 0);

        ScriptStringOut(analysis, LEFT, TOP, 0, NULL, 0, 0, FALSE);
        ScriptStringFree(&analysis);
    }
    else
    {
        ExtTextOutW(dc, LEFT, TOP, right_to_left ? ETO_RTLREADING : 0, NULL, text, wcslen(text), NULL);
    }
}

/* The drawing mode is for lines and shapes, not for text and its underline and background. */
static BOOL is_same_in_drawing_modes(const WCHAR *text)
{
    int mode;

    SetBkMode(dc, OPAQUE);
    clear();
    ExtTextOutW(dc, LEFT, TOP, 0, NULL, text, wcslen(text), NULL);
    GdiFlush();
    memcpy(other, pixels, sizeof(other));
    for (mode = R2_BLACK; mode <= R2_WHITE; mode++)
    {
        SetROP2(dc, mode);
        clear();
        ExtTextOutW(dc, LEFT, TOP, 0, NULL, text, wcslen(text), NULL);
        GdiFlush();
        if (memcmp(other, pixels, sizeof(other))) break;
    }
    SetROP2(dc, R2_COPYPEN);
    SetBkMode(dc, TRANSPARENT);
    return mode > R2_WHITE;
}

/* Mirrored output turns the direction of the paragraph around, and nothing else. */
static BOOL is_same_mirrored(const WCHAR *text, BOOL right_to_left, BOOL field)
{
    RECT box, mirrored;
    int y;

    draw(text, !right_to_left, field);
    box = find_box(WHITE);
    memcpy(other, pixels, sizeof(other));
    SetLayout(dc, LAYOUT_RTL);
    draw(text, right_to_left, field);
    mirrored = find_box(WHITE);
    SetLayout(dc, 0);
    if (box.top != mirrored.top || box.bottom != mirrored.bottom || box.right - box.left != mirrored.right - mirrored.left)
        return FALSE;
    for (y = box.top; y < box.bottom; y++)
        if (memcmp(&other[y * WIDTH + box.left], &pixels[y * WIDTH + mirrored.left],
                   (box.right - box.left) * sizeof(*pixels)))
            return FALSE;
    return TRUE;
}

/* The background, the underline, and the clip box of mirrored output. */
static BOOL is_box_mirrored(const WCHAR *text)
{
    static const RECT clip = {LEFT + 10, TOP + 10, LEFT + 30, TOP + 25};
    RECT box;

    clear();
    SetBkMode(dc, OPAQUE);
    SetLayout(dc, LAYOUT_RTL);
    ExtTextOutW(dc, LEFT, TOP, ETO_CLIPPED, &clip, text, wcslen(text), NULL);
    SetLayout(dc, 0);
    SetBkMode(dc, TRANSPARENT);
    box = find_box(WHITE);
    return near_to(&box, WIDTH - clip.right, clip.top, WIDTH - clip.left, clip.bottom, 0);
}

static BOOL is_same_in_a_metafile(const WCHAR *text)
{
    HDC metafile = CreateEnhMetaFileW(dc, NULL, NULL, NULL);
    ENHMETAHEADER header;
    HENHMETAFILE file;
    SIZE size;

    SelectObject(metafile, GetCurrentObject(dc, OBJ_FONT));
    ExtTextOutW(metafile, 0, 0, 0, NULL, text, wcslen(text), NULL);
    file = CloseEnhMetaFile(metafile);
    GetEnhMetaFileHeader(file, sizeof(header), &header);
    DeleteEnhMetaFile(file);
    GetTextExtentPoint32W(dc, text, wcslen(text), &size);
    return abs((int)(header.rclBounds.right - size.cx)) <= 2;
}

/* Wine did not return from this. */
static BOOL is_one_syllable(const WCHAR *text)
{
    SCRIPT_STRING_ANALYSIS analysis = analyse(text, 0);
    int i, x;
    BOOL right = TRUE;

    for (i = 0; text[i]; i++)
    {
        ScriptStringCPtoX(analysis, i, FALSE, &x);
        if (x) right = FALSE;
    }
    ScriptStringFree(&analysis);
    return right;
}

int main(void)
{
    static const WCHAR mixed[] = L"ab \x05e9\x05dc\x05d5\x05dd cd";
    static const int angles[] = {0, 30, 90, 135, 180, 270};
    BITMAPINFO info = {{sizeof(info.bmiHeader), WIDTH, -HEIGHT, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0, 0, 0, 0}}};
    SCRIPT_STRING_ANALYSIS analysis;
    unsigned int i, k;
    UINT order[16];

    dc = CreateCompatibleDC(NULL);
    SelectObject(dc, CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0));
    SetBkMode(dc, TRANSPARENT);
    SetBkColor(dc, RGB(0, 255, 0));

    for (i = 0; i < ARRAYSIZE(texts); i++)
    {
        const WCHAR *text = texts[i].text;

        select_font(0, FALSE);
        printf("%s: letters %s, selection %s, metafile %s,", texts[i].name, answer(letters_add_up(text)),
               answer(is_selected(text, texts[i].first, texts[i].last)), answer(is_same_in_a_metafile(text)));
        printf(" mirrored %s %s %s %s,", answer(is_same_mirrored(text, FALSE, FALSE)),
               answer(is_same_mirrored(text, TRUE, FALSE)), answer(is_same_mirrored(text, FALSE, TRUE)),
               answer(is_same_mirrored(text, TRUE, TRUE)));
        select_font(0, TRUE);
        printf(" with lines %s %s %s %s, box %s,", answer(is_same_mirrored(text, FALSE, FALSE)),
               answer(is_same_mirrored(text, TRUE, FALSE)), answer(is_same_mirrored(text, FALSE, TRUE)),
               answer(is_same_mirrored(text, TRUE, TRUE)), answer(is_box_mirrored(text)));
        printf(" cut off %s, drawing modes %s", answer(is_cut_off(text)), answer(is_same_in_drawing_modes(text)));
        select_font(300, TRUE);
        printf(" %s, turned", answer(is_same_in_drawing_modes(text)));
        for (k = 0; k < ARRAYSIZE(angles); k++)
        {
            select_font(angles[k] * 10, FALSE);
            printf(" %s", answer(is_turned(text, angles[k])));
        }
        printf("\n");
    }

    select_font(0, FALSE);
    analysis = analyse(mixed, 0);
    ScriptStringGetOrder(analysis, order);
    printf("order:");
    for (i = 0; i < wcslen(mixed); i++) printf(" %u", order[i]);
    printf("\ncut off without a box: %08lx\n",
           (unsigned long)ScriptStringOut(analysis, 0, 0, ETO_CLIPPED, NULL, 0, 0, FALSE));
    ScriptStringFree(&analysis);

    printf("syllables that begin with a vowel:");
    fflush(stdout);
    for (i = 0; i < ARRAYSIZE(vowels); i++) printf(" %s", answer(is_one_syllable(vowels[i])));
    printf("\n");
    return 0;
}
