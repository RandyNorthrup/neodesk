/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells where the ink of a letter lies: the space around it, its box, and the picture. Bold and slanted letters are
 * made by GDI itself, because the font of this test has only upright ones. Used by windows-answers.py.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

#define EM 2048
#define UP 1900
#define DOWN 450
#define SCALED 0x0009 /* flags of a font whose widths follow the height exactly, */
#define WHOLE 0x0019  /* and of one with the widths of whole letter sizes */
#define MAX_POINTS 9
#define SMALLEST_TURNED 33 /* Windows cuts off a row of some smaller letters */

/* The fonts of this test tell in four ways how wide their letters are. The last one has a table of NeoDesk too. */
enum { EXACT, BY_SIZE, WITH_SCALED_SIZES, WITH_OWN_WIDTHS, WITH_BOLD_SIZES, FONTS };

/* The 64-bit and the 32-bit program run at the same time and have fonts of their own. */
static const char NAME[] = {sizeof(void *) == 8 ? 'P' : 'Q', 'b', 'x', 0};

/* A block, a line that is thinner than a pixel, slanted strokes, a letter that is higher than a line,
 * a mark without a width, and a letter that is narrower than a pixel in small sizes */
static const struct {
    int width, count;
    int points[MAX_POINTS][2];
} LETTERS[] = {
    {1000, 4, {{100, 0}, {100, 1400}, {900, 1400}, {900, 0}}}, /* for missing characters */
    {1385, 4, {{131, 0}, {131, 1467}, {1239, 1467}, {1239, 0}}},
    {579, 4, {{237, 11}, {237, 1479}, {333, 1479}, {333, 11}}},
    {1431, 7, {{23, 1451}, {239, 1451}, {711, 353}, {1187, 1451}, {1399, 1451}, {811, 7}, {613, 7}}},
    {1079, 4, {{97, -731}, {97, 2417}, {983, 2417}, {983, -731}}},
    {0, 4, {{-400, 1500}, {-400, 1700}, {-100, 1700}, {-100, 1500}}},
    {20, 4, {{0, 0}, {0, 1400}, {20, 1400}, {20, 0}}},
};

static const int HEIGHTS[] = {7, 9, 13, 20, 33, 50, 51, 77, 100, 101, 151, 230};

struct table {
    const char *tag;
    BYTE data[1024];
    DWORD size;
};

static void put16(struct table *table, int value)
{
    table->data[table->size++] = (BYTE)(value >> 8);
    table->data[table->size++] = (BYTE)value;
}

static void put32(struct table *table, DWORD value)
{
    put16(table, value >> 16);
    put16(table, value & 0xffff);
}

static void put_words(struct table *table, const int *values, int count)
{
    int i;

    for (i = 0; i < count; i++) put16(table, values[i]);
}

/* Write the outlines of all letters, the places where they begin, and their widths. */
static void put_letters(struct table *outlines, struct table *places, struct table *widths)
{
    int i, j, k;

    for (i = 0; i < (int)ARRAYSIZE(LETTERS); i++) {
        int box[4] = {EM, EM, -EM, -EM}, last[2] = {0, 0};

        for (j = 0; j < LETTERS[i].count; j++)
            for (k = 0; k < 2; k++) {
                box[k] = min(box[k], LETTERS[i].points[j][k]);
                box[k + 2] = max(box[k + 2], LETTERS[i].points[j][k]);
            }
        put16(places, outlines->size / 2);
        put_words(widths, (const int[]){LETTERS[i].width, box[0]}, 2);
        put16(outlines, 1);
        put_words(outlines, box, 4);
        put_words(outlines, (const int[]){LETTERS[i].count - 1, 0}, 2);
        for (j = 0; j < LETTERS[i].count; j++) outlines->data[outlines->size++] = 1; /* a corner */
        for (k = 0; k < 2; k++)
            for (j = 0; j < LETTERS[i].count; j++) {
                put16(outlines, LETTERS[i].points[j][k] - last[k]);
                last[k] = LETTERS[i].points[j][k];
            }
        if (outlines->size % 2) outlines->data[outlines->size++] = 0;
    }
    put16(places, outlines->size / 2);
}

