/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if letters are joined and placed (issue #195), and where the cursor stops in a text field (issue #205).
 * Used by windows-answers.py. The fonts of Windows and NeoDesk differ, so it compares two ways to write a text:
 * U+200C keeps letters apart, and many letters exist as one character and as a letter with separate marks.
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>

#define WIDTH 400
#define HEIGHT 64

static const struct
{
    const char *language, *what;
    const WCHAR *first, *second;
} pairs[] = {
    {"Latin", "accents", L"caf\x00e9 \x00fc \x00f1 \x00c5", L"cafe\x0301 u\x0308 n\x0303 A\x030a"},
    {"Cyrillic", "accents", L"\x0439", L"\x0438\x0306"},
    {"Arabic", "joined", L"\x0628\x0628", L"\x0628\x200c\x0628"},
    {"Arabic", "lam alef", L"\x0644\x0627", L"\x0644\x200c\x0627"},
    {"Persian", "joined", L"\x06af\x0686\x067e\x0698", L"\x06af\x200c\x0686\x200c\x067e\x200c\x0698"},
    {"Urdu", "joined", L"\x06c1\x06cc\x06ba", L"\x06c1\x200c\x06cc\x200c\x06ba"},
    {"Syriac", "joined", L"\x072b\x0720\x0721\x0710", L"\x072b\x200c\x0720\x200c\x0721\x200c\x0710"},
    {"N'Ko", "joined", L"\x07d2\x07de\x07cf", L"\x07d2\x200c\x07de\x200c\x07cf"},
    {"Mongolian", "joined", L"\x182e\x1823\x1829", L"\x182e\x200c\x1823\x200c\x1829"},
    {"Hindi", "joined", L"\x0915\x094d\x0937", L"\x0915\x094d\x200c\x0937"},
    {"Hindi", "reph", L"\x0930\x094d\x0915", L"\x0930\x094d\x200c\x0915"},
    {"Hindi", "nukta", L"\x0958", L"\x0915\x093c"},
    {"Bengali", "joined", L"\x0995\x09cd\x09b7", L"\x0995\x09cd\x200c\x09b7"},
    {"Bengali", "vowel", L"\x0995\x09cb", L"\x0995\x09c7\x09be"},
    {"Bengali", "vowel2", L"\x0995\x09cc", L"\x0995\x09c7\x09d7"},
    {"Punjabi", "joined", L"\x0a38\x0a4d\x0a30", L"\x0a38\x0a4d\x200c\x0a30"},
    {"Gujarati", "joined", L"\x0a95\x0acd\x0ab7", L"\x0a95\x0acd\x200c\x0ab7"},
    {"Odia", "joined", L"\x0b15\x0b4d\x0b37", L"\x0b15\x0b4d\x200c\x0b37"},
    {"Odia", "vowel", L"\x0b15\x0b4b", L"\x0b15\x0b47\x0b3e"},
    {"Tamil", "joined", L"\x0b95\x0bcd\x0bb7", L"\x0b95\x0bcd\x200c\x0bb7"},
    {"Tamil", "vowel", L"\x0b95\x0bca", L"\x0b95\x0bc6\x0bbe"},
    {"Tamil", "vowel2", L"\x0b95\x0bcc", L"\x0b95\x0bc6\x0bd7"},
    {"Telugu", "joined", L"\x0c38\x0c4d\x0c15", L"\x0c38\x0c4d\x200c\x0c15"},
    {"Telugu", "vowel", L"\x0c15\x0c48", L"\x0c15\x0c46\x0c56"},
    {"Kannada", "joined", L"\x0cb8\x0ccd\x0c95", L"\x0cb8\x0ccd\x200c\x0c95"},
    {"Kannada", "vowel", L"\x0c95\x0ccb", L"\x0c95\x0cc6\x0cc2\x0cd5"},
    {"Malayalam", "joined", L"\x0d15\x0d4d\x0d15", L"\x0d15\x0d4d\x200c\x0d15"},
    {"Malayalam", "vowel", L"\x0d15\x0d4b", L"\x0d15\x0d47\x0d3e"},
    {"Sinhala", "joined", L"\x0d9a\x0dca\x200d\x0dc2", L"\x0d9a\x0dca\x0dc2"},
    {"Thai", "sara am", L"\x0e19\x0e33", L"\x0e19\x0e4d\x0e32"},
    {"Lao", "sara am", L"\x0e99\x0eb3", L"\x0e99\x0ecd\x0eb2"},
    {"Khmer", "subscript", L"\x1780\x17d2\x1780", L"\x1780\x200c\x1780"},
    {"Burmese", "stacked", L"\x1000\x1039\x1000", L"\x1000\x103a\x1000"},
    {"Tibetan", "stacked", L"\x0f62\x0f92\x0fb1", L"\x0f62\x0f42\x0f61"},
    {"Tibetan", "vowel", L"\x0f42\x0f81", L"\x0f42\x0f71\x0f80"},
    {"Hebrew", "dots", L"\xfb2c", L"\x05e9\x05bc\x05c1"},
    {"Javanese", "stacked", L"\xa98f\xa9c0\xa98f", L"\xa98f\xa98f"},
    {"Balinese", "stacked", L"\x1b13\x1b44\x1b13", L"\x1b13\x1b13"},
    {"Korean", "syllable", L"\xd55c", L"\x1112\x1161\x11ab"},
    {"Vietnamese", "marks", L"\x1ec7", L"e\x0323\x0302"},
    {"Vietnamese", "marks2", L"\x1ebf", L"e\x0302\x0301"},
    {"Greek", "marks", L"\x0390", L"\x03b9\x0308\x0301"},
};

static const struct
{
    const char *language;
    const WCHAR *text;
} words[] = {
    {"Arabic", L"\x0644\x0650\x0644\x0652\x0628\x064e\x064a\x0652\x062a"},
    {"Hebrew", L"\x05e9\x05b8\x05c1\x05dc\x05d5\x05b9\x05dd"},
    {"Hindi", L"\x0939\x093f\x0928\x094d\x0926\x0940 \x0915\x094d\x0937\x093f"},
    {"Bengali", L"\x09b8\x09cd\x09a4\x09cd\x09b0\x09c0 \x0995\x09cb"},
    {"Punjabi", L"\x0a38\x0a4d\x0a30\x0a40 \x0a1c\x0a40"},
    {"Gujarati", L"\x0a95\x0acd\x0ab7\x0abf \x0aae\x0ac7"},
    {"Odia", L"\x0b15\x0b4d\x0b37\x0b3f \x0b13"},
    {"Tamil", L"\x0ba4\x0bae\x0bbf\x0bb4\x0bcd\x0b95\x0bca"},
    {"Telugu", L"\x0c38\x0c4d\x0c24\x0c4d\x0c30\x0c40 \x0c32"},
    {"Kannada", L"\x0cb8\x0ccd\x0ca4\x0ccd\x0cb0\x0cc0 \x0cb2"},
    {"Malayalam", L"\x0d38\x0d4d\x0d24\x0d4d\x0d30\x0d40 \x0d32"},
    {"Sinhala", L"\x0dc1\x0dca\x200d\x0dbb\x0dd3 \x0dbd"},
    {"Thai", L"\x0e17\x0e35\x0e48\x0e19\x0e35\x0e49\x0e01\x0e33"},
    {"Lao", L"\x0e99\x0eb5\x0ec9\x0e99\x0eb3"},
    {"Khmer", L"\x1781\x17d2\x1789\x17bb\x17c6\x17a2\x17b6\x1785"},
    {"Burmese", L"\x1019\x103c\x1014\x103a\x1019\x102c\x1018\x102c"},
    {"Tibetan", L"\x0f62\x0f92\x0fb1\x0f74\x0f0b\x0f58\x0f72"},
    {"Javanese", L"\xa98f\xa9c0\xa98f\xa9b6\xa98f"},
    {"Vietnamese", L"\x1ec7t"},
    {"Japanese", L"\x304b\x3099\x304d"},
    {"Chinese", L"\x845b\xdb40\xdd00\x5b50"},
    {"Emoji", L"a\xd83d\xde00z\x2764\xfe0f"},
    {"Adlam", L"\xd83a\xdd00\xd83a\xdd01\xd83a\xdd44\xd83a\xdd02"},
};

static DWORD first_picture[WIDTH * HEIGHT];

int main(void)
{
    BITMAPINFO info = {{sizeof(BITMAPINFOHEADER), WIDTH, -HEIGHT, 1, 32, BI_RGB, 0, 0, 0, 0, 0}, {{0, 0, 0, 0}}};
    HDC dc = CreateCompatibleDC(NULL);
    DWORD *pixels;
    HFONT font;
    size_t i;

    SelectObject(dc, CreateDIBSection(dc, &info, DIB_RGB_COLORS, (void **)&pixels, NULL, 0));
    font = CreateFontW(-32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, NONANTIALIASED_QUALITY, 0, L"Arial");
    SelectObject(dc, font);

    for (i = 0; i < ARRAYSIZE(pairs); i++)
    {
        memset(pixels, 0xff, sizeof(first_picture));
        ExtTextOutW(dc, 40, 8, 0, NULL, pairs[i].first, lstrlenW(pairs[i].first), NULL);
        GdiFlush();
        memcpy(first_picture, pixels, sizeof(first_picture));
        memset(pixels, 0xff, sizeof(first_picture));
        ExtTextOutW(dc, 40, 8, 0, NULL, pairs[i].second, lstrlenW(pairs[i].second), NULL);
        GdiFlush();
        printf("%s, %s: %s\n", pairs[i].language, pairs[i].what,
               memcmp(first_picture, pixels, sizeof(first_picture)) ? "different" : "same");
        fflush(stdout);
    }

    for (i = 0; i < ARRAYSIZE(words); i++)
    {
        HWND field = CreateWindowExW(0, L"EDIT", words[i].text, WS_POPUP | ES_AUTOHSCROLL, 0, 0, WIDTH, HEIGHT, NULL,
                                     NULL, NULL, NULL);
        DWORD now = 0, before;

        SendMessageW(field, WM_SETFONT, (WPARAM)font, FALSE);
        printf("%s, cursor:", words[i].language);
        do
        {
            before = now;
            SendMessageW(field, WM_KEYDOWN, VK_RIGHT, 0x14d0001);
            SendMessageW(field, EM_GETSEL, 0, (LPARAM)&now);
            if (now != before) printf(" %lu", now);
        } while (now != before);
        SendMessageW(field, WM_CHAR, VK_BACK, 0xe0001);
        printf(", after Backspace: %d of %d\n", GetWindowTextLengthW(field), lstrlenW(words[i].text));
        fflush(stdout);
        DestroyWindow(field);
    }
    return 0;
}
