/* bold.c: from which size on the letters that GDI makes bold are one pixel wider than the normal ones, for every real
 * style without a bold one. Before that, they are one pixel wider than those of the smaller size that GDI draws them
 * with. Sizes 51..254 px, below both are the same; 1 stands for always, 255 for never.
 * family|weight|italic|the usual size|hex:size ... for the characters with another one */
#include <windows.h>
#include <stdio.h>

#define FIRST 51
#define LAST 254

static HDC dc;
static WORD glyphs[65536];
static WCHAR chars[65536];
static int done; /* the styles of this family, two for each weight: GDI lists them once for each script */
static int count, normal[LAST + 1][65536], bold[LAST + 1][65536], from[65536], often[LAST + 2];

static void measure(LOGFONTW font, int size, int weight, int *widths)
{
    font.lfHeight = -size;
    font.lfWeight = weight;
    DeleteObject(SelectObject(dc, CreateFontIndirectW(&font)));
    GetCharWidthI(dc, 0, count, glyphs, widths);
}

static int CALLBACK style(const LOGFONTW *found, const TEXTMETRICW *metrics, DWORD type, LPARAM family)
{
    LOGFONTW font = *found;
    static WORD all[65536];
    int i, size, usual = 0;

    if (!(type & TRUETYPE_FONTTYPE) || font.lfWeight > FW_MEDIUM + 50) return 1;
    if (lstrcmpiW(font.lfFaceName, (const WCHAR *)family)) return 1;
    i = 1 << (font.lfWeight / 50 * 2 + !!font.lfItalic);
    if (done & i) return 1;
    done |= i;
    font.lfWidth = 0;
    font.lfHeight = -40;
    DeleteObject(SelectObject(dc, CreateFontIndirectW(&font)));
    for (i = 0; i < 65535; i++) chars[i] = i;
    GetGlyphIndicesW(dc, chars, 65535, all, GGI_MARK_NONEXISTING_GLYPHS);
    for (i = count = 0; i < 65535; i++)
        /* every 16th of the Chinese, Japanese and Korean ones, all others */
        if (all[i] != 0xffff && (i < 0x3000 || i >= 0xe000 || i % 16 == 0)) {
            glyphs[count] = all[i];
            chars[count++] = i;
        }
    /* a bold style of its own has other widths */
    measure(font, 40, font.lfWeight, normal[0]);
    measure(font, 40, FW_BOLD, bold[0]);
    for (i = 0; i < count; i++)
        if (bold[0][i] != normal[0][i] + !!normal[0][i]) return 1;

    for (size = FIRST - 1; size <= LAST; size++) {
        measure(font, size, font.lfWeight, normal[size]);
        measure(font, size, FW_BOLD, bold[size]);
    }
    memset(often, 0, sizeof(often));
    for (i = 0; i < count; i++) {
        int odd = 0, seen = 0;

        from[i] = 0;
        for (size = LAST; size >= FIRST; size--) {
            int own = normal[size][i], less = normal[size - (size - 1) / 50][i];

            own += !!own; /* marks without a width stay so */
            less += !!less;

            if (bold[size][i] == own) {
                if (bold[size][i] != less) seen = 1;
                if (from[i] && bold[size][i] != less) odd++;
            } else if (!from[i]) from[i] = size + 1;
            if (bold[size][i] != own && bold[size][i] != less) odd += 1000;
        }
        if (!from[i]) from[i] = 1;
        if (!seen) from[i] = from[i] == 1 ? 0 : 255; /* 0: no size tells */
        if (odd) fprintf(stderr, "%ls %ld %d: U+%04X has %d other sizes\n", (const WCHAR *)family, font.lfWeight,
                         !!font.lfItalic, chars[i], odd);
        often[from[i]]++;
    }
    for (i = 1; i <= 255; i++) if (often[i] > often[usual] || !usual) usual = i;
    printf("%ls|%ld|%d|%d|", (const WCHAR *)family, font.lfWeight, !!font.lfItalic, usual);
    for (i = 0; i < count; i++) if (from[i] && from[i] != usual) printf("%x:%d ", chars[i], from[i]);
    printf("\n");
    return 1;
}

int wmain(int argc, WCHAR **argv)
{
    int i;

    dc = CreateCompatibleDC(NULL);
    SetConsoleOutputCP(CP_UTF8);
    for (i = 1; i < argc; i++) {
        LOGFONTW font = {0};

        done = 0;
        font.lfCharSet = DEFAULT_CHARSET;
        lstrcpynW(font.lfFaceName, argv[i], LF_FACESIZE);
        EnumFontFamiliesExW(dc, &font, style, (LPARAM)argv[i], 0);
    }
    return 0;
}
