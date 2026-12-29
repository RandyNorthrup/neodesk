/* letters.c: more of what GDI reports about each real style of a Windows font: the boxes of a few letters (GetGlyphOutline, GGO_METRICS), slant, average and largest width, PANOSE, character set flags.
 * family|weight|italic|em|italic angle|average width|largest width|first char|last char|default char|break char|pitch and family|charset|panose|usb 4|csb 2|letter:x,y,w,h ... */
#include <windows.h>
#include <stdio.h>
static HDC dc; static const WCHAR *family; static int seen[64], count;
static int CALLBACK style(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    static const WCHAR letters[] = L"xHhpdlIoOneag0t."; int key = lf->lfWeight * 2 + !!lf->lfItalic, i; LOGFONTW f = {0}; static BYTE buf[8192]; OUTLINETEXTMETRICW *o = (void *)buf; HFONT font, old; FONTSIGNATURE s; MAT2 m = {{0,1},{0,0},{0,0},{0,1}}; const BYTE *p;
    if (type != TRUETYPE_FONTTYPE || _wcsnicmp(lf->lfFaceName, family, LF_FACESIZE - 1)) return 1;
    for (i = 0; i < count; i++) if (seen[i] == key) return 1;
    seen[count++] = key;
    lstrcpynW(f.lfFaceName, family, LF_FACESIZE); f.lfWeight = lf->lfWeight; f.lfItalic = lf->lfItalic; f.lfCharSet = lf->lfCharSet; f.lfHeight = -1000;
    font = CreateFontIndirectW(&f); old = SelectObject(dc, font); GetOutlineTextMetricsW(dc, sizeof(buf), o); SelectObject(dc, old); DeleteObject(font);
    f.lfHeight = -(int)o->otmEMSquare; font = CreateFontIndirectW(&f); SelectObject(dc, font); GetOutlineTextMetricsW(dc, sizeof(buf), o); GetTextCharsetInfo(dc, &s, 0); p = (const BYTE *)&o->otmPanoseNumber;
    printf("%ls|%ld|%d|%u|%d|%ld|%ld|%x|%x|%x|%x|%x|%d|", family, lf->lfWeight, !!lf->lfItalic, o->otmEMSquare, o->otmItalicAngle, o->otmTextMetrics.tmAveCharWidth, o->otmTextMetrics.tmMaxCharWidth, o->otmTextMetrics.tmFirstChar, o->otmTextMetrics.tmLastChar, o->otmTextMetrics.tmDefaultChar, o->otmTextMetrics.tmBreakChar, o->otmTextMetrics.tmPitchAndFamily, o->otmTextMetrics.tmCharSet);
    for (i = 0; i < 10; i++) printf("%d ", p[i]);
    printf("|%lx %lx %lx %lx|%lx %lx|", s.fsUsb[0], s.fsUsb[1], s.fsUsb[2], s.fsUsb[3], s.fsCsb[0], s.fsCsb[1]);
    for (i = 0; letters[i]; i++) { GLYPHMETRICS g; if (GetGlyphOutlineW(dc, letters[i], GGO_METRICS | GGO_UNHINTED, &g, 0, NULL, &m) != GDI_ERROR) printf("%c:%ld,%ld,%u,%u ", letters[i], g.gmptGlyphOrigin.x, g.gmptGlyphOrigin.y, g.gmBlackBoxX, g.gmBlackBoxY); }
    printf("\n"); SelectObject(dc, old); DeleteObject(font); return 1;
}
int wmain(int argc, WCHAR **argv)
{
    int i; dc = CreateCompatibleDC(NULL);
    for (i = 1; i < argc; i++) { LOGFONTW lf = {0}; lf.lfCharSet = DEFAULT_CHARSET; family = argv[i]; lstrcpynW(lf.lfFaceName, family, LF_FACESIZE); count = 0; EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style, 0, 0); }
    return 0;
}
