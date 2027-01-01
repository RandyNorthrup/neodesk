// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/* Presses and releases keys with SendInput, one for every line it reads: "<virtual key> <scan code> <flags>", all
 * hexadecimal. After each it prints whether Wine holds the key down, and how many key messages its own window got.
 * For input-bridge.py. */

#include <stdio.h>
#include <windows.h>

int main( void )
{
    unsigned int vk, scan, flags;
    HWND window = CreateWindowW( L"static", L"held-keys", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 300, 200, NULL, NULL,
                                 NULL, NULL );
    MSG msg;

    SetForegroundWindow( window );
    SetFocus( window );
    while (scanf( "%x %x %x", &vk, &scan, &flags ) == 3)
    {
        INPUT input = {INPUT_KEYBOARD};
        int messages = 0;

        while (PeekMessageW( &msg, NULL, 0, 0, PM_REMOVE )) DispatchMessageW( &msg );
        input.ki.wVk = vk;
        input.ki.wScan = scan;
        input.ki.dwFlags = flags;
        if (SendInput( 1, &input, sizeof(input) ) != 1) printf( "failed: " );
        Sleep( 50 );
        while (PeekMessageW( &msg, NULL, 0, 0, PM_REMOVE ))
        {
            if (msg.message == WM_KEYDOWN || msg.message == WM_KEYUP) messages++;
            DispatchMessageW( &msg );
        }
        if (flags & KEYEVENTF_UNICODE) vk = VK_PACKET;
        else if (!vk) vk = MapVirtualKeyW( scan, MAPVK_VSC_TO_VK );
        printf( "%s %d\n", GetAsyncKeyState( vk ) & 0x8000 ? "down" : "up", messages );
        fflush( stdout );
    }
    return 0;
}
