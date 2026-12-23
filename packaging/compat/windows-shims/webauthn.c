/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Clean-room Windows 10/11 WebAuthn (`webauthn.dll`) compatibility shim for NeoDesk OS (`H222`).
 * Prevents load-time `err:module:import_dll Library webauthn.dll not found` crashes in modern
 * Electron, Chromium, and passkey-enabled Windows desktop apps (e.g. Beaver Notes, password
 * managers) while honestly reporting that Windows Hello platform authenticator is unavailable
 * (`NTE_NOT_SUPPORTED` / `FALSE`) so apps fall back cleanly to standard login flows.
 */

#include <windows.h>

#define WEBAUTHN_API_VERSION_CURRENT 7
#ifndef NTE_NOT_SUPPORTED
#define NTE_NOT_SUPPORTED ((HRESULT)0x80090029L)
#endif

__declspec(dllexport) DWORD WINAPI WebAuthNGetApiVersionNumber(void) {
    return WEBAUTHN_API_VERSION_CURRENT;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNIsUserVerifyingPlatformAuthenticatorAvailable(BOOL *pbIsUserVerifyingPlatformAuthenticatorAvailable) {
    if (!pbIsUserVerifyingPlatformAuthenticatorAvailable) {
        return E_INVALIDARG;
    }
    *pbIsUserVerifyingPlatformAuthenticatorAvailable = FALSE;
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNGetCancellationId(GUID *pCancellationId) {
    if (!pCancellationId) {
        return E_INVALIDARG;
    }
    pCancellationId->Data1 = 0x4E445741u;
    pCancellationId->Data2 = 0x0001u;
    pCancellationId->Data3 = 0x4000u;
    for (int i = 0; i < 8; ++i) {
        pCancellationId->Data4[i] = (BYTE)(0x80u + (unsigned)i);
    }
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNCancelCurrentOperation(const GUID *pCancellationId) {
    (void)pCancellationId;
    return S_OK;
}

__declspec(dllexport) PCWSTR WINAPI WebAuthNGetErrorName(HRESULT hr) {
    if (hr == S_OK) return L"Success";
    if (hr == E_INVALIDARG) return L"InvalidStateError";
    return L"NotSupportedError";
}

__declspec(dllexport) HRESULT WINAPI WebAuthNAuthenticatorMakeCredential(
    HWND hWnd, const void *pRpInformation, const void *pUserInformation,
    const void *pPubKeyCredParams, const void *pWebAuthNClientData,
    const void *pWebAuthNMakeCredentialOptions, void **ppWebAuthNCredentialAttestation) {
    (void)hWnd; (void)pRpInformation; (void)pUserInformation;
    (void)pPubKeyCredParams; (void)pWebAuthNClientData; (void)pWebAuthNMakeCredentialOptions;
    if (ppWebAuthNCredentialAttestation) *ppWebAuthNCredentialAttestation = NULL;
    return NTE_NOT_SUPPORTED;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNAuthenticatorGetAssertion(
    HWND hWnd, LPCWSTR pwszRpId, const void *pWebAuthNClientData,
    const void *pWebAuthNGetAssertionOptions, void **ppWebAuthNAssertion) {
    (void)hWnd; (void)pwszRpId; (void)pWebAuthNClientData; (void)pWebAuthNGetAssertionOptions;
    if (ppWebAuthNAssertion) *ppWebAuthNAssertion = NULL;
    return NTE_NOT_SUPPORTED;
}

__declspec(dllexport) void WINAPI WebAuthNFreeCredentialAttestation(void *pWebAuthNCredentialAttestation) {
    (void)pWebAuthNCredentialAttestation;
}

__declspec(dllexport) void WINAPI WebAuthNFreeAssertion(void *pWebAuthNAssertion) {
    (void)pWebAuthNAssertion;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNGetPlatformCredentialList(
    const void *pGetCredentialsOptions, void **ppCredentialDetailsList) {
    (void)pGetCredentialsOptions;
    if (ppCredentialDetailsList) *ppCredentialDetailsList = NULL;
    return NTE_NOT_SUPPORTED;
}

__declspec(dllexport) void WINAPI WebAuthNFreePlatformCredentialList(void *pCredentialDetailsList) {
    (void)pCredentialDetailsList;
}

__declspec(dllexport) HRESULT WINAPI WebAuthNDeletePlatformCredential(DWORD cbCredentialId, const BYTE *pbCredentialId) {
    (void)cbCredentialId; (void)pbCredentialId;
    return NTE_NOT_SUPPORTED;
}

BOOL WINAPI DllMain(HINSTANCE hinst, DWORD reason, LPVOID reserved) {
    (void)hinst; (void)reason; (void)reserved;
    return TRUE;
}
