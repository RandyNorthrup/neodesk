/* fdlg.c <case> <out> [text to type; on Windows the program answers the dialog itself] */
#define COBJMACROS
#include <windows.h>
#include <commdlg.h>
#include <shobjidl.h>
#include <shlobj.h>
#include <stdio.h>
static FILE *out; static HWND owner; static const WCHAR *answer; static int ticks, enabled=-1, typed, tries;
static HWND edit_of(HWND d){ HWND e=GetDlgItem(d,0x47c); if(!e) e=GetDlgItem(d,0x480); if(!e){ e=FindWindowExW(d,0,L"DUIViewWndClassName",0);} return e; }
static BOOL CALLBACK find_edit(HWND h, LPARAM p){ WCHAR c[64]; GetClassNameW(h,c,64); if(!lstrcmpiW(c,L"Edit")&&IsWindowVisible(h)){ *(HWND*)p=h; return FALSE;} return TRUE; }
static BOOL CALLBACK find_1001(HWND h, LPARAM p){ WCHAR c[64]; GetClassNameW(h,c,64); if(!lstrcmpiW(c,L"Edit")&&GetDlgCtrlID(h)==1001){ *(HWND*)p=h; return FALSE;} return TRUE; }
static BOOL CALLBACK each(HWND h, LPARAM p){ WCHAR c[64]; HWND e=0; GetClassNameW(h,c,64); if(lstrcmpW(c,L"#32770")||!IsWindowVisible(h)) return TRUE;
  if(++tries<3) return TRUE;
  { HWND x=GetDlgItem(h,0x47c); if(x) EnumChildWindows(x,find_edit,(LPARAM)&e); if(!e) EnumChildWindows(h,find_1001,(LPARAM)&e); if(!e){ x=GetDlgItem(h,0x480); if(x&&IsWindowVisible(x)) e=x; } if(!e) EnumChildWindows(h,find_edit,(LPARAM)&e); }
  if(!typed){ if(!e) return TRUE; SendMessageW(e,WM_SETTEXT,0,(LPARAM)answer); typed=1; return TRUE; }
  if(typed++<3) return TRUE;
  { HWND b=GetDlgItem(h,IDOK); if(!b||!IsWindowVisible(b)) b=GetDlgItem(h,IDYES); if(b) PostMessageW(b,BM_CLICK,0,0); else PostMessageW(h,WM_COMMAND,IDOK,0); }
  return TRUE; }
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l){ if(m==WM_TIMER){ ticks++; if(enabled<0||ticks==4) enabled=IsWindowEnabled(h); if(answer&&*answer) EnumThreadWindows(GetCurrentThreadId(),each,0); if(ticks>200) ExitProcess(9); return 0;} return DefWindowProcW(h,m,w,l); }
static void show(const char *n, const WCHAR *s, int len){ int i; fprintf(out,"%s ",n); for(i=0;i<len;i++) if(!s[i]) fputc('|',out); else if(s[i]<127) fputc(s[i],out); else fprintf(out,"\\%04x",s[i]); fputc('\n',out); }
static void cwd(void){ WCHAR d[MAX_PATH]; GetCurrentDirectoryW(MAX_PATH,d); show("folder now",d,lstrlenW(d)); }
/* events */
static ULONG WINAPI ref(IFileDialogEvents*t){return 2;}
static HRESULT WINAPI qi(IFileDialogEvents*t,REFIID r,void**p){ if(IsEqualIID(r,&IID_IUnknown)||IsEqualIID(r,&IID_IFileDialogEvents)){*p=t;return S_OK;} *p=0; return E_NOINTERFACE; }
static void item(const char*n,IShellItem*i){ WCHAR*s=0; if(i&&IShellItem_GetDisplayName(i,SIGDN_FILESYSPATH,&s)==S_OK){ show(n,s,lstrlenW(s)); CoTaskMemFree(s);} else fprintf(out,"%s (none)\n",n); }
static HRESULT WINAPI okf(IFileDialogEvents*t,IFileDialog*d){ IShellItem*i=0; HRESULT hr=IFileDialog_GetResult(d,&i); fprintf(out,"OnFileOk GetResult %08lx\n",hr); if(i) item("  result",i); return S_OK; }
static HRESULT WINAPI chg(IFileDialogEvents*t,IFileDialog*d,IShellItem*i){ item("OnFolderChanging",i); return S_OK; }
static HRESULT WINAPI chd(IFileDialogEvents*t,IFileDialog*d){ IShellItem*i=0; IFileDialog_GetFolder(d,&i); item("OnFolderChange",i); return S_OK; }
static HRESULT WINAPI sel(IFileDialogEvents*t,IFileDialog*d){ fprintf(out,"OnSelectionChange\n"); return S_OK; }
static HRESULT WINAPI sha(IFileDialogEvents*t,IFileDialog*d,IShellItem*i,FDE_SHAREVIOLATION_RESPONSE*r){ return E_NOTIMPL; }
static HRESULT WINAPI typ(IFileDialogEvents*t,IFileDialog*d){ UINT i=0; IFileDialog_GetFileTypeIndex(d,&i); fprintf(out,"OnTypeChange %u\n",i); return S_OK; }
static HRESULT WINAPI ovr(IFileDialogEvents*t,IFileDialog*d,IShellItem*i,FDE_OVERWRITE_RESPONSE*r){ item("OnOverwrite",i); return E_NOTIMPL; }
static IFileDialogEventsVtbl vt={qi,ref,ref,okf,chg,chd,sel,sha,typ,ovr}; static IFileDialogEvents ev={&vt};
static WCHAR dir[MAX_PATH];
static void ofn(int save, DWORD flags, const WCHAR *filter, DWORD index, const WCHAR *defext, const WCHAR *start, int cch, int title){
  static WCHAR buf[8192], tit[256]; OPENFILENAMEW o; BOOL r; int n; memset(&o,0,sizeof o); memset(buf,0,sizeof buf); memset(tit,0,sizeof tit); if(start) lstrcpyW(buf,start);
  o.lStructSize=sizeof o; o.hwndOwner=owner; o.lpstrFilter=filter; o.nFilterIndex=index; o.lpstrFile=buf; o.nMaxFile=cch; o.lpstrInitialDir=dir; o.Flags=flags; o.lpstrDefExt=defext; if(title){o.lpstrFileTitle=tit;o.nMaxFileTitle=256;}
  r=save?GetSaveFileNameW(&o):GetOpenFileNameW(&o);
  fprintf(out,"returned %d, error %lx\n",r,CommDlgExtendedError());
  for(n=8191;n>0&&!buf[n];n--); show("file",buf,n+4); fprintf(out,"offset %u extension %u filter %lu flags %08lx\n",o.nFileOffset,o.nFileExtension,o.nFilterIndex,o.Flags); if(title) show("title",tit,lstrlenW(tit)); }
