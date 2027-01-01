/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */
/*
 * Message boxes (issue #403): what they copy, what closes them and with which answer, the time limit, the Help button,
 * and the sizes and places of their parts.
 */
#include <windows.h>
#include <stdio.h>
#include <stdarg.h>

#define TEXT_ID 0xffff
#define STILL_OPEN 99 /* the answer after the test itself closed the box */

typedef int(WINAPI *timeout_function)(HWND, const WCHAR *, const WCHAR *, UINT, WORD, DWORD);

static const struct
{
    const char *name;
    UINT type;
} types[] = {
    {"OK", MB_OK},
    {"OK, Cancel", MB_OKCANCEL},
    {"Abort, Retry, Ignore", MB_ABORTRETRYIGNORE},
    {"Yes, No, Cancel", MB_YESNOCANCEL},
    {"Yes, No", MB_YESNO},
    {"Retry, Cancel", MB_RETRYCANCEL},
    {"Cancel, Try Again, Continue", MB_CANCELTRYCONTINUE},
};

static WCHAR title[40]; /* different in every process, because the 64-bit and the 32-bit program run together */

/* What to do with the message box that opens next. It returns whether the box is still open then. */
typedef BOOL (*action)(HWND box, WPARAM parameter);

struct order
{
    action act;
    WPARAM parameter;
    BOOL still_open;
};

static DWORD WINAPI act_on_box(void *parameter)
{
    struct order *order = parameter;
    HWND box = NULL;
    int tries;

    for (tries = 0; tries < 2000 && !(box = FindWindowW(L"#32770", title)); tries++) Sleep(5);
    /* The title is there before the rest. The box can only be seen when it is complete. */
    for (tries = 0; tries < 2000 && box && !IsWindowVisible(box); tries++) Sleep(5);
    if (!box) return 1;
    order->still_open = order->act(box, order->parameter);
    if (order->still_open)
    {
        EndDialog(box, STILL_OPEN);
        PostMessageW(box, WM_NULL, 0, 0);
    }
    return 0;
}

static int show(const WCHAR *text, UINT type, action act, WPARAM parameter, BOOL *still_open)
{
    struct order order = {act, parameter, FALSE};
    HANDLE thread = CreateThread(NULL, 0, act_on_box, &order, 0, NULL);
    int answer = MessageBoxW(NULL, text, title, type);

    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    if (still_open) *still_open = order.still_open;
    return answer;
}

/* A dialog that ends hides itself at once. */
static BOOL is_open(HWND box)
{
    return IsWindow(box) && IsWindowVisible(box);
}

/* Print the copied text on one line, with the line ends as "/", and "line" for the lines between its parts. */
static void print_clipboard(void)
{
    static const WCHAR dashes[] = L"---------------------------\r\n";
    HANDLE data;
    const WCHAR *text;

    if (!OpenClipboard(NULL))
    {
        printf("the clipboard does not open\n");
        return;
    }
    data = GetClipboardData(CF_UNICODETEXT);
    text = data ? GlobalLock(data) : NULL;
    if (!text) printf("nothing copied");
    while (text && *text)
    {
        if (!wcsncmp(text, title, wcslen(title)))
        {
            printf("title");
            text += wcslen(title);
            continue;
        }
        if (!wcsncmp(text, dashes, wcslen(dashes)))
        {
            printf("line/");
            text += wcslen(dashes);
            continue;
        }
        if (*text != '\r') putchar(*text == '\n' ? '/' : *text < 128 ? (char)*text : '?');
        text++;
    }
    if (data) GlobalUnlock(data);
    CloseClipboard();
    printf("\n");
}

static BOOL copy(HWND box, WPARAM parameter)
{
    (void)parameter;
    SendMessageW(box, WM_COPY, 0, 0);
    return TRUE;
}

static void check_copy(const char *name, UINT type)
{
    show(L"The file cannot be opened.", type, copy, 0, NULL);
    printf("%s (memory %s): ", name, HeapValidate(GetProcessHeap(), 0, NULL) ? "in order" : "damaged");
    print_clipboard();
}

static BOOL command(HWND box, WPARAM id)
{
    SendMessageW(box, WM_COMMAND, id, 0);
    return is_open(box);
}

static BOOL wait_for_end(HWND box, WPARAM milliseconds)
{
    DWORD end = GetTickCount() + milliseconds;

    while (is_open(box) && (int)(end - GetTickCount()) > 0) Sleep(5);
    return is_open(box);
}

static BOOL close_window(HWND box, WPARAM milliseconds)
{
    SendMessageW(box, WM_CLOSE, 0, 0);
    return wait_for_end(box, milliseconds);
}

/* The answers to every command that a button can send, as command=answer, also of buttons that the box does not have. */
static void check_answers(const char *name, UINT type)
{
    BOOL still_open;
    int answer;
    WPARAM id;

    printf("%s:", name);
    for (id = 0; id <= IDCONTINUE + 1; id++)
    {
        answer = show(L"Some text", type, command, id, &still_open);
        if (!still_open) printf(" %d=%d", (int)id, answer);
    }
    answer = show(L"Some text", type, close_window, 300, &still_open);
    if (still_open) printf(", the close button: nothing\n");
    else printf(", the close button: %d\n", answer);
}

