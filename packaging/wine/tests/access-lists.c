/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells which objects keep an access list that nothing may be added to (issue #190). Used by windows-answers.py.
 */
#include <aclapi.h>
#include <sddl.h>
#include <stdio.h>
#include <windows.h>

static void set_list(const char *what, HANDLE object, SE_OBJECT_TYPE type, ACL *list, DWORD flags)
{
    SECURITY_DESCRIPTOR_CONTROL control = 0;
    PSECURITY_DESCRIPTOR descriptor;
    DWORD revision, error;
    ACL *stored = NULL;

    error = SetSecurityInfo(object, type, DACL_SECURITY_INFORMATION | flags, NULL, NULL, list, NULL);
    if (!error) error = GetSecurityInfo(object, type, DACL_SECURITY_INFORMATION, NULL, NULL, &stored, NULL, &descriptor);
    if (error)
    {
        printf("  %s: error %lu\n", what, error);
        return;
    }
    GetSecurityDescriptorControl(descriptor, &control, &revision);
    printf("  %s: protected=%d", what, (control & SE_DACL_PROTECTED) != 0);
    if (type == SE_FILE_OBJECT) printf(" from the folder=%d", stored && list && stored->AceCount > list->AceCount);
    printf("\n");
    LocalFree(descriptor);
}

static void ask(const char *kind, HANDLE object, SE_OBJECT_TYPE type, ACL *list)
{
    const DWORD protected = PROTECTED_DACL_SECURITY_INFORMATION, open = UNPROTECTED_DACL_SECURITY_INFORMATION;

    printf("%s\n", kind);
    set_list("a list", object, type, list, 0);
    set_list("protected", object, type, list, protected);
    set_list("a list after that", object, type, list, 0);
    set_list("unprotected", object, type, list, open);
    set_list("both", object, type, list, protected | open);
    set_list("unprotected after that", object, type, list, open);
    set_list("no list", object, type, NULL, 0);
}

int main(void)
{
    const DWORD access = GENERIC_WRITE | READ_CONTROL | WRITE_DAC | DELETE;
    PSECURITY_DESCRIPTOR descriptor;
    BOOL present, defaulted;
    char name[64], key[96];
    HANDLE object;
    HKEY registry;
    ACL *list;

    snprintf(name, sizeof(name), "access-lists-%lu", GetCurrentProcessId());
    snprintf(key, sizeof(key), "Software\\%s", name);
    ConvertStringSecurityDescriptorToSecurityDescriptorA("D:(A;;GA;;;WD)", SDDL_REVISION_1, &descriptor, NULL);
    GetSecurityDescriptorDacl(descriptor, &present, &list, &defaulted);

    object = CreateFileA(name, access, 0, NULL, CREATE_ALWAYS, FILE_FLAG_DELETE_ON_CLOSE, NULL);
    ask("file", object, SE_FILE_OBJECT, list);
    CloseHandle(object);

    RegCreateKeyExA(HKEY_CURRENT_USER, key, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &registry, NULL);
    ask("registry key", registry, SE_REGISTRY_KEY, list);
    RegCloseKey(registry);
    RegDeleteKeyA(HKEY_CURRENT_USER, key);

    ask("event", CreateEventA(NULL, FALSE, FALSE, name), SE_KERNEL_OBJECT, list);
    return 0;
}
