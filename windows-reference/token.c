#include <windows.h>
#include <shlobj.h>
#include <stdio.h>
int main(int c, char **v)
{
    HANDLE t; DWORD n; TOKEN_ELEVATION e = {9}; TOKEN_ELEVATION_TYPE et = 9; BYTE b[256]; DWORD rid = 0; BOOL mem = 9;
    SID_IDENTIFIER_AUTHORITY a = SECURITY_NT_AUTHORITY; PSID s;
    FILE *f = c > 1 ? fopen( v[1], "w" ) : stdout;
    OpenProcessToken( GetCurrentProcess(), TOKEN_QUERY, &t );
    GetTokenInformation( t, TokenElevation, &e, sizeof(e), &n );
    GetTokenInformation( t, TokenElevationType, &et, sizeof(et), &n );
    if (GetTokenInformation( t, TokenIntegrityLevel, b, sizeof(b), &n )) rid = *GetSidSubAuthority( ((TOKEN_MANDATORY_LABEL *)b)->Label.Sid, 0 );
    AllocateAndInitializeSid( &a, 2, SECURITY_BUILTIN_DOMAIN_RID, DOMAIN_ALIAS_RID_ADMINS, 0,0,0,0,0,0, &s );
    CheckTokenMembership( NULL, s, &mem );
    fprintf( f, "TokenIsElevated=%lu ElevationType=%d Integrity=%#lx IsUserAnAdmin=%d AdminsMember=%d\n", e.TokenIsElevated, et, rid, IsUserAnAdmin(), mem );
    fclose( f ); return 0;
}