static void check_time_limit(const char *name, UINT type, DWORD limit, DWORD wait)
{
    timeout_function message_box_timeout =
        (timeout_function)(void *)GetProcAddress(GetModuleHandleW(L"user32.dll"), "MessageBoxTimeoutW");
    struct order order = {wait_for_end, wait, FALSE};
    HANDLE thread = CreateThread(NULL, 0, act_on_box, &order, 0, NULL);
    int answer = message_box_timeout(NULL, L"Some text", title, type, 0, limit);

    WaitForSingleObject(thread, INFINITE);
    CloseHandle(thread);
    if (order.still_open) printf("%s: stays open\n", name);
    else printf("%s: gives %d\n", name, answer);
}

static HWND help_box;

static void print_help(const HELPINFO *info)
{
    printf("size %s, type %d, control %d, item %s, context %d", info->cbSize == sizeof(*info) ? "right" : "wrong",
           info->iContextType, info->iCtrlId, info->hItemHandle == help_box ? "the box" : "another",
           (int)info->dwContextId);
}

static void CALLBACK help_callback(HELPINFO *info)
{
    printf("Help calls the program: ");
    print_help(info);
    printf("\n");
}

static BOOL press_help(HWND box, WPARAM parameter)
{
    help_box = box;
    SendMessageW(box, WM_COMMAND, parameter, 0);
    return is_open(box);
}

static LRESULT CALLBACK owner_window(HWND window, UINT message, WPARAM wide, LPARAM parameter)
{
    if (message != WM_HELP) return DefWindowProcW(window, message, wide, parameter);
    printf("Help tells the owner: ");
    print_help((const HELPINFO *)parameter);
    printf("\n");
    return TRUE;
}

static void check_help(void)
{
    WNDCLASSW class = {.lpfnWndProc = owner_window, .lpszClassName = L"message-box owner"};
    MSGBOXPARAMSW box = {.cbSize = sizeof(box), .lpszText = L"Some text", .lpszCaption = title,
                         .dwStyle = MB_OK | MB_HELP, .dwContextHelpId = 55};
    struct order order = {press_help, IDHELP, FALSE};
    int round;

    RegisterClassW(&class);
    box.hwndOwner = CreateWindowW(class.lpszClassName, L"", WS_POPUP, 0, 0, 0, 0, NULL, NULL, NULL, NULL);
    for (round = 0; round < 3; round++)
    {
        HANDLE thread = CreateThread(NULL, 0, act_on_box, &order, 0, NULL);

        if (round == 1) box.lpfnMsgBoxCallback = help_callback;
        if (round == 2) box.dwStyle = MB_OK; /* also without a Help button */
        MessageBoxIndirectW(&box);
        WaitForSingleObject(thread, INFINITE);
        CloseHandle(thread);
        if (!order.still_open) printf("Help closes the box\n");
    }
    DestroyWindow(box.hwndOwner);
}

/* Windows places the parts of a message box in dialog units of its font. */
static int units_x(SIZE base, int units)
{
    return MulDiv(units, base.cx, 4);
}

static int units_y(SIZE base, int units)
{
    return MulDiv(units, base.cy, 8);
}

static BOOL right;

static void expect(const char *what, int found, int expected)
{
    if (found == expected) return;
    printf(" %s %d instead of %d,", what, found, expected);
    right = FALSE;
}

