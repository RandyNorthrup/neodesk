#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
/* sizes and positions inside calendars and date pickers for many fonts: mcm.exe <manifest> */
typedef struct{UINT cbSize;DWORD dwPart,dwFlags;int iCalendar,iRow,iCol;BOOL bSelected;SYSTEMTIME a,b;RECT rc;PWSTR s;size_t n;}GI;
typedef struct{DWORD cbSize;RECT rcCheck;DWORD stateCheck;RECT rcButton;DWORD stateButton;HWND e,u,d;}DI;
int main(int c,char**v){ACTCTXA a={sizeof a};a.lpSource=v[1];HANDLE k=CreateActCtxA(&a);ULONG_PTR u;ActivateActCtx(k,&u);HMODULE cc=LoadLibraryA("comctl32.dll");
 INITCOMMONCONTROLSEX ic={sizeof ic,ICC_DATE_CLASSES|ICC_WIN95_CLASSES};((BOOL(WINAPI*)(void*))GetProcAddress(cc,"InitCommonControlsEx"))(&ic);
 HWND p=CreateWindowA("static","",WS_POPUP,0,0,900,700,0,0,0,0);const char*fn[]={"Segoe UI","Tahoma","Arial"};int zs[]={-9,-11,-12,-13,-15,-16,-20,-24,-32};SYSTEMTIME t={2026,12,0,15,14,5,9,0};
 for(int f=0;f<3;f++)for(int z=0;z<9;z++){HFONT h=CreateFontA(zs[z],0,0,0,400,0,0,0,1,0,0,5,0,fn[f]);HDC d=GetDC(0);SelectObject(d,h);TEXTMETRICA m;GetTextMetricsA(d,&m);SIZE s0,s1;GetTextExtentPoint32A(d,"0",1,&s0);GetTextExtentPoint32A(d,"00",2,&s1);int dw=0;for(int i=0;i<7;i++){char q[9];const char*n[]={"Sun","Mon","Tue","Wed","Thu","Fri","Sat"};SIZE x;GetTextExtentPoint32A(d,n[i],3,&x);if(x.cx>dw)dw=x.cx;}
  printf("F %s %d h=%ld int=%ld ext=%ld ave=%ld max=%ld 00=%ld day=%d\n",fn[f],zs[z],m.tmHeight,m.tmInternalLeading,m.tmExternalLeading,m.tmAveCharWidth,m.tmMaxCharWidth,s1.cx,dw);
  for(int w=0;w<3;w++){DWORD st[]={0,MCS_WEEKNUMBERS,MCS_NOTODAY};HWND q=CreateWindowA("SysMonthCal32","",WS_CHILD|st[w],0,0,900,700,p,0,0,0);SendMessageA(q,WM_SETFONT,(WPARAM)h,0);SendMessageA(q,MCM_SETCURSEL,0,(LPARAM)&t);RECT r;SendMessageA(q,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(q,0,0,r.right,r.bottom,0);printf(" M%d %ld %ld tw=%ld",w,r.right,r.bottom,(long)SendMessageA(q,MCM_GETMAXTODAYWIDTH,0,0));
   int parts[][3]={{0,0,0},{1,0,0},{2,0,0},{3,0,0},{4,0,0},{5,0,0},{6,0,0},{7,0,0},{8,0,0},{8,0,6},{8,1,0},{8,5,6},{8,-1,0},{8,0,-1}};for(int i=0;i<14;i++){GI g={sizeof g};g.dwPart=parts[i][0];g.dwFlags=2;g.iRow=parts[i][1];g.iCol=parts[i][2];SetLastError(0);if(SendMessageA(q,0x1018,0,(LPARAM)&g))printf(" %d/%d/%d:%ld,%ld,%ld,%ld",parts[i][0],parts[i][1],parts[i][2],g.rc.left,g.rc.top,g.rc.right,g.rc.bottom);}puts("");DestroyWindow(q);}
  for(int w=0;w<4;w++){DWORD st[]={0,DTS_SHOWNONE,DTS_TIMEFORMAT,DTS_LONGDATEFORMAT};HWND q=CreateWindowA("SysDateTimePick32","",WS_CHILD|WS_TABSTOP|st[w],0,0,300,s0.cy+9,p,0,0,0);SendMessageA(q,WM_SETFONT,(WPARAM)h,0);SendMessageA(q,DTM_SETSYSTEMTIME,0,(LPARAM)&t);SIZE i={0};SendMessageA(q,DTM_GETIDEALSIZE,0,(LPARAM)&i);DI n={sizeof n};SendMessageA(q,DTM_GETDATETIMEPICKERINFO,0,(LPARAM)&n);
   printf(" D%d %ld %ld win=300x%ld check %ld,%ld,%ld,%ld button %ld,%ld,%ld,%ld\n",w,i.cx,i.cy,s0.cy+9,n.rcCheck.left,n.rcCheck.top,n.rcCheck.right,n.rcCheck.bottom,n.rcButton.left,n.rcButton.top,n.rcButton.right,n.rcButton.bottom);DestroyWindow(q);}}
 return 0;}