/* Write the family name in US English for Windows, also as style, full name, and so on. */
static void put_name(struct table *table, int number)
{
    static const int IDS[] = {1, 2, 3, 4, 6};
    const int count = ARRAYSIZE(IDS);
    char name[8];
    int length = sprintf(name, "%s%d", NAME, number), i;

    put_words(table, (const int[]){0, count, 6 + 12 * count}, 3);
    for (i = 0; i < count; i++) put_words(table, (const int[]){3, 1, 0x409, IDS[i], 2 * length, 0}, 6);
    for (i = 0; i < length; i++) put16(table, name[i]);
}

/* Write from which size on the widths of the letters are scaled ones: for A at once, for B later, for C never. */
static void put_scaled_sizes(struct table *table)
{
    static const BYTE BEGIN[ARRAYSIZE(LETTERS)] = {1, 1, 100, 255, 255, 1, 1};

    table->tag = "LTSH";
    put_words(table, (const int[]){0, ARRAYSIZE(LETTERS)}, 2);
    memcpy(table->data + table->size, BEGIN, sizeof(BEGIN));
    table->size += sizeof(BEGIN);
}

/* Write the widths in pixels at two sizes. They are 5 pixels larger than the scaled ones. The last letter has none. */
static void put_own_widths(struct table *table)
{
    static const int AT[] = {77, 100};
    int i, j;

    table->tag = "hdmx";
    put_words(table, (const int[]){0, ARRAYSIZE(AT), 0, 12}, 4);
    for (i = 0; i < (int)ARRAYSIZE(AT); i++) {
        BYTE *record = table->data + table->size;

        record[0] = (BYTE)AT[i];
        for (j = 0; j < (int)ARRAYSIZE(LETTERS); j++) {
            if (j < (int)ARRAYSIZE(LETTERS) - 1) record[2 + j] = (BYTE)((LETTERS[j].width * AT[i] + EM / 2) / EM + 5);
            record[1] = max(record[1], record[2 + j]);
        }
        table->size += 12;
    }
}

/* Write from which size on a bold letter is one pixel wider than the normal one, and not than the smaller one that it
 * is made of. Windows knows that from the other tables, and has no such table. */
static void put_bold_sizes(struct table *table)
{
    static const BYTE BEGIN[] = {1, 1, 79, 255}; /* the last one is also for all other letters */

    table->tag = "NDbd";
    put_words(table, (const int[]){0, ARRAYSIZE(BEGIN)}, 2);
    memcpy(table->data + table->size, BEGIN, sizeof(BEGIN));
    table->size += sizeof(BEGIN);
}

