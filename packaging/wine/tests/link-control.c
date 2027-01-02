/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */
/*
 * How much room a text with a link needs, and which color the link has. wxWidgets programs (Audacity, FileZilla) ask
 * for the room with a width of 0, and lay out their dialogs with the answer.
 */
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>

#ifndef LM_GETIDEALSIZE /* MinGW doesn't have it. */
#define LM_GETIDEALSIZE LM_GETIDEALHEIGHT
#endif
#define NOT_SET (-7)
#define WIDE 1000

static const char manifest[] =
    "<assembly xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'><dependency><dependentAssembly>"
    "<assemblyIdentity type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' "
    "processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'/></dependentAssembly></dependency>"
    "</assembly>";

/* Link controls are only in version 6 of the common controls, which a program asks for in its manifest. */
static BOOL use_common_controls_6(void)
{
    WCHAR folder[MAX_PATH], file[MAX_PATH];
    ACTCTXW context = {.cbSize = sizeof(context), .lpSource = file};
    BOOL(WINAPI * init)(const INITCOMMONCONTROLSEX *);
    INITCOMMONCONTROLSEX wanted = {sizeof(wanted), ICC_LINK_CLASS};
    HANDLE handle;
    ULONG_PTR cookie;
    DWORD written;
    BOOL good;

    GetTempPathW(MAX_PATH, folder);
    GetTempFileNameW(folder, L"lnk", 0, file);
    handle = CreateFileW(file, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(handle, manifest, sizeof(manifest) - 1, &written, NULL);
    CloseHandle(handle);
    handle = CreateActCtxW(&context);
    good = handle != INVALID_HANDLE_VALUE && ActivateActCtx(handle, &cookie);
    DeleteFileW(file);
    if (!good) return FALSE;
    init = (void *)GetProcAddress(LoadLibraryW(L"comctl32.dll"), "InitCommonControlsEx");
    return init && init(&wanted);
}

static void measure(HWND parent, const WCHAR *text, int width, int height)
{
    HWND link = CreateWindowExW(0, WC_LINK, text, WS_CHILD | WS_VISIBLE, 0, 0, width, height, parent, NULL, NULL, NULL);
    SIZE wide = {NOT_SET, NOT_SET}, narrow = wide, none = wide, negative = wide;
    int answer, letter;

    SendMessageW(link, LM_GETIDEALSIZE, WIDE, (LPARAM)&wide);
    SendMessageW(link, LM_GETIDEALSIZE, wide.cx / 2, (LPARAM)&narrow);
    printf("  half as wide: %s\n", narrow.cx <= wide.cx / 2 && narrow.cy > wide.cy ? "more lines" : "no");
    answer = (int)SendMessageW(link, LM_GETIDEALSIZE, 0, (LPARAM)&none);
    printf("  width 0: %s\n", none.cx == wide.cx && none.cy == wide.cy && answer == wide.cy ? "no limit" : "a limit");
    answer = (int)SendMessageW(link, LM_GETIDEALSIZE, (WPARAM)-1, (LPARAM)&negative);
    printf("  width -1: %ldx%ld, answer %d\n", negative.cx, negative.cy, answer);
    for (letter = 0; letter < 3; letter++)
    {
        static const int widths[] = {0, -1, WIDE};
        answer = (int)SendMessageW(link, LM_GETIDEALHEIGHT, widths[letter], 0);
        printf("  height at %d: %s\n", widths[letter], answer == wide.cy ? "all lines" : answer == -1 ? "-1" : "other");
    }
    answer = (int)SendMessageW(link, LM_GETIDEALHEIGHT, wide.cx / 2, 0);
    printf("  height at half: %s\n", answer == narrow.cy ? "as the size" : answer == wide.cy ? "all lines" : "other");
    DestroyWindow(link);
}

/* The colors of a control with nothing but a link, drawn without smooth edges. */
static void colors(HWND parent, const char *name, UINT states)
{
    enum { WIDTH = 120, HEIGHT = 30 };
    static const struct
    {
        const char *name;
        int index;
    } known[] = {{"hot-tracked", COLOR_HOTLIGHT}, {"selected", COLOR_HIGHLIGHT}, {"text", COLOR_WINDOWTEXT}};
    BITMAPINFO info = {{sizeof(info.bmiHeader), WIDTH, -HEIGHT, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0, 0, 0, 0}}};
    LOGFONTW look = {.lfHeight = -16, .lfQuality = NONANTIALIASED_QUALITY, .lfFaceName = L"Arial"};
    HFONT font = CreateFontIndirectW(&look);
    HDC dc = CreateCompatibleDC(NULL);
    DWORD *pixels;
    HBITMAP bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0);
    HWND link = CreateWindowExW(0, WC_LINK, L"<a>MMMM</a>", WS_CHILD | WS_VISIBLE, 0, 0, WIDTH, HEIGHT, parent, NULL,
                                NULL, NULL);
    LITEM item = {.mask = LIF_ITEMINDEX | LIF_STATE, .iLink = 0, .state = states, .stateMask = states};
    int i, j, counts[ARRAYSIZE(known)] = {0};

    SendMessageW(link, WM_SETFONT, (WPARAM)font, FALSE);
    if (states) SendMessageW(link, LM_SETITEM, 0, (LPARAM)&item);
    SelectObject(dc, bitmap);
    SendMessageW(link, WM_PRINTCLIENT, (WPARAM)dc, PRF_CLIENT | PRF_ERASEBKGND);
    GdiFlush();
    for (i = 0; i < WIDTH * HEIGHT; i++)
        for (j = 0; j < (int)ARRAYSIZE(known); j++)
        {
            COLORREF color = GetSysColor(known[j].index);
            if ((pixels[i] & 0xffffff) == RGB(GetBValue(color), GetGValue(color), GetRValue(color))) counts[j]++;
        }
    printf("%s:", name);
    for (j = 0; j < (int)ARRAYSIZE(known); j++)
        if (counts[j] > WIDTH) printf(" %s", known[j].name);
    printf("\n");
    DestroyWindow(link);
    DeleteDC(dc);
    DeleteObject(bitmap);
    DeleteObject(font);
}

