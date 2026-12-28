#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
/* height of a status bar for many fonts, min heights and styles; themed (v6 manifest) and not */
int main(int c,char**v){INITCOMMONCONTROLSEX ic={sizeof ic,ICC_BAR_CLASSES};
 if(c>1){ACTCTXA a={sizeof a};a.lpSource=v[1];HANDLE h=CreateActCtxA(&a);ULONG_PTR k;ActivateActCtx(h,&k);}HMODULE cc=LoadLibraryA("comctl32.dll");((BOOL(WINAPI*)(void*))GetProcAddress(cc,"InitCommonControlsEx"))(&ic);
 HWND p=CreateWindowA("static","",WS_POPUP,0,0,600,400,0,0,0,0);const char*f[]={"Segoe UI","Tahoma","Arial","Courier New","MS Sans Serif"};
 for(int m=0;m<4;m++){int mh[]={-1,0,10,40};HWND s=CreateWindowA("msctls_statusbar32","x",WS_CHILD|(m==3?SBARS_SIZEGRIP:0),0,0,0,0,p,0,0,0);RECT r;GetWindowRect(s,&r);printf("default min=%d h=%ld |",mh[m],r.bottom-r.top);if(mh[m]>=0){SendMessageA(s,SB_SETMINHEIGHT,mh[m],0);SendMessageA(s,WM_SIZE,0,0);GetWindowRect(s,&r);printf(" after min h=%ld",r.bottom-r.top);}printf("\n");
  for(int i=0;i<5;i++)for(int z=6;z<=40;z++){HFONT h=CreateFontA(-z,0,0,0,400,0,0,0,1,0,0,0,0,f[i]);SendMessageA(s,WM_SETFONT,(WPARAM)h,1);SendMessageA(s,WM_SIZE,0,0);GetWindowRect(s,&r);HDC dc=GetDC(0);SelectObject(dc,h);TEXTMETRICA t;GetTextMetricsA(dc,&t);int b[3];SendMessageA(s,SB_GETBORDERS,0,(LPARAM)b);printf("%d|%s|%d|tm %ld %ld %ld|h %ld|borders %d %d %d\n",mh[m],f[i],z,t.tmHeight,t.tmInternalLeading,t.tmExternalLeading,r.bottom-r.top,b[0],b[1],b[2]);ReleaseDC(0,dc);}DestroyWindow(s);}
 printf("CYSIZE %d CYBORDER %d CYEDGE %d\n",GetSystemMetrics(SM_CYSIZE),GetSystemMetrics(SM_CYBORDER),GetSystemMetrics(SM_CYEDGE));}
