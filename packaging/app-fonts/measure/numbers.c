/* numbers.c: what GDI and DirectWrite report about each real style of a Windows font besides metrics.c and letters.c, at the size of its em square.
 * family|weight|italic|em|flags (hexadecimal)|slope of the caret: rise run|smallest size in pixels|gap between lines in the hhea table|size of subscripts x y|their place x y|size of superscripts x y|their place x y|height of capital letters and of small letters (DirectWrite)|1 if all characters have the same width (DirectWrite)|how far the caret is moved to the left (DirectWrite) */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <dwrite_1.h>
#include <stdio.h>
static HDC dc; static IDWriteGdiInterop *interop; static const WCHAR *family; static int seen[64], count;
static int CALLBACK style(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    int key = lf->lfWeight * 2 + !!lf->lfItalic, i; LOGFONTW f = {0}; static BYTE buf[8192]; OUTLINETEXTMETRICW *o = (void *)buf; HGDIOBJ old; IDWriteFontFace *face; IDWriteFontFace1 *face1; DWRITE_FONT_METRICS m = {0}; DWRITE_CARET_METRICS caret = {0}; BOOL same = FALSE;
    if (type != TRUETYPE_FONTTYPE || _wcsnicmp(lf->lfFaceName, family, LF_FACESIZE - 1)) return 1;
    for (i = 0; i < count; i++) if (seen[i] == key) return 1;
    seen[count++] = key;
    lstrcpynW(f.lfFaceName, family, LF_FACESIZE); f.lfWeight = lf->lfWeight; f.lfItalic = lf->lfItalic; f.lfCharSet = lf->lfCharSet; f.lfHeight = -1000;
    old = SelectObject(dc, CreateFontIndirectW(&f)); GetOutlineTextMetricsW(dc, sizeof(buf), o);
    f.lfHeight = -(int)o->otmEMSquare; DeleteObject(SelectObject(dc, CreateFontIndirectW(&f))); GetOutlineTextMetricsW(dc, sizeof(buf), o);
    if (IDWriteGdiInterop_CreateFontFaceFromHdc(interop, dc, &face) == S_OK)
    {
        IDWriteFontFace_GetMetrics(face, &m);
        if (IDWriteFontFace_QueryInterface(face, &IID_IDWriteFontFace1, (void **)&face1) == S_OK) { same = IDWriteFontFace1_IsMonospacedFont(face1); IDWriteFontFace1_GetCaretMetrics(face1, &caret); IDWriteFontFace1_Release(face1); }
        IDWriteFontFace_Release(face);
    }
    printf("%ls|%ld|%d|%u|%x|%d %d|%u|%u|%ld %ld|%ld %ld|%ld %ld|%ld %ld|%d %d|%d|%d\n", family, lf->lfWeight, !!lf->lfItalic, o->otmEMSquare, o->otmfsSelection, o->otmsCharSlopeRise, o->otmsCharSlopeRun, o->otmusMinimumPPEM, o->otmMacLineGap,
        o->otmptSubscriptSize.x, o->otmptSubscriptSize.y, o->otmptSubscriptOffset.x, o->otmptSubscriptOffset.y, o->otmptSuperscriptSize.x, o->otmptSuperscriptSize.y, o->otmptSuperscriptOffset.x, o->otmptSuperscriptOffset.y, m.capHeight, m.xHeight, same, caret.offset);
    DeleteObject(SelectObject(dc, old)); return 1;
}
int wmain(int argc, WCHAR **argv)
{
    int i; IDWriteFactory *factory; dc = CreateCompatibleDC(NULL);
    if (DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, &IID_IDWriteFactory, (IUnknown **)&factory) != S_OK || IDWriteFactory_GetGdiInterop(factory, &interop) != S_OK) return 1;
    for (i = 1; i < argc; i++) { LOGFONTW lf = {0}; lf.lfCharSet = DEFAULT_CHARSET; family = argv[i]; lstrcpynW(lf.lfFaceName, family, LF_FACESIZE); count = 0; EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)style, 0, 0); }
    return 0;
}