static void ifd(int save, DWORD add, int types, const WCHAR *name, const WCHAR *defext){
  IFileDialog *d; HRESULT hr; DWORD c=0; IShellItem *f=0; static const COMDLG_FILTERSPEC s[]={{L"Text files",L"*.txt"},{L"Pictures",L"*.png;*.jpg"},{L"All files",L"*.*"}};
  hr=CoCreateInstance(save?&CLSID_FileSaveDialog:&CLSID_FileOpenDialog,0,CLSCTX_INPROC_SERVER,&IID_IFileDialog,(void**)&d); if(hr){fprintf(out,"create %08lx\n",hr);return;}
  { DWORD o; IFileDialog_GetOptions(d,&o); fprintf(out,"options at start %08lx\n",o); IFileDialog_SetOptions(d,o|add); }
  if(types) IFileDialog_SetFileTypes(d,3,s); if(name) IFileDialog_SetFileName(d,name); if(defext) IFileDialog_SetDefaultExtension(d,defext);
  if(!SHCreateItemFromParsingName(dir,0,&IID_IShellItem,(void**)&f)) IFileDialog_SetFolder(d,f);
  IFileDialog_Advise(d,&ev,&c); hr=IFileDialog_Show(d,owner); fprintf(out,"Show %08lx\n",hr);
  { UINT i=0; WCHAR *n=0; IFileDialog_GetFileTypeIndex(d,&i); IFileDialog_GetFileName(d,&n); fprintf(out,"type index %u\n",i); if(n) show("name",n,lstrlenW(n)); else fprintf(out,"name (none)\n"); }
  if(add&FOS_ALLOWMULTISELECT){ IFileOpenDialog *o; IShellItemArray *a=0; DWORD n=0,i; IFileDialog_QueryInterface(d,&IID_IFileOpenDialog,(void**)&o); hr=IFileOpenDialog_GetResults(o,&a); fprintf(out,"GetResults %08lx\n",hr); if(a){ IShellItemArray_GetCount(a,&n); for(i=0;i<n;i++){ IShellItem*x; IShellItemArray_GetItemAt(a,i,&x); item("  item",x);} } }
  { IShellItem *r=0; hr=IFileDialog_GetResult(d,&r); fprintf(out,"GetResult %08lx\n",hr); if(r) item("  result",r); r=0; hr=IFileDialog_GetFolder(d,&r); item("folder",r); } }
