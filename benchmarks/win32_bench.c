// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup
//
// NeoDesk OS — Bare-Metal Win32 Machine-Code & Translation-Layer Benchmark Suite
// Compiles to a real Windows x86-64 PE32+ executable (`winegcc -b x86_64-windows`)
// and measures real Win32 kernel sync, case-insensitive filesystem path/DLL probing,
// GDI/DIB alpha blitting, virtual memory commit/fault, SRWLock contention, and
// registry read throughput in exact nanoseconds/op and ops/sec.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdint.h>

static double now_sec(void)
{
    static LARGE_INTEGER freq;
    LARGE_INTEGER t;
    if (!freq.QuadPart) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&t);
    return (double)t.QuadPart / (double)freq.QuadPart;
}

/* 1. Win32 Kernel Sync: Event SetEvent + WaitForSingleObject (exercises /dev/ntsync) */
static void bench_ntsync_event(void)
{
    const int N = 500000;
    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    double t0, dt;
    int i;
    for (i = 0; i < 1000; i++) { SetEvent(ev); WaitForSingleObject(ev, 0); }
    t0 = now_sec();
    for (i = 0; i < N; i++)
    {
        SetEvent(ev);
        WaitForSingleObject(ev, INFINITE);
    }
    dt = now_sec() - t0;
    CloseHandle(ev);
    printf("BENCH ntsync_event_roundtrip ops=%d sec=%.6f ops_per_sec=%.0f ns_per_op=%.1f\n",
           N, dt, N / dt, (dt * 1e9) / N);
}

/* 2. Win32 Uncontended SRWLock Acquire/Release (pure userspace machine-code sync) */
static void bench_srwlock(void)
{
    const int N = 5000000;
    SRWLOCK lock = SRWLOCK_INIT;
    double t0, dt;
    int i;
    t0 = now_sec();
    for (i = 0; i < N; i++)
    {
        AcquireSRWLockExclusive(&lock);
        ReleaseSRWLockExclusive(&lock);
    }
    dt = now_sec() - t0;
    printf("BENCH win32_srwlock ops=%d sec=%.6f ops_per_sec=%.0f ns_per_op=%.1f\n",
           N, dt, N / dt, (dt * 1e9) / N);
}

/* 3. Win32 Case-Insensitive Path & DLL Search Probing in a 2,500-file directory
 *    (reproduces Microsoft Office / Adobe / .NET / AAA game DLL & asset probing!) */
static void bench_fs_case_probe(const char *dir_utf8)
{
    WCHAR dir_w[512];
    WCHAR path_w[768];
    const int NUM_FILES = 2500;
    const int HIT_PROBES = 4000;
    const int MISS_PROBES = 4000;
    int i;
    double t0, dt_hit, dt_miss;
    DWORD hits = 0, misses = 0;

    MultiByteToWideChar(CP_UTF8, 0, dir_utf8, -1, dir_w, 512);
    CreateDirectoryW(dir_w, NULL);

    /* Populate 2,500 mixed-case DLL/asset files (simulating System32 / Office16) */
    for (i = 0; i < NUM_FILES; i++)
    {
        swprintf(path_w, 768, L"%ls\\ModuleAsset_%04d_Release.dll", dir_w, i);
        if (GetFileAttributesW(path_w) == INVALID_FILE_ATTRIBUTES)
        {
            HANDLE h = CreateFileW(path_w, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                                   FILE_ATTRIBUTE_NORMAL, NULL);
            if (h != INVALID_HANDLE_VALUE) CloseHandle(h);
        }
    }

    /* Warmup 50 calls */
    for (i = 0; i < 50; i++)
    {
        swprintf(path_w, 768, L"%ls\\moduleasset_%04d_release.DLL", dir_w, i);
        GetFileAttributesW(path_w);
    }

    /* Case-mismatch POSITIVE hits (wrong case vs on-disk filename!) */
    t0 = now_sec();
    for (i = 0; i < HIT_PROBES; i++)
    {
        int idx = (i * 37) % NUM_FILES;
        swprintf(path_w, 768, L"%ls\\MODULEASSET_%04d_release.DLL", dir_w, idx);
        if (GetFileAttributesW(path_w) != INVALID_FILE_ATTRIBUTES) hits++;
    }
    dt_hit = now_sec() - t0;

    /* NEGATIVE DLL search-path misses (file does not exist in this 2,500-file dir!) */
    t0 = now_sec();
    for (i = 0; i < MISS_PROBES; i++)
    {
        swprintf(path_w, 768, L"%ls\\MissingDep_%04d.dll", dir_w, i % 500);
        if (GetFileAttributesW(path_w) == INVALID_FILE_ATTRIBUTES) misses++;
    }
    dt_miss = now_sec() - t0;

    printf("BENCH win32_fs_case_hit_2500dir ops=%d matched=%lu sec=%.6f ops_per_sec=%.0f us_per_op=%.2f\n",
           HIT_PROBES, (unsigned long)hits, dt_hit, HIT_PROBES / dt_hit, (dt_hit * 1e6) / HIT_PROBES);
    printf("BENCH win32_fs_case_miss_2500dir ops=%d missed=%lu sec=%.6f ops_per_sec=%.0f us_per_op=%.2f\n",
           MISS_PROBES, (unsigned long)misses, dt_miss, MISS_PROBES / dt_miss, (dt_miss * 1e6) / MISS_PROBES);
}