/* Make a font with the characters A to F. */
static DWORD make_font(BYTE *made, int number)
{
    enum {
        FROM,
        BOLD,
        SIZES,
        CHARACTERS,
        OUTLINES,
        OWN,
        HEAD,
        LINES,
        WIDTHS,
        PLACES,
        LIMITS,
        NAMES,
        SCRIPT,
        START,
        ALL
    };
    static struct table tables[ALL];
    static const int LETTER_COUNT = ARRAYSIZE(LETTERS);
    struct table header = {"", {0}, 0};
    const int flags = number == EXACT ? SCALED : WHOLE;
    const int count = ALL - 3 + (number >= WITH_SCALED_SIZES) + (number == WITH_BOLD_SIZES);
    DWORD end = 12 + 16 * count;
    int i;

    memset(tables, 0, sizeof(tables));
    if (number == WITH_SCALED_SIZES) put_scaled_sizes(&tables[FROM]);
    if (number >= WITH_OWN_WIDTHS) put_own_widths(&tables[OWN]);
    if (number == WITH_BOLD_SIZES) put_bold_sizes(&tables[BOLD]);
    tables[SIZES].tag = "OS/2";
    put_words(&tables[SIZES], (const int[]){3, 1100, 400, 5, 0, 1301, 1202, 0, 153}, 9);
    put_words(&tables[SIZES], (const int[]){1301, 1202, 0, 754, 90, 500, 0}, 7);
    tables[SIZES].size += 10; /* the look */
    put_words(&tables[SIZES], (const int[]){0, 1, 0, 0, 0, 0, 0, 0, 0x4e45, 0x4f44, 0x40, 'A', 'F'}, 13);
    put_words(&tables[SIZES], (const int[]){UP, -DOWN, 0, UP, DOWN, 0, 1, 0, 0, 1000, 1467, 0, ' ', 1}, 14);
    tables[CHARACTERS].tag = "cmap";
    put_words(&tables[CHARACTERS], (const int[]){0, 1, 3, 1, 0, 12}, 6);
    put_words(&tables[CHARACTERS], (const int[]){4, 32, 0, 4, 4, 1, 0, 'F', 0xffff, 0, 'A', 0xffff}, 12);
    put_words(&tables[CHARACTERS], (const int[]){1 - 'A', 1, 0, 0}, 4);
    tables[OUTLINES].tag = "glyf";
    tables[PLACES].tag = "loca";
    tables[WIDTHS].tag = "hmtx";
    put_letters(&tables[OUTLINES], &tables[PLACES], &tables[WIDTHS]);
    tables[HEAD].tag = "head";
    put_words(&tables[HEAD], (const int[]){1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, flags, EM, 0, 0, 0, 0, 0, 0, 0, 0}, 18);
    put_words(&tables[HEAD], (const int[]){0, -731, 1431, 2417, 0, 6, 2, 0, 0}, 9);
    tables[LINES].tag = "hhea";
    put_words(&tables[LINES], (const int[]){1, 0, UP, -DOWN, 0, 1431, 0, 0, 1399, 1, 0, 0, 0, 0, 0, 0, 0}, 17);
    put16(&tables[LINES], LETTER_COUNT);
    tables[LIMITS].tag = "maxp";
    put_words(&tables[LIMITS], (const int[]){1, 0, LETTER_COUNT, MAX_POINTS, 1, 0, 0, 1, 0, 0, 0, 0, 16, 0, 0, 0}, 16);
    tables[NAMES].tag = "name";
    put_name(&tables[NAMES], number);
    tables[SCRIPT].tag = "post";
    put_words(&tables[SCRIPT], (const int[]){3, 0, 0, 0, -200, 100, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0}, 16);
    /* A program that does nothing. With a shorter one, the font library would move the letters to the pixels. */
    tables[START].tag = "prep";
    put_words(&tables[START], (const int[]){0xb000, 0x21b0, 0x0021, 0xb000, 0x21b0, 0x0021}, 6);

    put32(&header, 0x10000);
    put_words(&header, (const int[]){count, 128, 3, 16 * count - 128}, 4);
    for (i = 0; i < ALL; i++) {
        if (!tables[i].tag) continue;
        memcpy(header.data + header.size, tables[i].tag, 4);
        header.size += 4;
        put32(&header, 0);
        put32(&header, end);
        put32(&header, tables[i].size);
        memcpy(made + end, tables[i].data, tables[i].size);
        end = (end + tables[i].size + 3) & ~3u;
    }
    memcpy(made, header.data, header.size);
    return end;
}

static HFONT make_handle(const WCHAR *family, int size, int turn, BOOL bold, BOOL slanted)
{
    return CreateFontW(-size, 0, turn, turn, bold ? 700 : 400, slanted, 0, 0, DEFAULT_CHARSET, OUT_TT_ONLY_PRECIS, 0, 0,
                       0, family);
}

struct picture {
    GLYPHMETRICS box;
    BYTE dots[0x10000];
};

static BOOL get_picture(HDC dc, WCHAR letter, struct picture *picture)
{
    static const MAT2 PLAIN = {{0, 1}, {0, 0}, {0, 0}, {0, 1}};

    memset(&picture->box, 0, sizeof(picture->box));
    return GetGlyphOutlineW(dc, letter, GGO_BITMAP, &picture->box, sizeof(picture->dots), picture->dots, &PLAIN) !=
           GDI_ERROR;
}

/* Is there a dot right of the start of the letter and above the base line? */
static BOOL has_dot(const struct picture *picture, int x, int y)
{
    unsigned int column = x - picture->box.gmptGlyphOrigin.x, row = picture->box.gmptGlyphOrigin.y - y;

    if (column >= picture->box.gmBlackBoxX || row >= picture->box.gmBlackBoxY) return FALSE;
    return picture->dots[row * ((picture->box.gmBlackBoxX + 31) / 32 * 4) + column / 8] >> (7 - column % 8) & 1;
}