/* Compare the box with the rules that were measured on Windows 11. */
static BOOL check_places(HWND box, WPARAM type)
{
    LOGFONTW fonts[3];
    NONCLIENTMETRICSW metrics = {.cbSize = sizeof(metrics)};
    HWND text = GetDlgItem(box, TEXT_ID), button = GetNextDlgTabItem(box, NULL, FALSE);
    RECT client, text_place, button_place, wrapped, caption = {0}, units = {0, 0, 4, 8}, work;
    int margin, content, inner, limit, frame = 2 * GetSystemMetrics(SM_CXFIXEDFRAME), icon = 0, icon_space = 0, i;
    WCHAR words[8000];
    HFONT caption_font;
    HDC screen;
    SIZE base;

    right = TRUE;
    SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, sizeof(metrics), &metrics, 0);
    SystemParametersInfoW(SPI_GETWORKAREA, 0, &work, 0);
    GetObjectW((HFONT)SendMessageW(box, WM_GETFONT, 0, 0), sizeof(fonts[0]), &fonts[0]);
    GetObjectW((HFONT)SendMessageW(text, WM_GETFONT, 0, 0), sizeof(fonts[1]), &fonts[1]);
    GetObjectW((HFONT)SendMessageW(button, WM_GETFONT, 0, 0), sizeof(fonts[2]), &fonts[2]);
    for (i = 0; i < 3; i++) expect("font", fonts[i].lfHeight, metrics.lfMessageFont.lfHeight + 1);
    MapDialogRect(box, &units);
    base.cx = units.right;
    base.cy = units.bottom;
    GetClientRect(box, &client);
    GetWindowRect(text, &text_place);
    MapWindowPoints(NULL, box, (POINT *)&text_place, 2);
    GetWindowRect(button, &button_place);
    MapWindowPoints(NULL, box, (POINT *)&button_place, 2);

    margin = units_x(base, 14);
    if (type & MB_ICONMASK)
    {
        icon = GetSystemMetrics(SM_CXICON);
        icon_space = icon + units_x(base, 12);
    }
    GetWindowTextW(text, words, ARRAYSIZE(words));
    screen = GetDC(NULL);
    SelectObject(screen, (HFONT)SendMessageW(box, WM_GETFONT, 0, 0));
    limit = units_x(base, 278) - frame;
    for (i = 0; i < 3; i++)
    {
        SetRect(&wrapped, 0, 0, limit - 2 * margin - icon_space, 0);
        DrawTextW(screen, words, -1, &wrapped,
                  DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX | DT_EXPANDTABS | DT_EDITCONTROL);
        content = MulDiv(max((int)wrapped.bottom, icon), 8, base.cy);
        if (units_y(base, content + 54) + GetSystemMetrics(SM_CYCAPTION) + frame <= work.bottom - work.top) break;
        if (i < 2) limit = max(limit, GetSystemMetrics(SM_CXSCREEN) * (i ? 7 : 5) / 8 - frame);
    }
    caption_font = CreateFontIndirectW(&metrics.lfCaptionFont);
    SelectObject(screen, caption_font);
    DrawTextW(screen, title, -1, &caption, DT_SINGLELINE | DT_NOPREFIX | DT_CALCRECT);
    ReleaseDC(NULL, screen);
    DeleteObject(caption_font);
    inner = max((int)wrapped.right + icon_space, units_x(base, 50));
    inner = max(inner, min((int)caption.right + 2 * GetSystemMetrics(SM_CXSIZE), units_x(base, 278) - frame) - 2 * margin);
    expect("width", client.right, units_x(base, MulDiv(inner + 2 * margin, 4, base.cx)));
    expect("height", client.bottom, units_y(base, content + 54));
    expect("left edge of the text", text_place.left,
           icon ? units_x(base, MulDiv(margin + icon + units_x(base, 5), 4, base.cx)) : units_x(base, 7));
    expect("top of the text", text_place.top,
           units_y(base, MulDiv(units_y(base, 14) + max(icon - (int)wrapped.bottom, 0) / 2, 8, base.cy)));
    expect("button width", button_place.right - button_place.left, units_x(base, 50));
    expect("button height", button_place.bottom - button_place.top, units_y(base, 14));
    expect("left edge of the button", button_place.left,
           units_x(base, MulDiv(inner + margin + frame - units_x(base, 50), 4, base.cx)));
    expect("top of the button", button_place.top, units_y(base, content + 32 + MulDiv(4, 8, base.cy)));
    return TRUE;
}

static void check_layout(const char *name, const WCHAR *text, UINT type)
{
    printf("%s:", name);
    show(text, type, check_places, type, NULL);
    printf(right ? " right\n" : "\n");
}

int main(void)
{
    static WCHAR words[6001];
    /* The clipboard is the same for all programs, so only one of these runs at a time. */
    HANDLE turn = CreateMutexW(NULL, FALSE, L"neodesk message-box test");
    unsigned int i;

    wsprintfW(title, L"mb%x", GetCurrentProcessId());
    WaitForSingleObject(turn, INFINITE);
    check_copy("OK", MB_OK);
    check_copy("Yes, No, Cancel", MB_YESNOCANCEL);
    check_copy("Abort, Retry, Ignore", MB_ABORTRETRYIGNORE);
    check_copy("Help", MB_CANCELTRYCONTINUE | MB_HELP);
    ReleaseMutex(turn);

    for (i = 0; i < ARRAYSIZE(types); i++) check_answers(types[i].name, types[i].type);
    for (i = MB_CANCELTRYCONTINUE + 1; i <= MB_TYPEMASK; i++)
    {
        SetLastError(0);
        if (MessageBoxW(NULL, L"Some text", title, i) || GetLastError() != 1438) printf("type %u opens a box\n", i);
    }
    check_time_limit("OK, 100 ms", MB_OK, 100, 5000);
    check_time_limit("Yes, No, 100 ms", MB_YESNO, 100, 5000);
    check_time_limit("Yes, No, 0 ms", MB_YESNO, 0, 300);
    check_help();

    check_layout("one line", L"Some text", MB_OK);
    check_layout("one line with an icon", L"Some text", MB_ICONERROR);
    check_layout("three lines", L"Some text\nand more\nand the end", MB_OK);
    check_layout("three lines with an icon", L"Some text\nand more\nand the end", MB_ICONWARNING);
    for (i = 0; i < ARRAYSIZE(words) - 1; i++) words[i] = i % 6 == 5 ? ' ' : 'a' + i % 26;
    words[1000] = 0;
    check_layout("1000 letters", words, MB_OK);
    check_layout("1000 letters with an icon", words, MB_ICONINFORMATION);
    words[1000] = ' ';
    check_layout("6000 letters", words, MB_OK);
    return 0;
}