/* 4. Win32 GDI/DIB 32-bpp AlphaBlend + StretchDIBits Throughput (exercises win32u.so!) */
static void bench_gdi_dib_blit(void)
{
    const int W = 1280, H = 720, ITERS = 120;
    HDC src_dc = CreateCompatibleDC(NULL);
    HDC dst_dc = CreateCompatibleDC(NULL);
    BITMAPINFO bi;
    void *src_bits = NULL, *dst_bits = NULL;
    HBITMAP src_bmp, dst_bmp;
    HGDIOBJ old_s, old_d;
    BLENDFUNCTION bf = { AC_SRC_OVER, 0, 200, AC_SRC_ALPHA };
    double t0, dt;
    int i;

    ZeroMemory(&bi, sizeof(bi));
    bi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bi.bmiHeader.biWidth = W;
    bi.bmiHeader.biHeight = -H;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;

    src_bmp = CreateDIBSection(src_dc, &bi, DIB_RGB_COLORS, &src_bits, NULL, 0);
    dst_bmp = CreateDIBSection(dst_dc, &bi, DIB_RGB_COLORS, &dst_bits, NULL, 0);
    old_s = SelectObject(src_dc, src_bmp);
    old_d = SelectObject(dst_dc, dst_bmp);

    memset(src_bits, 0x80, (size_t)W * H * 4);
    memset(dst_bits, 0x40, (size_t)W * H * 4);

    /* Warmup */
    GdiAlphaBlend(dst_dc, 0, 0, W, H, src_dc, 0, 0, W, H, bf);

    t0 = now_sec();
    for (i = 0; i < ITERS; i++)
    {
        GdiAlphaBlend(dst_dc, 0, 0, W, H, src_dc, 0, 0, W, H, bf);
    }
    dt = now_sec() - t0;

    SelectObject(src_dc, old_s);
    SelectObject(dst_dc, old_d);
    DeleteObject(src_bmp);
    DeleteObject(dst_bmp);
    DeleteDC(src_dc);
    DeleteDC(dst_dc);

    double mpix_per_sec = ((double)W * H * ITERS) / (dt * 1e6);
    printf("BENCH win32_gdi_alphablend_720p frames=%d sec=%.6f fps=%.1f mpix_per_sec=%.1f\n",
           ITERS, dt, ITERS / dt, mpix_per_sec);
}

/* 5. Win32 VirtualAlloc + First-Touch Page Fault Throughput (64 MiB) */
static void bench_virtual_alloc_fault(void)
{
    const size_t BYTES = 64 * 1024 * 1024;
    const int ITERS = 8;
    double t0, dt;
    int iter;
    volatile uint64_t sink = 0;

    t0 = now_sec();
    for (iter = 0; iter < ITERS; iter++)
    {
        uint8_t *p = (uint8_t *)VirtualAlloc(NULL, BYTES, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        for (size_t off = 0; off < BYTES; off += 4096) p[off] = (uint8_t)(off ^ iter);
        sink += p[BYTES - 4096];
        VirtualFree(p, 0, MEM_RELEASE);
    }
    dt = now_sec() - t0;
    (void)sink;
    double gb_s = ((double)BYTES * ITERS) / (dt * 1024.0 * 1024.0 * 1024.0);
    printf("BENCH win32_virtualalloc_64m iters=%d sec=%.6f gb_per_sec=%.2f ms_per_64m=%.2f\n",
           ITERS, dt, gb_s, (dt * 1000.0) / ITERS);
}

/* 6. Win32 Registry Read Throughput (HKLM query loop) */
static void bench_registry_read(void)
{
    const int N = 100000;
    HKEY key = NULL;
    WCHAR buf[256];
    DWORD sz, type;
    double t0, dt;
    int i;

    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                      0, KEY_READ, &key) != ERROR_SUCCESS)
        return;

    t0 = now_sec();
    for (i = 0; i < N; i++)
    {
        sz = sizeof(buf);
        RegQueryValueExW(key, L"CurrentBuildNumber", NULL, &type, (LPBYTE)buf, &sz);
    }
    dt = now_sec() - t0;
    RegCloseKey(key);
    printf("BENCH win32_reg_query ops=%d sec=%.6f ops_per_sec=%.0f us_per_op=%.2f\n",
           N, dt, N / dt, (dt * 1e6) / N);
}

int main(int argc, char **argv)
{
    const char *dir = (argc > 1) ? argv[1] : "C:\\neodesk_bench_dir";
    bench_ntsync_event();
    bench_srwlock();
    bench_fs_case_probe(dir);
    bench_gdi_dib_blit();
    bench_virtual_alloc_fault();
    bench_registry_read();
    return 0;
}
