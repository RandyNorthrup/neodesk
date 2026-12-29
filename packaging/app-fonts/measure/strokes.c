/* Stroke thickness of drawn letters, in font units: upright strokes of l and H on a level line, level stroke of H and e on an upright line. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
static unsigned char *bits; static int W = 2600, H = 2600;
static int px(int x, int y) { return bits[y * ((W * 3 + 3) & ~3) + x * 3] < 128; }
int main(int argc, char **argv)
{
    static char line[512];
    FILE *in = fopen(argv[1], "rb"), *out = fopen(argv[2], "wb");
    HDC dc = CreateCompatibleDC(0);
    BITMAPINFO bi = {{sizeof(BITMAPINFOHEADER), W, -H, 1, 24, BI_RGB}};
    HBITMAP bm = CreateDIBSection(dc, &bi, 0, (void **)&bits, 0, 0); SelectObject(dc, bm);
    SetTextAlign(dc, TA_BASELINE); SetBkMode(dc, TRANSPARENT);
    while (fgets(line, sizeof line, in)) {
        char *f = strtok(line, "|"), *w = strtok(0, "|"), *i = strtok(0, "|"), *e = strtok(0, "|\r\n");
        WCHAR name[64]; const int size = 1000;
        if (!e) continue;
        MultiByteToWideChar(CP_UTF8, 0, f, -1, name, 64);
        HFONT h = CreateFontW(-size, 0, 0, 0, atoi(w), atoi(i), 0, 0, DEFAULT_CHARSET, 0, 0, NONANTIALIASED_QUALITY, 0, name), old = SelectObject(dc, h);
        fprintf(out, "%s|%s|%s|", f, w, i);
        for (const char *c = "lHe"; *c; c++) {
            WCHAR ch = *c; int x0 = W, x1 = -1, y0 = H, y1 = -1;
            memset(bits, 255, ((W * 3 + 3) & ~3) * H);
            TextOutW(dc, 800, 1500, &ch, 1); GdiFlush();
            for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) if (px(x, y)) { if (x < x0) x0 = x; if (x > x1) x1 = x; if (y < y0) y0 = y; if (y > y1) y1 = y; }
            if (x1 < 0) { fprintf(out, "%c:0,0 ", *c); continue; }
            /* level line: at 0.5 for l, 0.25 for H */
            int y = *c == 'l' ? (y0 + y1) / 2 : y0 + (y1 - y0) * 3 / 4, x = x0, a, b;
            while (x <= x1 && !px(x, y)) x++;
            for (a = x; x <= x1 && px(x, y); x++);
            int level = x - a;
            x = (x0 + x1) / 2; y = y0;
            while (y <= y1 && !px(x, y)) y++;
            for (b = y; y <= y1 && px(x, y); y++);
            fprintf(out, "%c:%d,%d ", *c, level, y - b);
        }
        fputc('\n', out);
        SelectObject(dc, old); DeleteObject(h);
    }
    fclose(out);
    return 0;
}
