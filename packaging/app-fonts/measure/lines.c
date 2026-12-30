/* lines.c: what GDI makes of a request for a line of 1 to 300 pixels, for every real style. lines.py reads it.
 * family|weight|italic|ascent,descent,letter size for each height|how many widths aren't the design width, scaled by the height of the line; scaled by the letter size; the width at the plain letter size
 * and if neither the first nor the last is 0:|the last number for each letter size: size:count ...|for each character the letter sizes that count for the first: hex:size,size ... */
#include <windows.h>
#include <stdio.h>
#define LINES 300
static HDC dc; static const WCHAR *family; static int seen[64], count; static WCHAR chars[65536], c[65536]; static WORD glyphs[65536], g[65536]; static int nchars;
static BYTE odd[65536][LINES + 1]; static int changed[LINES + 1], by_line, by_size, by_plain;
static int scaled(int width, int scale) { return (int)(((LONGLONG)width * scale + 0x8000) >> 16); }
static void use(LOGFONTW *f, int height) { f->lfHeight = height; DeleteObject(SelectObject(dc, CreateFontIndirectW(f))); }
static void compare(LOGFONTW *f, int em, int units, const int *design, int n)
{
    static int w[65536], plain[65536]; int h, i, size = 0; TEXTMETRICW t;
    memset(odd, 0, sizeof(odd)); memset(changed, 0, sizeof(changed)); by_line = by_size = by_plain = 0;
    for (h = 1; h <= LINES; h++)
    {
        int line = max(MulDiv(h, 65536, units), MulDiv(2, 65536, em)), letters;
        use(f, h); GetTextMetricsW(dc, &t); GetCharWidthI(dc, 0, n, g, w); letters = MulDiv(t.tmHeight - t.tmInternalLeading, 65536, em);
        if (t.tmHeight - t.tmInternalLeading != size) { size = t.tmHeight - t.tmInternalLeading; use(f, -size); GetCharWidthI(dc, 0, n, g, plain); }
        for (i = 0; i < n && size > 2; i++) { if (w[i] != scaled(design[i], line)) { by_line++; odd[i][size] = 1; } by_size += w[i] != scaled(design[i], letters); if (w[i] != plain[i]) { by_plain++; changed[size]++; } }
    }
}
static int CALLBACK style(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    static int design[65536]; static BYTE buf[8192]; OUTLINETEXTMETRICW *o = (void *)buf; TEXTMETRICW t; LOGFONTW f = {0}; int key = lf->lfWeight * 2 + !!lf->lfItalic, i, h, em, units, n = 0, few = 0;
    if (type != TRUETYPE_FONTTYPE || _wcsnicmp(lf->lfFaceName, family, LF_FACESIZE - 1)) return 1;
    for (i = 0; i < count; i++) if (seen[i] == key) return 1;
    seen[count++] = key; lstrcpynW(f.lfFaceName, family, LF_FACESIZE); f.lfWeight = lf->lfWeight; f.lfItalic = lf->lfItalic; f.lfCharSet = DEFAULT_CHARSET;
    use(&f, -1000); GetOutlineTextMetricsW(dc, sizeof(buf), o); em = o->otmEMSquare; use(&f, -em); GetTextMetricsW(dc, &t); units = t.tmHeight; printf("%ls|%ld|%d|", family, lf->lfWeight, !!lf->lfItalic);
    GetGlyphIndicesW(dc, chars, nchars, glyphs, GGI_MARK_NONEXISTING_GLYPHS); for (i = 0; i < nchars; i++) if (glyphs[i] != 0xffff) { few += chars[i] < 0x7f; g[n] = glyphs[i]; c[n++] = chars[i]; }
    GetCharWidthI(dc, 0, n, g, design); for (h = 1; h <= LINES; h++) { use(&f, h); GetTextMetricsW(dc, &t); printf("%s%ld,%ld,%ld", h > 1 ? " " : "", t.tmAscent, t.tmDescent, t.tmHeight - t.tmInternalLeading); }
    /* the letters A to Z show how a font works; only one that mixes both ways needs all characters */
    compare(&f, em, units, design, few ? few : n); if (few && by_line && by_plain) compare(&f, em, units, design, n);
    printf("|%d %d %d|", by_line, by_size, by_plain);
    if (by_line && by_plain)
    {
        for (h = 1; h <= LINES; h++) if (changed[h]) printf("%d:%d ", h, changed[h]);
        printf("|"); for (i = 0; i < n; i++) { printf("%x:", c[i]); for (h = 1; h <= LINES; h++) if (odd[i][h]) printf("%d,", h); printf(" "); }
    }
    printf("\n"); fflush(stdout); return 1;
}
int wmain(int argc, WCHAR **argv)
{
    int i; for (i = 0x20; i < 0xfffe; i++) if ((i < 0x3000 || i > 0x9fff) && (i < 0xa000 || i > 0xdfff)) chars[nchars++] = i;
    dc = CreateCompatibleDC(NULL);
    for (i = 1; i < argc; i++) { LOGFONTW lf = {0}; lf.lfCharSet = DEFAULT_CHARSET; family = argv[i]; lstrcpynW(lf.lfFaceName, family, LF_FACESIZE); count = 0; EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style, 0, 0); }
    return 0;
}