int main(void)
{
    static const struct
    {
        const char *name;
        const WCHAR *text;
    } texts[] = {
        {"a link", L"<A HREF=\"https://example.org\">Questions and answers about this program</A>"},
        {"a link in a text", L"You can turn this off anytime in <a>Preferences</a> or later"},
        {"two lines", L"The first line\nand a second one with <a>a link</a>"},
    };
    HWND parent;
    int i;

    if (!use_common_controls_6()) return printf("no version 6 of the common controls\n"), 1;
    if (GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version"))
    {
        /* A new Wine prefix has one color for both, and then nobody could tell which of them a link has. */
        const INT index = COLOR_HOTLIGHT;
        const COLORREF color = RGB(0, 102, 204);
        SetSysColors(1, &index, &color);
    }
    parent = CreateWindowExW(0, L"static", L"links", WS_OVERLAPPEDWINDOW, 0, 0, 600, 400, NULL, NULL, NULL, NULL);
    for (i = 0; i < (int)ARRAYSIZE(texts); i++)
    {
        printf("%s\n", texts[i].name);
        measure(parent, texts[i].text, 0, 0);
        printf("%s, 100 wide\n", texts[i].name);
        measure(parent, texts[i].text, 100, 30);
    }
    for (i = 0; i < 2; i++)
    {
        HWND link = CreateWindowExW(0, WC_LINK, i ? L"" : NULL, WS_CHILD, 0, 0, 100, 30, parent, NULL, NULL, NULL);
        SIZE size = {NOT_SET, NOT_SET};
        int answer = (int)SendMessageW(link, LM_GETIDEALSIZE, 0, (LPARAM)&size);
        printf("%s: %ldx%ld, answer %d\n", i ? "an empty text" : "no text", size.cx, size.cy, answer);
        DestroyWindow(link);
    }
    colors(parent, "color of a link", 0);
    colors(parent, "color of a visited link", LIS_VISITED);
    colors(parent, "color of a link that is pointed at", LIS_HOTTRACK);
    colors(parent, "color of a link like the text", LIS_DEFAULTCOLORS);
    colors(parent, "color of a visited link that is pointed at", LIS_VISITED | LIS_HOTTRACK);
    colors(parent, "color of a link like the text that is pointed at", LIS_DEFAULTCOLORS | LIS_HOTTRACK);
    DestroyWindow(parent);
    return 0;
}
