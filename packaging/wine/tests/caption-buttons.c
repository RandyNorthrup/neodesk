// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

/* Do the buttons of a title bar stand on the title bar's own color, each with its sign on it?
 *
 * The window prints itself into a picture, as an active and as an inactive window. A 32-bit program asks a 64-bit part of
 * Windows for its title bar: what gets lost between the two shows here as blocks of any color, or as an empty button. */

#include <windows.h>
#include <stdio.h>
#include <stdlib.h>

#ifndef PW_RENDERFULLCONTENT
#define PW_RENDERFULLCONTENT 2 /* with the title bar that is on the screen */
#endif

/* two colors that an eye can't tell apart: the title bar may have a gradient under the buttons */
#define SAME 12

static int alike(DWORD a, DWORD b)
{
    return abs((int)GetRValue(a) - (int)GetRValue(b)) <= SAME && abs((int)GetGValue(a) - (int)GetGValue(b)) <= SAME &&
           abs((int)GetBValue(a) - (int)GetBValue(b)) <= SAME;
}

static void button(const DWORD *pixels, int width, int height, RECT box, int bar, const char *name)
{
    int x, y, sign = 0, all = 0;
    DWORD ground;

    if (IsRectEmpty(&box))
    {
        printf("    %s: none\n", name);
        return;
    }
    /* the sign is in the middle: the ground is what the box has near its left edge */
    x = box.left + 3;
    y = (box.top + box.bottom) / 2;
    if (x < 0 || x >= width || y < 0 || y >= height)
    {
        printf("    %s: outside\n", name);
        return;
    }
    ground = pixels[y * width + x];
    for (y = max(box.top + 2, 0); y < min(box.bottom - 2, height); y++)
        for (x = max(box.left + 2, 0); x < min(box.right - 2, width); x++)
        {
            all++;
            if (!alike(pixels[y * width + x], ground)) sign++;
        }
    printf("    %s: %s, %s\n", name,
           alike(ground, pixels[(box.top + box.bottom) / 2 * width + bar]) ? "the bar's color" : "another color",
           !sign ? "no sign" : sign * 4 < all ? "a sign" : "filled");
}

static void picture(HWND window, BOOL active)
{
    TITLEBARINFOEX title = {.cbSize = sizeof(title)};
    BITMAPINFO info = {.bmiHeader.biSize = sizeof(info.bmiHeader)};
    static const struct {int index; const char *name;} buttons[] = {{2, "minimize"}, {3, "maximize"}, {5, "close"}};
    DWORD *pixels;
    HBITMAP bitmap;
    HDC dc;
    RECT place;
    size_t i;
    int bar; /* a place of the title bar just before its first button */

    SendMessageA(window, WM_NCACTIVATE, active, 0);
    Sleep(500); /* until Windows has the window on the screen like that */
    SendMessageA(window, WM_GETTITLEBARINFOEX, 0, (LPARAM)&title);
    GetWindowRect(window, &place);
    info.bmiHeader.biWidth = place.right - place.left;
    info.bmiHeader.biHeight = -(place.bottom - place.top);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    dc = CreateCompatibleDC(NULL);
    bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0);
    SelectObject(dc, bitmap);
    printf("  %s: %d\n", active ? "active" : "inactive", PrintWindow(window, dc, PW_RENDERFULLCONTENT));
    GdiFlush();
    if (getenv("PICTURE"))
    {
        BITMAPFILEHEADER file = {0x4d42, 0, 0, 0, sizeof(file) + sizeof(info.bmiHeader)};
        char name[64];
        FILE *out;

        sprintf(name, "%s-%d-%d.bmp", getenv("PICTURE"), (int)info.bmiHeader.biWidth, active);
        if ((out = fopen(name, "wb")))
        {
            fwrite(&file, sizeof(file), 1, out);
            fwrite(&info.bmiHeader, sizeof(info.bmiHeader), 1, out);
            fwrite(pixels, 4, (size_t)info.bmiHeader.biWidth * (place.bottom - place.top), out);
            fclose(out);
        }
    }
    bar = title.rgrect[IsRectEmpty(&title.rgrect[2]) ? 5 : 2].left - place.left - 4;
    for (i = 0; i < sizeof(buttons) / sizeof(*buttons); i++)
    {
        RECT box = title.rgrect[buttons[i].index];

        if (!IsRectEmpty(&box)) OffsetRect(&box, -place.left, -place.top);
        button(pixels, place.right - place.left, place.bottom - place.top, box, bar, buttons[i].name);
    }
    DeleteDC(dc);
    DeleteObject(bitmap);
}

static void window(const char *what, DWORD style, int width)
{
    HWND made = CreateWindowExA(0, "buttons", "", style, 100, 100, width, 200, NULL, NULL, GetModuleHandleA(NULL), NULL);

    printf("%s\n", what);
    ShowWindow(made, SW_SHOW);
    UpdateWindow(made);
    picture(made, TRUE);
    picture(made, FALSE);
    DestroyWindow(made);
}

int main(void)
{
    WNDCLASSA class = {.lpfnWndProc = DefWindowProcA, .hInstance = GetModuleHandleA(NULL), .lpszClassName = "buttons"};

    SetProcessDPIAware();
    class.hCursor = LoadCursorA(NULL, (const char *)IDC_ARROW);
    class.hbrBackground = (HBRUSH)(COLOR_WINDOW + 1);
    RegisterClassA(&class);
    window("a main window", WS_OVERLAPPEDWINDOW, 500);
    window("a dialog", WS_POPUP | WS_CAPTION | WS_SYSMENU, 400);
    return 0;
}