int wmain(int c, WCHAR **v){ WNDCLASSW w={0}; MSG m; int k=_wtoi(v[1]); static const WCHAR F[]=L"Text files (*.txt)\0*.txt\0Pictures\0*.png;*.jpg\0All files (*.*)\0*.*\0"; WCHAR full[MAX_PATH];
  out=_wfopen(v[2],L"w"); answer=c>3?v[3]:0; GetCurrentDirectoryW(MAX_PATH,dir); lstrcatW(dir,L"\\fdt"); CreateDirectoryW(dir,0);
  { static const WCHAR *n[]={L"one.txt",L"two words.txt",L"three",L"picture.png",L"other.dat"}; int i; for(i=0;i<5;i++){ WCHAR p[MAX_PATH]; HANDLE h; wsprintfW(p,L"%s\\%s",dir,n[i]); h=CreateFileW(p,GENERIC_WRITE,0,0,CREATE_NEW,0,0); if(h!=INVALID_HANDLE_VALUE)CloseHandle(h);} { WCHAR p[MAX_PATH]; wsprintfW(p,L"%s\\inner",dir); CreateDirectoryW(p,0);} }
  CoInitializeEx(0,COINIT_APARTMENTTHREADED); w.lpfnWndProc=proc; w.lpszClassName=L"fdlg"; w.hbrBackground=(HBRUSH)(COLOR_WINDOW+1); w.hCursor=LoadCursorW(0,(LPCWSTR)IDC_ARROW); RegisterClassW(&w);
  owner=CreateWindowW(L"fdlg",L"File dialog test",WS_OVERLAPPEDWINDOW|WS_VISIBLE,60,60,900,600,0,0,0,0); SetTimer(owner,1,400,0); while(PeekMessageW(&m,0,0,0,PM_REMOVE)) DispatchMessageW(&m);
  fprintf(out,"case %d\n",k); 
  switch(k){
  case 1: ofn(0,OFN_EXPLORER|OFN_FILEMUSTEXIST,F,1,0,0,8192,1); break;
  case 2: ofn(0,OFN_EXPLORER|OFN_ALLOWMULTISELECT,F,3,0,0,8192,1); break;
  case 3: ofn(0,OFN_ALLOWMULTISELECT,F,3,0,0,8192,1); break;
  case 4: ofn(1,OFN_EXPLORER|OFN_OVERWRITEPROMPT,F,1,L"txt",0,8192,1); break;
  case 17: ofn(1,OFN_EXPLORER|OFN_OVERWRITEPROMPT,F,1,L"txt",L"draft",8192,1); break;
  case 18: ifd(1,0,1,L"draft",L"txt"); break;
  case 19: ifd(1,FOS_STRICTFILETYPES,1,0,L"txt"); break;
  case 20: ofn(1,OFN_EXPLORER,F,3,L"txt",0,8192,1); break;
  case 5: ofn(0,OFN_EXPLORER,F,1,L"txt",0,8,0); break;
  case 6: ofn(0,OFN_EXPLORER|OFN_NOCHANGEDIR,F,3,L"txt",0,8192,1); break;
  case 7: ofn(1,OFN_EXPLORER,F,2,L"abc",0,8192,1); break;
  case 8: ofn(0,OFN_EXPLORER|OFN_HIDEREADONLY|OFN_NOVALIDATE,F,3,0,0,8192,1); break;
  case 9: ofn(1,OFN_EXPLORER,0,0,L"txt",0,8192,1); break;
  case 10: ofn(0,OFN_EXPLORER|OFN_CREATEPROMPT,F,3,0,0,8192,1); break;
  case 11: ifd(0,0,1,0,0); break;
  case 12: ifd(0,FOS_ALLOWMULTISELECT,1,0,0); break;
  case 13: ifd(0,FOS_PICKFOLDERS,0,0,0); break;
  case 14: ifd(1,0,1,0,L"txt"); break;
  case 15: ifd(1,0,1,L"draft",0); break;
  case 16: ifd(1,0,0,L"draft.txt",0); break; }
  fprintf(out,"owner while open: %s, timer ran %s; now %s, in front %d\n",enabled?"enabled":"disabled",ticks>2?"yes":"no",IsWindowEnabled(owner)?"enabled":"disabled",GetForegroundWindow()==owner); cwd(); (void)full; fclose(out); return 0; }
