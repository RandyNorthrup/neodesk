/* metrics.c: what GDI reports about the fonts of Windows 11: real styles, metrics, line height at every size, and the width of every character.
 * One line per real style:  family|weight|italic|charset|em|typo asc desc gap|win asc desc|mac asc desc|underscore size pos|strikeout size pos|x-height|cap height|heights (asc,desc for em 1..255)|widths (hex:width ...) */
#include <windows.h>
#include <stdio.h>
static HDC dc; static const WCHAR *family; static int seen[64], count;
static WCHAR chars[65536]; static WORD glyphs[65536]; static int nchars;
static int CALLBACK style(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    int key = lf->lfWeight * 2 + !!lf->lfItalic, i; LOGFONTW f = {0}; static BYTE buf[8192]; OUTLINETEXTMETRICW *o = (void *)buf; HFONT font;
    if (type != TRUETYPE_FONTTYPE || _wcsnicmp(lf->lfFaceName, family, LF_FACESIZE - 1)) return 1;
    for (i = 0; i < count; i++) if (seen[i] == key) return 1;
    seen[count++] = key;
    lstrcpynW(f.lfFaceName, family, LF_FACESIZE); f.lfWeight = lf->lfWeight; f.lfItalic = lf->lfItalic; f.lfCharSet = DEFAULT_CHARSET; f.lfHeight = -1000;
    SelectObject(dc, CreateFontIndirectW(&f)); GetOutlineTextMetricsW(dc, sizeof(buf), o); f.lfHeight = -(int)o->otmEMSquare; font = CreateFontIndirectW(&f); SelectObject(dc, font); GetOutlineTextMetricsW(dc, sizeof(buf), o);
    printf("%ls|%ld|%d|%d|%u|%d %d %d|%ld %ld|%d %d|%u %d|%u %d|%u|%u|", family, lf->lfWeight, !!lf->lfItalic, o->otmTextMetrics.tmCharSet, o->otmEMSquare, o->otmAscent, o->otmDescent, o->otmLineGap, o->otmTextMetrics.tmAscent, o->otmTextMetrics.tmDescent, o->otmMacAscent, o->otmMacDescent, o->otmsUnderscoreSize, o->otmsUnderscorePosition, o->otmsStrikeoutSize, o->otmsStrikeoutPosition, o->otmsXHeight, o->otmsCapEmHeight);
    for (i = 1; i < 256; i++) { TEXTMETRICW t; HFONT x; f.lfHeight = -i; x = CreateFontIndirectW(&f); SelectObject(dc, x); GetTextMetricsW(dc, &t); printf("%ld,%ld ", t.tmAscent, t.tmDescent); SelectObject(dc, font); DeleteObject(x); }
    printf("|"); GetGlyphIndicesW(dc, chars, nchars, glyphs, GGI_MARK_NONEXISTING_GLYPHS);
    for (i = 0; i < nchars; i++) if (glyphs[i] != 0xffff) { int w; GetCharWidthI(dc, glyphs[i], 1, NULL, &w); printf("%x:%d ", chars[i], w); }
    printf("\n"); return 1;
}
int wmain(int argc, WCHAR **argv)
{
    int i; for (i = 0x20; i < 0xfffe; i++) if (i < 0xd800 || i > 0xdfff) chars[nchars++] = i;
    dc = CreateCompatibleDC(NULL);
    for (i = 1; i < argc; i++) { LOGFONTW lf = {0}; lf.lfCharSet = DEFAULT_CHARSET; family = argv[i]; lstrcpynW(lf.lfFaceName, family, LF_FACESIZE); count = 0; EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style, 0, 0); if (!count) fprintf(stderr, "not here: %ls\n", family); }
    return 0;
}