/* Show the box of the ink. In upright letters, each row of it must have some: Windows cuts turned ones off. */
static void show_picture(HDC dc, WCHAR letter, BOOL upright)
{
    static struct picture picture;
    unsigned int rows = 0, x, y;

    if (!get_picture(dc, letter, &picture)) {
        printf("no picture");
        return;
    }
    for (y = 0; y < picture.box.gmBlackBoxY; y++) {
        for (x = 0; x < picture.box.gmBlackBoxX; x++)
            if (has_dot(&picture, picture.box.gmptGlyphOrigin.x + x, picture.box.gmptGlyphOrigin.y - y)) break;
        rows += x < picture.box.gmBlackBoxX;
    }
    printf("%ld,%ld %ux%u", picture.box.gmptGlyphOrigin.x, picture.box.gmptGlyphOrigin.y, picture.box.gmBlackBoxX,
           picture.box.gmBlackBoxY);
    if (upright && rows != picture.box.gmBlackBoxY) printf(" ink in %u", rows);
}

/* Is a bold letter a smaller thin one that is drawn several times, further to the right and further up? */
static BOOL is_drawn_again(HDC dc, const WCHAR *family, WCHAR letter, int size, int turn, BOOL slanted)
{
    static const int RIGHT[4][2] = {{1, 0}, {0, 1}, {-1, 0}, {0, -1}};
    static struct picture thin, bold;
    const int more = (size - 1) / 50, *right = RIGHT[turn / 900], *up = RIGHT[(turn / 900 + 1) % 4];
    HGDIOBJ old = SelectObject(dc, make_handle(family, size - more, turn, FALSE, slanted));
    int x, y, i, j;

    if (!get_picture(dc, letter, &thin)) return FALSE;
    DeleteObject(SelectObject(dc, make_handle(family, size, turn, TRUE, slanted)));
    if (!get_picture(dc, letter, &bold)) return FALSE;
    DeleteObject(SelectObject(dc, old));
    for (y = -2 * size; y < 2 * size; y++)
        for (x = -2 * size; x < 2 * size; x++) {
            BOOL dot = FALSE;

            for (i = 0; i <= more + 1; i++)
                for (j = 0; j <= more; j++)
                    dot |= has_dot(&thin, x - i * right[0] - j * up[0], y - i * right[1] - j * up[1]);
            if (dot != has_dot(&bold, x, y)) return FALSE;
        }
    return TRUE;
}

/* For each size: the space left of the ink, the ink and the space right of it; the box */
static void show_letter(HDC dc, const WCHAR *family, WCHAR letter, int turn, BOOL bold, BOOL slanted)
{
    int i, shown = 0;

    printf("%c%s%s", (char)letter, bold ? " bold" : "", slanted ? " slanted" : "");
    if (turn) printf(" turned %d", turn / 10);
    printf(":\n");
    for (i = 0; i < (int)ARRAYSIZE(HEIGHTS); i++) {
        ABC abc = {0};
        HGDIOBJ old;

        if (turn && HEIGHTS[i] < SMALLEST_TURNED) continue;
        old = SelectObject(dc, make_handle(family, HEIGHTS[i], turn, bold, slanted));
        printf("%s%d:", shown % 3 ? "  " : "    ", HEIGHTS[i]);
        if (!turn && GetCharABCWidthsW(dc, letter, letter, &abc)) printf("%d+%u+%d ", abc.abcA, abc.abcB, abc.abcC);
        show_picture(dc, letter, !turn);
        if (++shown % 3 == 0) printf("\n");
        DeleteObject(SelectObject(dc, old));
    }
    if (shown % 3) printf("\n");
}

/* Show how wide A, B, and C are, normal and bold. */
static void show_widths(HDC dc, const WCHAR *family)
{
    int i, j, bold;

    for (i = 0; i < (int)ARRAYSIZE(HEIGHTS); i++) {
        INT widths[2][3] = {{0}};

        for (bold = 0; bold < 2; bold++) {
            HGDIOBJ old = SelectObject(dc, make_handle(family, HEIGHTS[i], 0, bold, FALSE));

            GetCharWidth32W(dc, 'A', 'C', widths[bold]);
            DeleteObject(SelectObject(dc, old));
        }
        printf("%s%d:", i % 4 ? "  " : "    ", HEIGHTS[i]);
        for (j = 0; j < 3; j++) printf("%s%d/%d", j ? "," : "", widths[0][j], widths[1][j]);
        if (i % 4 == 3) printf("\n");
    }
}

