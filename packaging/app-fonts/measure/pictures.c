/* The rectangle each symbol covers, as GetGlyphOutline reports it: family|weight|italic|em|hex:x,y,w,h,advance ... */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
int main(int argc, char **argv)
{
    static const char *const fonts[] = {"Wingdings", "Wingdings 2", "Wingdings 3", "Webdings", "Symbol", "Marlett", "Segoe MDL2 Assets", "Segoe Fluent Icons", "Segoe UI Symbol", "Segoe UI Emoji", "Segoe UI", "Arial", "Tahoma", "Times New Roman", "Courier New", "Consolas", "Cambria Math", "Microsoft Sans Serif", "MS Gothic", "Lucida Sans Unicode"};
    FILE *out = fopen(argv[1], "wb"); HDC dc = CreateCompatibleDC(0); MAT2 m = {{0, 1}, {0, 0}, {0, 0}, {0, 1}};
    for (int f = 0; f < (int)(sizeof fonts / sizeof *fonts); f++) {
        int symbol = f < 6 && f != 4 || f == 4, first = symbol ? 0x20 : 0x2000, last = symbol ? 0xff : 0xffff;
        HFONT h = CreateFontA(-1000, 0, 0, 0, 400, 0, 0, 0, symbol ? SYMBOL_CHARSET : DEFAULT_CHARSET, 0, 0, 0, 0, fonts[f]);
        SelectObject(dc, h);
        OUTLINETEXTMETRICW o; o.otmSize = sizeof o; GetOutlineTextMetricsW(dc, sizeof o, &o);
        int em = o.otmEMSquare; DeleteObject(SelectObject(dc, GetStockObject(SYSTEM_FONT)));
        h = CreateFontA(-em, 0, 0, 0, 400, 0, 0, 0, symbol ? SYMBOL_CHARSET : DEFAULT_CHARSET, 0, 0, 0, 0, fonts[f]); SelectObject(dc, h);
        char got[64]; GetTextFaceA(dc, 64, got);
        fprintf(out, "%s|400|0|%d|", fonts[f], em);
        int n = 0;
        for (int c = first; c <= last; c++) {
            WCHAR ch = c; WORD g; GLYPHMETRICS gm;
            if (!symbol) {
                if (c > 0x2bff && c < 0xe000) c = ch = 0xe000;
                if (c > 0xf8ff) break;
                if (GetGlyphIndicesW(dc, &ch, 1, &g, GGI_MARK_NONEXISTING_GLYPHS) != 1 || g == 0xffff) continue;
            } else { WCHAR p = 0xf000 + c; if (GetGlyphIndicesW(dc, &p, 1, &g, GGI_MARK_NONEXISTING_GLYPHS) != 1 || g == 0xffff) continue; }
            if (GetGlyphOutlineW(dc, g, GGO_METRICS | GGO_GLYPH_INDEX, &gm, 0, NULL, &m) == GDI_ERROR) continue;
            fprintf(out, "%x:%ld,%ld,%u,%u,%d ", c, gm.gmptGlyphOrigin.x, gm.gmptGlyphOrigin.y, gm.gmBlackBoxX, gm.gmBlackBoxY, gm.gmCellIncX); n++;
        }
        fputc('\n', out);
        printf("%s -> %s em %d: %d\n", fonts[f], got, em, n);
        DeleteObject(SelectObject(dc, GetStockObject(SYSTEM_FONT)));
    }
    fclose(out);
    return 0;
}
