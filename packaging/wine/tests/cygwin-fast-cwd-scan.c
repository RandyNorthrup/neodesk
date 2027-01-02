/*
 * Standalone Win32 regression test for 143-ntdll-rtlgetcurrentdirectory-call-first.patch:
 * verifies that Cygwin/MSYS2's find_fast_cwd_pointer() byte scan
 *   memchr(GetProcAddress(ntdll, "RtlGetCurrentDirectory_U"), 0xe8, 80)
 * never lands on an incidental 0xe8 byte whose 32-bit relative target points
 * into unmapped memory, and that RtlGetCurrentDirectory_U returns the current
 * working directory cleanly.
 *
 * Build (x86_64):
 *   x86_64-w64-mingw32-gcc -O2 -Wall -Wextra -o cygwin-fast-cwd-scan.exe cygwin-fast-cwd-scan.c
 */

#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <windows.h>

typedef ULONG (WINAPI *PFN_RtlGetCurrentDirectory_U)(ULONG buflen, LPWSTR buf);

int main(void)
{
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    const uint8_t *fn;
    const uint8_t *call;
    PFN_RtlGetCurrentDirectory_U pRtlGetCurrentDirectory_U;
    WCHAR buf[MAX_PATH];
    ULONG bytes;

    if (!ntdll)
    {
        fprintf(stderr, "FAIL: GetModuleHandleA(ntdll.dll) returned NULL\n");
        return 1;
    }

    pRtlGetCurrentDirectory_U =
        (PFN_RtlGetCurrentDirectory_U)(void *)GetProcAddress(ntdll, "RtlGetCurrentDirectory_U");
    if (!pRtlGetCurrentDirectory_U)
    {
        fprintf(stderr, "FAIL: GetProcAddress(RtlGetCurrentDirectory_U) returned NULL\n");
        return 2;
    }

    fn = (const uint8_t *)pRtlGetCurrentDirectory_U;
    call = (const uint8_t *)memchr(fn, 0xe8, 80);
    if (call)
    {
        int32_t rel = 0;
        const uint8_t *target;
        MEMORY_BASIC_INFORMATION mbi;
        unsigned char probe[80];

        memcpy(&rel, call + 1, sizeof(rel));
        target = call + 5 + (intptr_t)rel;
        memset(&mbi, 0, sizeof(mbi));
        if (!VirtualQuery(target, &mbi, sizeof(mbi)) ||
            mbi.State != MEM_COMMIT ||
            mbi.AllocationBase != (PVOID)ntdll ||
            !(mbi.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY)))
        {
            fprintf(stderr,
                    "FAIL: first 0xe8 at +%td in RtlGetCurrentDirectory_U decodes to %p outside ntdll %p (state=0x%lx protect=0x%lx)\n",
                    call - fn, target, (void *)ntdll, mbi.State, mbi.Protect);
            return 3;
        }
        /* Ensure the 80-byte memmem window Cygwin/MSYS2 scans is readable. */
        if ((uintptr_t)target + sizeof(probe) > (uintptr_t)mbi.BaseAddress + mbi.RegionSize)
        {
            fprintf(stderr, "FAIL: 80-byte scan window at %p exceeds mapped ntdll region\n", target);
            return 4;
        }
        memcpy(probe, target, sizeof(probe));
        (void)probe[0];
    }

    memset(buf, 0, sizeof(buf));
    bytes = pRtlGetCurrentDirectory_U(sizeof(buf), buf);
    if (bytes == 0 || buf[0] == 0)
    {
        fprintf(stderr, "FAIL: RtlGetCurrentDirectory_U returned %lu bytes\n", bytes);
        return 5;
    }

    printf("PASS: RtlGetCurrentDirectory_U first-0xe8 scan target valid inside ntdll (%lu bytes)\n", bytes);
    return 0;
}
