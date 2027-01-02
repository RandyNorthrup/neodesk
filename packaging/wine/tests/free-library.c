// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

/* When does a library leave the program that loaded it?
 *
 * windows-answers.py builds this file four times: as the program and as the libraries "used", "user" and "keeper".
 * "user" and "keeper" are linked to "used". "keeper" also loads it itself, and frees it when it goes. */

#include <windows.h>

#if defined(LIBRARY_used)

__declspec(dllexport) int used(void)
{
    return 1;
}

#elif defined(LIBRARY_user)

__declspec(dllimport) int used(void);

__declspec(dllexport) int user(void)
{
    return used();
}

#elif defined(LIBRARY_keeper)

__declspec(dllimport) int used(void);

__declspec(dllexport) int keeper(void)
{
    return used();
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, void *reserved)
{
    static HMODULE kept;

    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) kept = LoadLibraryA(USED);
    if (reason == DLL_PROCESS_DETACH) FreeLibrary(kept);
    return TRUE;
}

#else

#include <stdio.h>

static void loaded(const char *what, int answer)
{
    printf("  %s: %d, loaded:%s%s%s\n", what, answer, GetModuleHandleA(USED) ? " used" : "",
           GetModuleHandleA(USER) ? " user" : "", GetModuleHandleA(KEEPER) ? " keeper" : "");
}

static void load(const char *what, const char *library)
{
    loaded(what, LoadLibraryA(library) != NULL);
}

static void free_library(const char *what, const char *library)
{
    HMODULE module = GetModuleHandleA(library);

    loaded(what, module ? FreeLibrary(module) : -1);
}

int main(void)
{
    int i;

    printf("only another library uses it\n");
    load("load user", USER);
    for (i = 0; i < 3; i++) free_library("free used", USED);
    free_library("free user", USER);

    printf("the program uses it too\n");
    load("load user", USER);
    load("load used", USED);
    for (i = 0; i < 3; i++) free_library("free used", USED);
    free_library("free user", USER);

    printf("the program goes on using it\n");
    load("load used", USED);
    load("load user", USER);
    free_library("free user", USER);
    free_library("free used", USED);

    printf("freed too often, then loaded\n");
    load("load user", USER);
    for (i = 0; i < 2; i++) free_library("free used", USED);
    load("load used", USED);
    free_library("free user", USER);
    free_library("free used", USED);

    printf("two libraries use it\n");
    load("load user", USER);
    load("load keeper", KEEPER);
    for (i = 0; i < 4; i++) free_library("free used", USED);
    free_library("free user", USER);
    free_library("free keeper", KEEPER);

    printf("a library frees it when it goes\n");
    load("load keeper", KEEPER);
    free_library("free keeper", KEEPER);
    return 0;
}

#endif