/* Do the bold letters of the font with NeoDesk's own table have the widths that it asks for? */
static BOOL follows_own_table(HDC dc, const WCHAR *family)
{
    /* the size of the font, and those that give the widths of A, B and C */
    static const int SIZES[][4] = {{77, 77, 76, 76}, {78, 78, 77, 77}, {79, 79, 79, 78}, {100, 100, 100, 99}};
    int i, j;

    if (!GetProcAddress(GetModuleHandleW(L"ntdll"), "wine_get_version")) return TRUE;
    for (i = 0; i < (int)ARRAYSIZE(SIZES); i++) {
        HGDIOBJ old = SelectObject(dc, make_handle(family, SIZES[i][0], 0, TRUE, FALSE));
        INT widths[3] = {0};

        GetCharWidth32W(dc, 'A', 'C', widths);
        DeleteObject(SelectObject(dc, old));
        for (j = 0; j < 3; j++) {
            const int size = SIZES[i][1 + j], more = size == 77 || size == 100 ? 6 : 1;

            if (widths[j] != (LETTERS[1 + j].width * size + EM / 2) / EM + more) return FALSE;
        }
    }
    return TRUE;
}

int main(void)
{
    static const char *const KINDS[WITH_BOLD_SIZES] = {"exact", "of whole letter sizes", "partly scaled",
                                                       "partly in a table"};
    static BYTE made[0x4000];
    HDC dc = CreateCompatibleDC(NULL);
    WCHAR folder[MAX_PATH], path[FONTS][MAX_PATH + 32], family[FONTS][8], letter;
    int i, j, style, turn, count = 0, same = 0;

    GetTempPathW(MAX_PATH, folder);
    for (i = 0; i < FONTS; i++) {
        DWORD length = make_font(made, i), written;
        HANDLE file;

        swprintf(family[i], ARRAYSIZE(family[i]), L"%hs%d", NAME, i);
        swprintf(path[i], ARRAYSIZE(path[i]), L"%ls%ls.ttf", folder, family[i]);
        file = CreateFileW(path[i], GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(file, made, length, &written, NULL);
        CloseHandle(file);
        if (AddFontResourceExW(path[i], FR_PRIVATE, NULL) != 1) printf("not added\n");
    }

    for (letter = 'A'; letter <= 'D'; letter++)
        for (style = 0; style < 4; style++) show_letter(dc, family[0], letter, 0, style & 1, style & 2);
    show_letter(dc, family[0], 'C', 900, FALSE, FALSE);
    show_letter(dc, family[0], 'C', 900, TRUE, TRUE);
    show_letter(dc, family[0], 'C', 1800, TRUE, FALSE);
    show_letter(dc, family[0], 'C', 2700, TRUE, FALSE);
    /* The last letter is cut off at the height of the line. */
    for (letter = 'A'; letter <= 'C'; letter++)
        for (turn = 0; turn < 3600; turn += 900)
            for (i = 0; i < (int)ARRAYSIZE(HEIGHTS); i++) {
                if (turn && HEIGHTS[i] < SMALLEST_TURNED) continue;
                same += is_drawn_again(dc, family[0], letter, HEIGHTS[i], turn, FALSE);
                count++;
            }
    printf("%d of %d bold letters are thin ones drawn again\n", same, count);
    for (i = 0; i < WITH_BOLD_SIZES; i++) {
        printf("widths %s, normal and bold:\n", KINDS[i]);
        show_widths(dc, family[i]);
    }
    printf("a mark without a width and a very narrow letter, bold:");
    for (i = 0; i < WITH_BOLD_SIZES; i++)
        for (j = 0; j < 2; j++) {
            HGDIOBJ old = SelectObject(dc, make_handle(family[i], j ? 77 : 20, 0, TRUE, FALSE));
            INT widths[2] = {-1, -1};

            GetCharWidth32W(dc, 'E', 'F', widths);
            DeleteObject(SelectObject(dc, old));
            printf(" %d,%d", widths[0], widths[1]);
        }
    printf("\nthe font with bold widths of its own: ");
    printf("%s\n", follows_own_table(dc, family[WITH_BOLD_SIZES]) ? "yes" : "no");

    for (i = 0; i < FONTS; i++) {
        RemoveFontResourceExW(path[i], FR_PRIVATE, NULL);
        DeleteFileW(path[i]);
    }
    return 0;
}
