/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Text, its lines and its background in drawings with an own scale, with the Y axis upward and in turned worlds.
 *
 * Such a drawing has to look like the same text drawn directly in the size and the angle it has on the screen, so
 * every case is drawn both ways and the painted boxes are compared (issue #260). That works with any font.
 * Used by windows-answers.py.
 */
#include <windows.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define WIDTH 500
#define HEIGHT 500
#define CENTER 250
#define TEXT_SIZE 36 /* of the text on the screen */

enum part { LETTERS, UNDERLINE, STRIKEOUT, BACKGROUND, DISTANCES, PARTS };
static const char *const part_names[] = { "letters", "underline", "strikeout", "background", "distances" };

static HDC dc;
static DWORD *pixels;

static RECT painted(void)
{
    RECT box = { WIDTH, HEIGHT, 0, 0 };
    int x, y;

    GdiFlush();
    for (y = 0; y < HEIGHT; y++)
        for (x = 0; x < WIDTH; x++)
        {
            if ((pixels[y * WIDTH + x] & 0xffffff) == 0xffffff) continue;
            box.left = min(box.left, x);
            box.top = min(box.top, y);
            box.right = max(box.right, x + 1);
            box.bottom = max(box.bottom, y + 1);
        }
    return box;
}

/* Draw one part of a text at the center. height and distance are in units of the drawing. */
static RECT draw(enum part part, UINT align, int height, int angle, int distance)
{
    static const WCHAR letters[] = L"Hexed", spaces[] = L"          ";
    HFONT old = SelectObject(dc, CreateFontW(-height, 0, angle, angle, FW_NORMAL, FALSE, part == UNDERLINE,
                                             part == STRIKEOUT, DEFAULT_CHARSET, 0, 0, NONANTIALIASED_QUALITY, 0,
                                             L"Arial"));
    const INT distances[] = { distance, distance, 2 * distance, distance, distance };
    RECT box;

    memset(pixels, 0xff, WIDTH * HEIGHT * sizeof(*pixels));
    SetTextAlign(dc, align);
    SetBkMode(dc, part == BACKGROUND ? OPAQUE : TRANSPARENT);
    if (part == UNDERLINE || part == STRIKEOUT) ExtTextOutW(dc, 0, 0, 0, NULL, spaces, 10, NULL);
    else ExtTextOutW(dc, 0, 0, 0, NULL, letters, 5, part == DISTANCES ? distances : NULL);
    box = painted();
    DeleteObject(SelectObject(dc, old));
    return box;
}

static BOOL is_near(const RECT *a, const RECT *b, int distance)
{
    return a->left < a->right && a->top < a->bottom && abs(a->left - b->left) <= distance &&
           abs(a->top - b->top) <= distance && abs(a->right - b->right) <= distance &&
           abs(a->bottom - b->bottom) <= distance;
}

static void scale(int x, int per_x, int y, int per_y)
{
    SetMapMode(dc, MM_ANISOTROPIC);
    SetWindowExtEx(dc, per_x, per_y, NULL);
    SetViewportExtEx(dc, x, y, NULL);
}

/* The scale of the drawing along a line at this angle. */
static double scale_along(int x, int per_x, int y, int per_y, int angle)
{
    const double turn = angle * 3.14159265358979 / 1800;

    return 1 / hypot(cos(turn) * per_x / x, sin(turn) * per_y / y);
}

/* Compare a drawing in a scale with the same one in pixels. */
static void compare_scale(const char *name, int x, int per_x, int y, int per_y, int angle, int distance)
{
    static const UINT aligns[] = { TA_BASELINE, TA_TOP, TA_BOTTOM | TA_RIGHT, TA_TOP | TA_CENTER };
    const int gap = 24, own_gap = (int)floor(gap / scale_along(x, per_x, y, per_y, angle) + 0.5);
    int part;

    printf("%s:", name);
    for (part = LETTERS; part < PARTS; part++)
    {
        BOOL right = TRUE;
        int i;

        for (i = 0; i < (int)(sizeof(aligns) / sizeof(aligns[0])); i++)
        {
            RECT here, there;

            SetMapMode(dc, MM_TEXT);
            there = draw(part, aligns[i], TEXT_SIZE, angle, gap);
            scale(x, per_x, y, per_y);
            here = draw(part, aligns[i], abs(TEXT_SIZE * per_y / y), angle, own_gap);
            right = right && is_near(&here, &there, distance);
        }
        printf(" %s %s", part_names[part], right ? "right" : "wrong");
    }
    SetMapMode(dc, MM_TEXT);
    printf("\n");
}

/* Compare a text in a turned world with a turned text. */
static void compare_world(int angle)
{
    const double turn = angle * 3.14159265358979 / 1800;
    const XFORM world = { (FLOAT)cos(turn), (FLOAT)-sin(turn), (FLOAT)sin(turn), (FLOAT)cos(turn), 0, 0 };
    const RECT area = { -40, -20, 160, 60 };
    RECT box, all = { 0, 0, 0, 0 };
    int part, i, k;

    printf("world turned by %d:", angle / 10);
    for (part = LETTERS; part < PARTS; part++)
    {
        RECT here, there = draw(part, TA_BASELINE, TEXT_SIZE, angle, 24);

        SetGraphicsMode(dc, GM_ADVANCED);
        SetWorldTransform(dc, &world);
        here = draw(part, TA_BASELINE, TEXT_SIZE, 0, 24);
        ModifyWorldTransform(dc, NULL, MWT_IDENTITY);
        SetGraphicsMode(dc, GM_COMPATIBLE);
        printf(" %s %s", part_names[part], is_near(&here, &there, 4) ? "right" : "wrong");
    }

    /* the box goes with the world, and it cuts off what is outside of it */
    for (i = 0; i < 4; i++)
    {
        const double x = (i == 0 || i == 3) ? area.left : area.right, y = i < 2 ? area.top : area.bottom;
        const int device_x = (int)floor(CENTER + x * cos(turn) + y * sin(turn) + 0.5);
        const int device_y = (int)floor(CENTER - x * sin(turn) + y * cos(turn) + 0.5);

        all.left = i ? min(all.left, device_x) : device_x;
        all.top = i ? min(all.top, device_y) : device_y;
        all.right = i ? max(all.right, device_x) : device_x;
        all.bottom = i ? max(all.bottom, device_y) : device_y;
    }
    for (k = 0; k < 2; k++)
    {
        SetGraphicsMode(dc, GM_ADVANCED);
        SetWorldTransform(dc, &world);
        memset(pixels, 0xff, WIDTH * HEIGHT * sizeof(*pixels));
        SetTextAlign(dc, TA_BASELINE);
        SetBkMode(dc, OPAQUE);
        if (k)
        {
            HFONT old = SelectObject(dc, CreateFontW(-300, 0, 0, 0, FW_BOLD, FALSE, TRUE, FALSE, DEFAULT_CHARSET, 0, 0,
                                                     NONANTIALIASED_QUALITY, 0, L"Arial"));
            ExtTextOutW(dc, -100, 100, ETO_CLIPPED, &area, L"HHH", 3, NULL);
            DeleteObject(SelectObject(dc, old));
        }
        else ExtTextOutW(dc, 0, 0, ETO_OPAQUE, &area, NULL, 0, NULL);
        ModifyWorldTransform(dc, NULL, MWT_IDENTITY);
        SetGraphicsMode(dc, GM_COMPATIBLE);
        box = painted();
        printf(" %s %s", k ? "cut off" : "box", is_near(&box, &all, 2) ? "right" : "wrong");
    }
    /* and is gone afterwards */
    memset(pixels, 0xff, WIDTH * HEIGHT * sizeof(*pixels));
    PatBlt(dc, -CENTER, -CENTER, WIDTH, HEIGHT, BLACKNESS);
    box = painted();
    printf(" everything %s\n", box.left == 0 && box.top == 0 && box.right == WIDTH && box.bottom == HEIGHT ? "right" : "wrong");
}

/* The size of a turned text in a drawing with two scales. */
static void compare_extent(int x, int y, int angle)
{
    HFONT old = SelectObject(dc, CreateFontW(-400, 0, angle, angle, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0,
                                             NONANTIALIASED_QUALITY, 0, L"Arial"));
    INT pixels_at[5], here_at[5], fit, i;
    SIZE in_pixels, here;
    BOOL right = TRUE;
    HFONT scaled;

    GetTextExtentExPointW(dc, L"Hexed", 5, 100000, &fit, pixels_at, &in_pixels);
    scaled = CreateFontW(-400 / y, 0, angle, angle, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0,
                         NONANTIALIASED_QUALITY, 0, L"Arial");
    DeleteObject(SelectObject(dc, scaled));
    scale(x, 1, y, 1);
    GetTextExtentExPointW(dc, L"Hexed", 5, 100000, &fit, here_at, &here);
    SetMapMode(dc, MM_TEXT);
    DeleteObject(SelectObject(dc, old));
    for (i = 0; i < 5; i++)
        right = right && fabs(here_at[i] - pixels_at[i] / scale_along(x, 1, y, 1, angle)) <= 2;
    right = right && fabs(here.cx - in_pixels.cx / scale_along(x, 1, y, 1, angle)) <= 2 &&
            fabs(here.cy - in_pixels.cy / scale_along(x, 1, y, 1, angle + 900)) <= 2;
    printf("extent in scale %d x %d turned by %d: %s\n", x, y, angle / 10, right ? "right" : "wrong");
}

int main(void)
{
    BITMAPINFO info = {0};
    static const int angles[] = { 0, 300, 900, 2000 };
    int i;

    info.bmiHeader.biSize = sizeof(info.bmiHeader);
    info.bmiHeader.biWidth = WIDTH;
    info.bmiHeader.biHeight = -HEIGHT;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    dc = CreateCompatibleDC(NULL);
    SelectObject(dc, CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0));
    SetViewportOrgEx(dc, CENTER, CENTER, NULL);
    SetBkColor(dc, RGB(0, 255, 0));

    compare_scale("scale 2", 2, 1, 2, 1, 0, 2);
    compare_scale("scale 3/2", 3, 2, 3, 2, 0, 2);
    compare_scale("scale 1/4", 1, 4, 1, 4, 0, 2);
    compare_scale("scale 4", 4, 1, 4, 1, 0, 2);
    compare_scale("Y axis upward", 1, 1, -1, 1, 0, 2);
    compare_scale("Y axis upward, scale 1/10", 1, 10, -1, 10, 0, 2);
    compare_scale("scale 1/2 turned by 30", 1, 2, 1, 2, 300, 3);
    compare_scale("scale 2 turned by 200", 2, 1, 2, 1, 2000, 3);
    compare_scale("scale 2 x 1 turned by 30", 2, 1, 1, 1, 300, 4);
    compare_scale("scale 2 x 1 turned by 90", 2, 1, 1, 1, 900, 4);
    compare_scale("scale 1/2 x 2 turned by 200", 1, 2, 2, 1, 2000, 4);
    for (i = 0; i < (int)(sizeof(angles) / sizeof(angles[0])); i++) compare_world(angles[i]);
    for (i = 0; i < (int)(sizeof(angles) / sizeof(angles[0])); i++)
    {
        compare_extent(2, 1, angles[i]);
        compare_extent(1, 2, angles[i]);
    }
    return 0;
}
