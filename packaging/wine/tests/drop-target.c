/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells who may register and revoke the drop target of a window (issue #191). Used by windows-answers.py.
 */
#define COBJMACROS
#include <ole2.h>
#include <stdio.h>
#include <windows.h>

static LONG references = 1;

static HRESULT STDMETHODCALLTYPE query_interface(IDropTarget *target, REFIID iid, void **object)
{
    *object = NULL;
    if (!IsEqualIID(iid, &IID_IUnknown) && !IsEqualIID(iid, &IID_IDropTarget)) return E_NOINTERFACE;
    InterlockedIncrement(&references);
    *object = target;
    return S_OK;
}

static ULONG STDMETHODCALLTYPE add_ref(IDropTarget *target)
{
    (void)target;
    return InterlockedIncrement(&references);
}

static ULONG STDMETHODCALLTYPE release(IDropTarget *target)
{
    (void)target;
    return InterlockedDecrement(&references);
}

static IDropTargetVtbl methods = {.QueryInterface = query_interface, .AddRef = add_ref, .Release = release};
static IDropTarget target = {&methods};

static void set_target(const char *who, HWND window)
{
    printf("%s registers: %08lx\n", who, RegisterDragDrop(window, &target));
    fflush(stdout);
}

static void revoke(const char *who, HWND window)
{
    printf("%s revokes: %08lx\n", who, RevokeDragDrop(window));
    fflush(stdout);
}

static HWND create_window(void)
{
    return CreateWindowA("static", "drop target", WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, NULL, NULL, NULL, NULL);
}

/* The window of another process or thread answers while this one waits. */
static void wait_for(HANDLE other)
{
    MSG message;

    while (MsgWaitForMultipleObjects(1, &other, FALSE, INFINITE, QS_ALLINPUT) == WAIT_OBJECT_0 + 1)
        while (PeekMessageA(&message, NULL, 0, 0, PM_REMOVE)) DispatchMessageA(&message);
}

static void ask_from_outside(const char *who, HWND registered, HWND unused)
{
    OleInitialize(NULL);
    revoke(who, registered);
    revoke(who, unused);
    set_target(who, unused);
    revoke(who, unused);
    set_target(who, registered);
    OleUninitialize();
}

static DWORD WINAPI other_thread(void *windows)
{
    ask_from_outside("other thread", ((HWND *)windows)[0], ((HWND *)windows)[1]);
    return 0;
}

int main(int argc, char **argv)
{
    STARTUPINFOA startup = {.cb = sizeof(startup)};
    char path[MAX_PATH], command[MAX_PATH + 64];
    PROCESS_INFORMATION process;
    HWND windows[2];

    if (argc == 3)
    {
        ask_from_outside("other process", (HWND)(ULONG_PTR)strtoull(argv[1], NULL, 16),
                         (HWND)(ULONG_PTR)strtoull(argv[2], NULL, 16));
        return 0;
    }
    OleInitialize(NULL);
    windows[0] = create_window();
    windows[1] = create_window();
    set_target("owner", windows[0]);
    GetModuleFileNameA(NULL, path, sizeof(path));
    snprintf(command, sizeof(command), "\"%s\" %llx %llx", path, (unsigned long long)(ULONG_PTR)windows[0],
             (unsigned long long)(ULONG_PTR)windows[1]);
    if (!CreateProcessA(NULL, command, NULL, NULL, TRUE, 0, NULL, NULL, &startup, &process)) return 1;
    wait_for(process.hProcess);
    set_target("owner", windows[0]);
    revoke("owner", windows[0]);
    set_target("owner", windows[0]);
    wait_for(CreateThread(NULL, 0, other_thread, windows, 0, NULL));
    revoke("owner", windows[0]);
    return 0;
}
