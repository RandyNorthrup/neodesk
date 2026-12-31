/* arc.c: what sets the archive attribute, and read-only folders. arc.exe <empty folder> [bench] */
#define _WIN32_WINNT 0x0a00
#include <windows.h>
#include <winioctl.h>
#include <shellapi.h>
#include <stdio.h>
static WCHAR root[MAX_PATH]; static WCHAR buf[8][MAX_PATH]; static int bi;
static WCHAR *P(const WCHAR *n){ WCHAR *b=buf[bi++&7]; swprintf(b,MAX_PATH,L"%s\\%s",root,n); return b; }
static void mk(const WCHAR *n,DWORD attr){ DWORD w; HANDLE h; SetFileAttributesW(P(n),FILE_ATTRIBUTE_NORMAL); h=CreateFileW(P(n),GENERIC_WRITE,7,0,CREATE_ALWAYS,0,0); WriteFile(h,"hello world",11,&w,0); CloseHandle(h); if(attr) SetFileAttributesW(P(n),attr); Sleep(20); }
static void at(const char *what,const WCHAR *n,BOOL ret){ DWORD e=GetLastError(),a=GetFileAttributesW(P(n)); if(a!=INVALID_FILE_ATTRIBUTES) a&=~FILE_ATTRIBUTE_NOT_CONTENT_INDEXED; printf("%-62s %-9s %#lx\n",what,ret?"ok":"",a); if(!ret) printf("    error %lu\n",e); }
static HANDLE op(const WCHAR *n,DWORD acc,DWORD disp,DWORD fl){ return CreateFileW(P(n),acc,7,0,disp,fl,0); }
#define N FILE_ATTRIBUTE_NORMAL
#define RO FILE_ATTRIBUTE_READONLY
static DWORD run(const WCHAR *c){ STARTUPINFOW si={sizeof(si)}; PROCESS_INFORMATION pi; WCHAR b[900]; DWORD x=999; lstrcpyW(b,c); if(!CreateProcessW(0,b,0,0,0,CREATE_NO_WINDOW,0,root,&si,&pi)) return 998; WaitForSingleObject(pi.hProcess,60000); GetExitCodeProcess(pi.hProcess,&x); CloseHandle(pi.hProcess); CloseHandle(pi.hThread); return x; }
static double now(void){ LARGE_INTEGER f,c; QueryPerformanceFrequency(&f); QueryPerformanceCounter(&c); return (double)c.QuadPart/f.QuadPart; }
static void bench(void)
{
    static char b[65536]; int i,k,n; HANDLE h; DWORD w; double t; WCHAR m[60]; WIN32_FIND_DATAW fd;
    for(k=0;k<3;k++){ static const int sz[]={16,512,4096}; static const int cn[]={300000,200000,100000}; h=op(L"big",GENERIC_WRITE,CREATE_ALWAYS,0); t=now(); for(i=0;i<cn[k];i++) WriteFile(h,b,sz[k],&w,0); t=now()-t; CloseHandle(h); printf("write %5d bytes x %d: %.2f us each\n",sz[k],cn[k],t*1e6/cn[k]); }
    h=op(L"big",GENERIC_WRITE,OPEN_EXISTING,0); t=now(); for(i=0;i<100000;i++){ SetFilePointer(h,(i*7919%20000)*4096,0,0); WriteFile(h,b,4096,&w,0); } t=now()-t; CloseHandle(h); printf("overwrite 4096 at random places: %.2f us each\n",t*1e6/100000);
    CreateDirectoryW(P(L"many"),0); t=now(); for(i=0;i<10000;i++){ swprintf(m,60,L"many\\f%d.txt",i); h=op(m,GENERIC_WRITE,CREATE_NEW,0); WriteFile(h,b,100,&w,0); CloseHandle(h);} t=now()-t; printf("make and write 10000 files: %.1f us each\n",t*1e6/10000);
    for(k=0;k<3;k++){ t=now(); n=0; h=FindFirstFileW(P(L"many\\*"),&fd); do n++; while(FindNextFileW(h,&fd)); FindClose(h); t=now()-t; printf("list %d files: %.2f us each\n",n,t*1e6/n); }
    t=now(); for(i=0;i<100000;i++) GetFileAttributesW(P(L"many\\f77.txt")); t=now()-t; printf("GetFileAttributes: %.2f us\n",t*1e6/100000);
    t=now(); for(i=0;i<10000;i++){ swprintf(m,60,L"many\\f%d.txt",i); DeleteFileW(P(m)); } t=now()-t; printf("delete: %.1f us each\n",t*1e6/10000); RemoveDirectoryW(P(L"many")); DeleteFileW(P(L"big"));
}
int main(int argc,char **argv)
{
    HANDLE h,m; DWORD w; BOOL r; FILETIME ft={0,0x01d98000}; char *p; WCHAR c[900]; FILE_BASIC_INFO bi2; LARGE_INTEGER sz; FILE_ZERO_DATA_INFORMATION z; SHFILEOPSTRUCTW fo={0}; char x[4];
    MultiByteToWideChar(CP_ACP,0,argv[1],-1,root,MAX_PATH); setvbuf(stdout,0,_IONBF,0); CreateDirectoryW(root,0); if(argc>2){ bench(); return 0; }
    mk(L"a",0); at("new file",L"a",1); mk(L"a",N); at("NORMAL set",L"a",1);
    r=MoveFileW(P(L"a"),P(L"b")); at("renamed",L"b",r);
    mk(L"a",N); r=MoveFileExW(P(L"a"),P(L"b"),MOVEFILE_REPLACE_EXISTING); at("moved over a file",L"b",r);
    CreateDirectoryW(P(L"d"),0); mk(L"a",N); r=MoveFileW(P(L"a"),P(L"d\\a")); at("moved to a folder",L"d\\a",r); DeleteFileW(P(L"d\\a"));
    mk(L"a",N); r=MoveFileW(P(L"a"),P(L"A")); at("renamed to another case",L"A",r);
    mk(L"a",N); DeleteFileW(P(L"l")); r=CreateHardLinkW(P(L"l"),P(L"a"),0); at("hard link made: file",L"a",r); at("  link",L"l",1); mk(L"a",N); r=DeleteFileW(P(L"l")); at("other link deleted",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); CloseHandle(h); at("opened for writing",L"a",1);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); r=WriteFile(h,"",0,&w,0); CloseHandle(h); at("0 bytes written",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); r=WriteFile(h,"hello",5,&w,0); at("same bytes written, still open",L"a",r); CloseHandle(h); at("  closed",L"a",1);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); SetFilePointer(h,11,0,0); r=SetEndOfFile(h); CloseHandle(h); at("SetEndOfFile, same size",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); SetFilePointer(h,5000,0,0); r=SetEndOfFile(h); CloseHandle(h); at("SetEndOfFile, larger",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); sz.QuadPart=100000; r=SetFileInformationByHandle(h,FileAllocationInfo,&sz,sizeof(sz)); at("FileAllocationInfo",L"a",r); CloseHandle(h);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,TRUNCATE_EXISTING,0); CloseHandle(h); at("TRUNCATE_EXISTING",L"a",1);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,CREATE_ALWAYS,FILE_ATTRIBUTE_NORMAL); CloseHandle(h); at("CREATE_ALWAYS",L"a",1);
    mk(L"a",N); h=op(L"a",GENERIC_READ|GENERIC_WRITE,OPEN_EXISTING,0); m=CreateFileMappingW(h,0,PAGE_READWRITE,0,0,0); p=MapViewOfFile(m,FILE_MAP_WRITE,0,0,0); if(p){ p[0]='J'; FlushViewOfFile(p,0); UnmapViewOfFile(p);} CloseHandle(m); CloseHandle(h); Sleep(1500); at("written through a mapping",L"a",!!p);
    mk(L"a",N); h=op(L"a:s",GENERIC_WRITE,CREATE_ALWAYS,0); r=h!=INVALID_HANDLE_VALUE; if(r){ WriteFile(h,"x",1,&w,0); CloseHandle(h);} at("stream written",L"a",r);
    mk(L"a",N); h=op(L"a",FILE_WRITE_ATTRIBUTES,OPEN_EXISTING,0); r=SetFileTime(h,0,0,&ft); CloseHandle(h); at("write time set",L"a",r);
    mk(L"a",N); h=op(L"a",FILE_WRITE_ATTRIBUTES,OPEN_EXISTING,0); r=SetFileTime(h,&ft,&ft,0); CloseHandle(h); at("other times set",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); WriteFile(h,"q",1,&w,0); r=SetFileTime(h,0,0,&ft); CloseHandle(h); at("written, then time set",L"a",r);
    mk(L"a",0); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); GetFileInformationByHandleEx(h,FileBasicInfo,&bi2,sizeof(bi2)); bi2.FileAttributes=N; r=SetFileInformationByHandle(h,FileBasicInfo,&bi2,sizeof(bi2)); at("NORMAL and times by handle",L"a",r); WriteFile(h,"q",1,&w,0); at("  then written",L"a",1); CloseHandle(h);
    mk(L"a",0); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); WriteFile(h,"q",1,&w,0); memset(&bi2,0,sizeof(bi2)); bi2.FileAttributes=N; r=SetFileInformationByHandle(h,FileBasicInfo,&bi2,sizeof(bi2)); CloseHandle(h); at("written, NORMAL set, closed",L"a",r);
    mk(L"a",N); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); r=DeviceIoControl(h,FSCTL_SET_SPARSE,0,0,0,0,&w,0); at("made sparse",L"a",r); z.FileOffset.QuadPart=0; z.BeyondFinalZero.QuadPart=4; r=DeviceIoControl(h,FSCTL_SET_ZERO_DATA,&z,sizeof(z),0,0,&w,0); CloseHandle(h); at("zeroed",L"a",r); DeleteFileW(P(L"a"));
    mk(L"a",N); mk(L"b",N); r=CopyFileW(P(L"a"),P(L"b"),FALSE); at("copied over a file without it",L"b",r); DeleteFileW(P(L"b")); r=CopyFileW(P(L"a"),P(L"b"),FALSE); at("copied to a new file",L"b",r); mk(L"a",RO); SetFileAttributesW(P(L"b"),N); DeleteFileW(P(L"b")); r=CopyFileW(P(L"a"),P(L"b"),FALSE); at("read-only file copied",L"b",r);
    mk(L"a",N); mk(L"b",N); r=ReplaceFileW(P(L"a"),P(L"b"),0,0,0,0); at("ReplaceFile, both without it",L"a",r);
    mk(L"a",N); GetTempFileNameW(root,L"x",0,c); at("GetTempFileName",wcsrchr(c,'\\')+1,1); DeleteFileW(c);
    mk(L"a",N); r=run(L"cmd /c type a > nul")==0; at("read by cmd",L"a",r); mk(L"a",N); r=run(L"cmd /c echo x>> a")==0; at("written by another program",L"a",r); mk(L"a",0); r=run(L"attrib -a a")==0; at("attrib -a",L"a",r); mk(L"a",0); DeleteFileW(P(L"b")); r=run(L"xcopy /m /y /i /q a d2\\")==0; at("xcopy /m: source",L"a",r); at("  copy",L"d2\\a",1); DeleteFileW(P(L"d2\\a")); RemoveDirectoryW(P(L"d2"));
    mk(L"a",FILE_ATTRIBUTE_HIDDEN); at("HIDDEN set",L"a",1); h=op(L"a",GENERIC_WRITE,OPEN_EXISTING,0); WriteFile(h,"q",1,&w,0); CloseHandle(h); at("  written",L"a",1); mk(L"a",RO); at("READONLY set",L"a",1); SetFileAttributesW(P(L"a"),0); at("0 set",L"a",1);
    /* folders */
    r=SetFileAttributesW(P(L"d"),RO); at("folder READONLY",L"d",r); r=SetFileAttributesW(P(L"d"),RO|FILE_ATTRIBUTE_HIDDEN|FILE_ATTRIBUTE_SYSTEM|FILE_ATTRIBUTE_ARCHIVE); at("folder RHSA",L"d",r); mk(L"d\\x",0); at("  file made in it",L"d",1); DeleteFileW(P(L"d\\x")); r=SetFileAttributesW(P(L"d"),RO);
    r=MoveFileW(P(L"d"),P(L"e")); at("  renamed",L"e",r); r=CreateDirectoryExW(P(L"e"),P(L"d"),0); at("  as a template",L"d",r); SetFileAttributesW(P(L"d"),N); RemoveDirectoryW(P(L"d")); r=RemoveDirectoryW(P(L"e")); at("  RemoveDirectory",L"e",r);
    r=run(L"cmd /c rmdir e")==0; at("  rmdir",L"e",r); r=run(L"cmd /c rmdir /s /q e")==0; at("  rmdir /s /q",L"e",r); CreateDirectoryW(P(L"e"),0); mk(L"e\\x",0); SetFileAttributesW(P(L"e"),RO); r=run(L"xcopy /e /i /q /y e f")==0; at("xcopy /e of a read-only folder",L"f",r); run(L"cmd /c rmdir /s /q f"); r=run(L"xcopy /e /i /q /y /k e f")==0; at("xcopy /e /k",L"f",r); run(L"cmd /c rmdir /s /q f"); run(L"robocopy e f /e"); at("robocopy /e",L"f",1); run(L"cmd /c rmdir /s /q f");
    run(L"robocopy e f /e"); mk(L"f\\y",0); CreateDirectoryW(P(L"f\\sub"),0); mk(L"f\\sub\\z",0); SetFileAttributesW(P(L"f\\sub"),RO); r=run(L"robocopy e f /mir")<8; at("robocopy /mir, extra read-only folder",L"f\\sub",r); run(L"cmd /c rmdir /s /q f");
    r=run(L"powershell -noprofile -command \"Remove-Item -Recurse e -ErrorAction Stop\"")==0; at("Remove-Item -Recurse",L"e",r); r=run(L"powershell -noprofile -command \"Remove-Item -Recurse -Force e -ErrorAction Stop\"")==0; at("Remove-Item -Recurse -Force",L"e",r); run(L"cmd /c rmdir /s /q e");
    CreateDirectoryW(P(L"e"),0); mk(L"e\\x",0); SetFileAttributesW(P(L"e"),RO); memset(c,0,sizeof(c)); lstrcpyW(c,P(L"e")); fo.wFunc=FO_COPY; fo.pFrom=c; { static WCHAR to[MAX_PATH+2]; lstrcpyW(to,P(L"g")); fo.pTo=to; fo.fFlags=FOF_NOCONFIRMATION|FOF_SILENT|FOF_NOERRORUI|FOF_NOCONFIRMMKDIR; r=!SHFileOperationW(&fo); at("shell copy of a read-only folder",L"g",r); memset(c,0,sizeof(c)); lstrcpyW(c,P(L"g")); fo.wFunc=FO_DELETE; fo.pTo=0; r=!SHFileOperationW(&fo); at("  shell delete",L"g",r); memset(c,0,sizeof(c)); lstrcpyW(c,P(L"e")); r=!SHFileOperationW(&fo); at("  shell delete",L"e",r); }
    run(L"cmd /c del /f /q a b A & rmdir /s /q d e f g"); (void)x; return 0;
}
