/* SPDX-License-Identifier: MIT
 * Copyright (c) 2027 Randy Northrup
 *
 * Verifies CLSID_InternetShortcut IPersistFile::Save succeeds while an IPropertyStorage handle
 * opened via IPropertySetStorage::Open(&FMTID_Intshcut, STGM_WRITE, ...) is still open (the
 * pattern used by WiX v4 Wix4CreateInternetShortcuts when installing .url shortcuts such as
 * Node.js's MSI installer, WineHQ bug 60793). */

#define COBJMACROS
#define INITGUID
#include <stdio.h>
#include <string.h>

#include <windows.h>
#include <objbase.h>
#include <intshcut.h>
#include <shlobj.h>
#include <shlguid.h>
#include <propidl.h>

static int fail(const char *step, HRESULT hr)
{
    fprintf(stderr, "FAIL %s: hr=0x%08lx\n", step, (unsigned long)hr);
    return 1;
}

int main(void)
{
    HRESULT hr;
    IUniformResourceLocatorW *url = NULL;
    IPropertySetStorage *pss = NULL;
    IPropertyStorage *ps_write = NULL;
    IPropertyStorage *ps_read = NULL;
    IPersistFile *pf = NULL;
    PROPSPEC specs[2];
    PROPVARIANT vals[2];
    WCHAR temp_dir[MAX_PATH];
    WCHAR url_path[MAX_PATH];
    char buf[1024];
    DWORD nread = 0;
    HANDLE hf;

    hr = CoInitializeEx(NULL, COINIT_APARTMENTTHREADED);
    if (FAILED(hr)) return fail("CoInitializeEx", hr);

    hr = CoCreateInstance(&CLSID_InternetShortcut, NULL, CLSCTX_INPROC_SERVER,
                          &IID_IUniformResourceLocatorW, (void **)&url);
    if (FAILED(hr)) return fail("CoCreateInstance(CLSID_InternetShortcut)", hr);

    hr = url->lpVtbl->SetURL(url, L"https://nodejs.org/", 0);
    if (FAILED(hr)) return fail("SetURL", hr);

    hr = url->lpVtbl->QueryInterface(url, &IID_IPropertySetStorage, (void **)&pss);
    if (FAILED(hr)) return fail("QI(IPropertySetStorage)", hr);

    /* Open FMTID_Intshcut for write and keep ps_write alive across IPersistFile::Save, matching WiX v4. */
    hr = IPropertySetStorage_Open(pss, &FMTID_Intshcut, STGM_WRITE, &ps_write);
    if (FAILED(hr)) return fail("IPropertySetStorage::Open(STGM_WRITE)", hr);

    specs[0].ulKind = PRSPEC_PROPID;
    specs[0].propid = PID_IS_ICONFILE;
    PropVariantInit(&vals[0]);
    vals[0].vt = VT_LPWSTR;
    vals[0].pwszVal = (LPWSTR)L"C:\\Program Files\\nodejs\\node.exe";

    specs[1].ulKind = PRSPEC_PROPID;
    specs[1].propid = PID_IS_ICONINDEX;
    PropVariantInit(&vals[1]);
    vals[1].vt = VT_I4;
    vals[1].lVal = 2;

    hr = IPropertyStorage_WriteMultiple(ps_write, 2, specs, vals, 0);
    if (FAILED(hr)) return fail("WriteMultiple", hr);

    hr = url->lpVtbl->QueryInterface(url, &IID_IPersistFile, (void **)&pf);
    if (FAILED(hr)) return fail("QI(IPersistFile)", hr);

    if (!GetTempPathW(MAX_PATH, temp_dir)) return fail("GetTempPathW", HRESULT_FROM_WIN32(GetLastError()));
    _snwprintf(url_path, MAX_PATH, L"%s\\neodesk-intshcut-test.url", temp_dir);
    DeleteFileW(url_path);

    /* Critical check: Save MUST succeed while ps_write is still open. */
    hr = IPersistFile_Save(pf, url_path, TRUE);
    if (FAILED(hr)) return fail("IPersistFile::Save(while ps_write open)", hr);

    /* A second concurrent Open(STGM_READ) on the same InternetShortcut must also succeed. */
    hr = IPropertySetStorage_Open(pss, &FMTID_Intshcut, STGM_READ, &ps_read);
    if (FAILED(hr)) return fail("IPropertySetStorage::Open(STGM_READ while open)", hr);
    IPropertyStorage_Release(ps_read);
    ps_read = NULL;

    /* Also test empty iconfile + index 0 (exact WiX v4 arguments when no IconFile is configured). */
    vals[0].pwszVal = (LPWSTR)L"";
    vals[1].lVal = 0;
    hr = IPropertyStorage_WriteMultiple(ps_write, 2, specs, vals, 0);
    if (FAILED(hr)) return fail("WriteMultiple(empty icon)", hr);

    hr = IPersistFile_Save(pf, url_path, TRUE);
    if (FAILED(hr)) return fail("IPersistFile::Save(empty icon while ps_write open)", hr);

    /* Write back the non-empty icon and save once more, then verify file content on disk. */
    vals[0].pwszVal = (LPWSTR)L"C:\\Program Files\\nodejs\\node.exe";
    vals[1].lVal = 2;
    hr = IPropertyStorage_WriteMultiple(ps_write, 2, specs, vals, 0);
    if (FAILED(hr)) return fail("WriteMultiple(final)", hr);

    hr = IPersistFile_Save(pf, url_path, TRUE);
    if (FAILED(hr)) return fail("IPersistFile::Save(final)", hr);

    IPersistFile_Release(pf);
    IPropertyStorage_Release(ps_write);
    IPropertySetStorage_Release(pss);
    url->lpVtbl->Release(url);

    hf = CreateFileW(url_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return fail("CreateFileW(read .url)", HRESULT_FROM_WIN32(GetLastError()));
    memset(buf, 0, sizeof(buf));
    if (!ReadFile(hf, buf, sizeof(buf) - 1, &nread, NULL))
    {
        CloseHandle(hf);
        return fail("ReadFile(.url)", HRESULT_FROM_WIN32(GetLastError()));
    }
    CloseHandle(hf);
    DeleteFileW(url_path);

    if (!strstr(buf, "URL=https://nodejs.org/") ||
        !strstr(buf, "ICONFILE=C:\\Program Files\\nodejs\\node.exe") ||
        !strstr(buf, "ICONINDEX=2"))
    {
        fprintf(stderr, "FAIL unexpected .url content:\n%s\n", buf);
        return 1;
    }

    CoUninitialize();
    printf("PASS internet-shortcut saved cleanly while IPropertyStorage remained open\n");
    return 0;
}
