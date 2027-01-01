/* sizes.c: characters that are at a size not as wide as their design width says, for every real style; sizes 2..254 px
 * family|weight|italic|size|hex:width hex:width ... */
#include <windows.h>
#include <stdio.h>
static HDC dc; static const WCHAR *family; static int seen[64], count; static WCHAR chars[65536]; static WORD glyphs[65536]; static int nchars, design[65536], w[65536];
static int CALLBACK style(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    int key = lf->lfWeight * 2 + !!lf->lfItalic, i, h, em, n = 0; LOGFONTW f = {0}; static BYTE buf[8192]; OUTLINETEXTMETRICW *o = (void *)buf; static WORD g[65536]; static WCHAR c[65536];
    if (type != TRUETYPE_FONTTYPE || _wcsnicmp(lf->lfFaceName, family, LF_FACESIZE - 1)) return 1;
    for (i = 0; i < count; i++) if (seen[i] == key) return 1;
    seen[count++] = key; lstrcpynW(f.lfFaceName, family, LF_FACESIZE); f.lfWeight = lf->lfWeight; f.lfItalic = lf->lfItalic; f.lfCharSet = DEFAULT_CHARSET; f.lfHeight = -1000;
    DeleteObject(SelectObject(dc, CreateFontIndirectW(&f))); GetOutlineTextMetricsW(dc, sizeof(buf), o); em = o->otmEMSquare; f.lfHeight = -em; DeleteObject(SelectObject(dc, CreateFontIndirectW(&f)));
    GetGlyphIndicesW(dc, chars, nchars, glyphs, GGI_MARK_NONEXISTING_GLYPHS); for (i = 0; i < nchars; i++) if (glyphs[i] != 0xffff) { g[n] = glyphs[i]; c[n++] = chars[i]; }
    GetCharWidthI(dc, 0, n, g, design);
    for (h = 2; h <= 254; h++) { int first = 1; DeleteObject(SelectObject(dc, CreateFontIndirectW((f.lfHeight = -h, &f)))); GetCharWidthI(dc, 0, n, g, w); for (i = 0; i < n; i++) { int r = (2 * design[i] * h + em) / (2 * em); if (w[i] != r) { if (first) printf("%ls|%ld|%d|%d|", family, lf->lfWeight, !!lf->lfItalic, h); first = 0; printf("%x:%d ", c[i], w[i]); } } if (!first) printf("\n"); }
    return 1;
}
int wmain(int argc, WCHAR **argv)
{
    int i; for (i = 0x20; i < 0xfffe; i++) if ((i < 0x3000 || i > 0x9fff) && (i < 0xa000 || i > 0xdfff)) chars[nchars++] = i;
    dc = CreateCompatibleDC(NULL);
    for (i = 1; i < argc; i++) { LOGFONTW lf = {0}; lf.lfCharSet = DEFAULT_CHARSET; family = argv[i]; lstrcpynW(lf.lfFaceName, family, LF_FACESIZE); count = 0; EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style, 0, 0); }
    return 0;
}
