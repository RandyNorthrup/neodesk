/* accepted.c: the character sets that GDI takes a font for when a program asks for it by name. A font has some itself, and gets others from the fonts that are linked to it.
 * family|character sets of the font|its code pages for DOS text|character sets that it is taken for. The first two numbers are FONTSIGNATURE.fsCsb, and the last one has flags like the first. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
static WCHAR names[3000][LF_FACESIZE]; static int count;
static int CALLBACK add(const LOGFONTW *lf, const TEXTMETRICW *tm, DWORD type, LPARAM lp)
{
    int i; for (i = 0; i < count; i++) if (!lstrcmpiW(names[i], lf->lfFaceName)) return 1;
    if (count < 3000 && lf->lfFaceName[0] != '@') lstrcpyW(names[count++], lf->lfFaceName);
    return 1;
}
static int order(const void *a, const void *b) { return lstrcmpW(a, b); }
static BOOL ask(HDC dc, const WCHAR *name, int set, FONTSIGNATURE *own)
{
    LOGFONTW lf = {.lfHeight = -20, .lfWeight = 400, .lfCharSet = set}; HGDIOBJ old; WCHAR face[64] = L""; FONTSIGNATURE sign = {{0}};
    lstrcpyW(lf.lfFaceName, name); old = SelectObject(dc, CreateFontIndirectW(&lf)); GetTextFaceW(dc, 64, face); GetTextCharsetInfo(dc, &sign, 0); if (own) *own = sign; DeleteObject(SelectObject(dc, old));
    return !_wcsnicmp(face, name, LF_FACESIZE - 1);
}
int main(void)
{
    static const struct { int set, flag; } sets[] = {{0,0},{238,1},{204,2},{161,3},{162,4},{177,5},{178,6},{186,7},{163,8},{222,16},{128,17},{134,18},{129,19},{136,20},{130,21},{255,30},{2,31}};
    HDC dc = CreateCompatibleDC(NULL); LOGFONTW lf = {.lfCharSet = DEFAULT_CHARSET}; int i; unsigned s;
    EnumFontFamiliesExW(dc, &lf, (FONTENUMPROCW)add, 0, 0); qsort(names, count, sizeof(names[0]), order);
    for (i = 0; i < count; i++)
    {
        FONTSIGNATURE own = {{0}}; DWORD taken = 0; char name[100];
        ask(dc, names[i], DEFAULT_CHARSET, &own); for (s = 0; s < ARRAYSIZE(sets); s++) if (ask(dc, names[i], sets[s].set, NULL)) taken |= 1u << sets[s].flag;
        WideCharToMultiByte(CP_UTF8, 0, names[i], -1, name, sizeof(name), NULL, NULL); printf("%s|%08lx|%08lx|%08lx\n", name, own.fsCsb[0], own.fsCsb[1], taken);
    }
    return 0;
}
