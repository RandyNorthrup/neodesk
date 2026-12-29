/* Which letter groups each style joins into one glyph, and how wide the result is (Uniscribe, one pixel per font unit). */
#include <windows.h>
#include <usp10.h>
#include <stdio.h>
#include <stdlib.h>
static const WCHAR *const texts[] = {L"fi", L"fl", L"ff", L"ffi", L"ffl", L"tt", L"ti", L"ft", L"Th", L"e\x301", L"i\x301", L"i\x323", L"A\x30a", L"q\x301", L"x\x303", L"\x438\x306", L"AVATAR To We"};
int main(int argc, char **argv)
{
    static char line[512];
    FILE *in = fopen(argv[1], "rb"), *out = fopen(argv[2], "wb");
    HDC dc = CreateCompatibleDC(0);
    while (fgets(line, sizeof line, in)) {
        char *f = strtok(line, "|"), *w = strtok(0, "|"), *i = strtok(0, "|"), *e = strtok(0, "|\r\n");
        WCHAR name[64];
        if (!e) continue;
        MultiByteToWideChar(CP_UTF8, 0, f, -1, name, 64);
        HFONT h = CreateFontW(-atoi(e), 0, 0, 0, atoi(w), atoi(i), 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name), old = SelectObject(dc, h);
        fprintf(out, "%s|%s|%s|", f, w, i);
        for (int t = 0; t < (int)(sizeof texts / sizeof *texts); t++) {
            SCRIPT_CACHE sc = NULL; SCRIPT_ITEM it[8]; int n = 0, total = 0, glyphs = 0; HRESULT hr = 0; char where[200] = "";
            int len = lstrlenW(texts[t]);
            ScriptItemize(texts[t], len, 7, NULL, NULL, it, &n);
            for (int k = 0; k < n && !hr; k++) {
                WORD g[64], cl[64]; SCRIPT_VISATTR va[64]; int c = 0, adv[64]; GOFFSET go[64]; ABC abc;
                int a = it[k].iCharPos, b = it[k + 1].iCharPos;
                hr = ScriptShape(dc, &sc, texts[t] + a, b - a, 64, &it[k].a, g, cl, va, &c);
                if (!hr) hr = ScriptPlace(dc, &sc, g, c, va, &it[k].a, adv, go, &abc);
                for (int j = 0; j < c; j++) { total += adv[j]; if (t >= 9 && t < 16) sprintf(where + strlen(where), "/%d:%d:%ld:%ld", !g[j], adv[j], go[j].du, go[j].dv); }
                glyphs += c;
            }
            fprintf(out, "%d,%d,%lx%s ", glyphs, total, (unsigned long)hr, where);
            ScriptFreeCache(&sc);
        }
        fputc('\n', out);
        SelectObject(dc, old); DeleteObject(h);
    }
    fclose(out);
    return 0;
}
