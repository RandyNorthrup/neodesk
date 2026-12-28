#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
/* behavior of calendars and date pickers: mcx.exe <manifest> <mode h|s> */
typedef struct{DWORD cbSize;RECT rcCheck;DWORD stateCheck;RECT rcButton;DWORD stateButton;HWND e,u,d;}DI;
static HWND w;static HFONT f;static SYSTEMTIME T={2026,12,0,15,14,5,9,0};static char mode;static int lg;
static LRESULT CALLBACK P(HWND h,UINT m,WPARAM a,LPARAM b){if(m==WM_NOTIFY&&lg){NMHDR*n=(void*)b;int c=(int)n->code;printf(" N%d",c);if(c==-750){DWORD*q=(DWORD*)(n+1);printf("(old %lu new %lu)",q[0],q[1]);}if(c==-749||c==-746){SYSTEMTIME*s=(SYSTEMTIME*)(n+1);printf("(%d-%d-%d)",s->wYear,s->wMonth,s->wDay);}if(c==-747){NMDAYSTATE*d=(void*)b;printf("(%d from %d-%d-%d)",d->cDayState,d->stStart.wYear,d->stStart.wMonth,d->stStart.wDay);}}return DefWindowProcA(h,m,a,b);}
static void pump(int ms){DWORD t=GetTickCount();MSG m;do{while(PeekMessageA(&m,0,0,0,1)){TranslateMessage(&m);DispatchMessageA(&m);}Sleep(3);}while(GetTickCount()-t<ms);}
static HWND mk(const char*c,DWORD s,DWORD x,int a,int b,int d,int e){HWND h=CreateWindowExA(x,c,"",WS_CHILD|WS_VISIBLE|WS_TABSTOP|s,a,b,d,e,w,0,0,0);SendMessageA(h,WM_SETFONT,(WPARAM)f,1);return h;}
static void clk(HWND h,int x,int y){printf(" click %d,%d:",x,y);lg=1;SendMessageA(h,WM_LBUTTONDOWN,1,MAKELPARAM(x,y));SendMessageA(h,WM_LBUTTONUP,0,MAKELPARAM(x,y));pump(450);lg=0;SYSTEMTIME s={0};SendMessageA(h,MCM_GETCURSEL,0,(LPARAM)&s);SYSTEMTIME r[2]={0};SendMessageA(h,MCM_GETMONTHRANGE,0,(LPARAM)r);printf(" -> view %ld sel %d-%d-%d shows %d-%d-%d..%d-%d-%d\n",(long)SendMessageA(h,MCM_FIRST+22,0,0),s.wYear,s.wMonth,s.wDay,r[0].wYear,r[0].wMonth,r[0].wDay,r[1].wYear,r[1].wMonth,r[1].wDay);}
static HWND cal(DWORD st,int W,int H){HWND h=mk("SysMonthCal32",st,0,10,10,W,H);RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,W>r.right?W:r.right,H>r.bottom?H:r.bottom,1);SendMessageA(h,MCM_SETCURSEL,0,(LPARAM)&T);pump(30);return h;}
static void hits(HWND h,const char*n){RECT r;GetClientRect(h,&r);MCHITTESTINFO o={0};int run=0;for(int y=1;y<r.bottom;y+=4){char last[200]="";printf("H %s %d:",n,y);for(int x=1;x<r.right;x++){MCHITTESTINFO i={0};i.cbSize=sizeof i;i.pt.x=x;i.pt.y=y;long v=SendMessageA(h,MCM_HITTEST,0,(LPARAM)&i);char q[200];sprintf(q,"%lx[%d-%d-%d r%d c%d o%d %ld,%ld,%ld,%ld]",v,i.st.wYear,i.st.wMonth,i.st.wDay,i.iRow,i.iCol,i.iOffset,i.rc.left,i.rc.top,i.rc.right,i.rc.bottom);if(strcmp(q,last)){printf(" %d=%s",x,q);strcpy(last,q);}}puts("");}}
static DWORD WINAPI run(void*arg){if(mode=='h')SetThreadDesktop(CreateDesktopA("ndtest",0,0,0,GENERIC_ALL,0));WNDCLASSA q={0};q.lpfnWndProc=P;q.lpszClassName="mcx";q.hbrBackground=(HBRUSH)(COLOR_BTNFACE+1);RegisterClassA(&q);w=CreateWindowExA(0,"mcx","behavior",WS_POPUP|WS_VISIBLE,0,0,900,700,0,0,0,0);f=CreateFontA(-12,0,0,0,400,0,0,0,1,0,0,5,0,"Segoe UI");pump(mode=='h'?100:1000);
 HWND h;RECT r;

#define SV printf(" sel ");{SYSTEMTIME z[2]={0};SendMessageA(h,MCM_GETSELRANGE,0,(LPARAM)z);SYSTEMTIME r2[2]={0};SendMessageA(h,MCM_GETMONTHRANGE,0,(LPARAM)r2);printf("%d-%d-%d..%d-%d-%d view %ld shows %d-%d-%d",z[0].wYear,z[0].wMonth,z[0].wDay,z[1].wYear,z[1].wMonth,z[1].wDay,(long)SendMessageA(h,MCM_FIRST+22,0,0),r2[0].wYear,r2[0].wMonth,r2[0].wDay);}
#define K(v,m) {BYTE ks[256]={0};if(m&1)ks[VK_CONTROL]=0x80;if(m&2)ks[VK_SHIFT]=0x80;SetKeyboardState(ks);printf("\n   key %d%s%s:",v,m&1?" ctrl":"",m&2?" shift":"");lg=1;SendMessageA(h,WM_KEYDOWN,v,1);SendMessageA(h,WM_KEYUP,v,0xc0000001);lg=0;memset(ks,0,256);SetKeyboardState(ks);SV}
#define V(v) {printf("\n   setview %d:",v);lg=1;SendMessageA(h,MCM_FIRST+32,0,v);lg=0;SV}
#define CL(x,y) {printf("\n   click %d,%d:",x,y);lg=1;SendMessageA(h,WM_LBUTTONDOWN,1,MAKELPARAM(x,y));SendMessageA(h,WM_LBUTTONUP,0,MAKELPARAM(x,y));pump(350);lg=0;SV}
 #define NEW(m,st) h=cal(MCS_MULTISELECT|st,0,0);SetFocus(h);SendMessageA(h,MCM_SETMAXSELCOUNT,m,0);printf("max %d style %x",m,st);SV
 #define M(msg,k,x,y) {printf("\n   %s %d %d,%d:",#msg,k,x,y);lg=1;SendMessageA(h,msg,k,MAKELPARAM(x,y));lg=0;SV}
 #define SR(a,b,c,d,e,f) {SYSTEMTIME q[2]={T,T};q[0].wYear=a;q[0].wMonth=b;q[0].wDay=c;q[1].wYear=d;q[1].wMonth=e;q[1].wDay=f;printf("\n   selrange %d-%d-%d..%d-%d-%d = %ld",a,b,c,d,e,f,(long)SendMessageA(h,MCM_SETSELRANGE,0,(LPARAM)q));SV}
 #define BT(p) {RECT q;MCGRIDINFO g={sizeof g};g.dwPart=p;g.dwFlags=2;SendMessageA(h,MCM_FIRST+24,0,(LPARAM)&g);printf("\n   button %d:",p);lg=1;SendMessageA(h,WM_LBUTTONDOWN,1,MAKELPARAM(g.rc.left+4,g.rc.top+4));SendMessageA(h,WM_LBUTTONUP,0,MAKELPARAM(g.rc.left+4,g.rc.top+4));pump(350);lg=0;SV}
 #define GR {SYSTEMTIME z[2]={0};SendMessageA(h,MCM_GETMONTHRANGE,1,(LPARAM)z);printf("\n   daystate range %d-%d-%d..%d-%d-%d",z[0].wYear,z[0].wMonth,z[0].wDay,z[1].wYear,z[1].wMonth,z[1].wDay);for(int e=0;e<2;e++){MCGRIDINFO g={sizeof g};g.dwPart=8;g.dwFlags=1;g.iRow=e?5:0;g.iCol=e?6:0;SendMessageA(h,MCM_FIRST+24,0,(LPARAM)&g);printf(" cell %d-%d-%d",g.stStart.wYear,g.stStart.wMonth,g.stStart.wDay);}}
 #define CS(a,b,c) {SYSTEMTIME q=T;q.wYear=a;q.wMonth=b;q.wDay=c;printf("\n   cursel %d-%d-%d = %ld",a,b,c,(long)SendMessageA(h,MCM_SETCURSEL,0,(LPARAM)&q));SV}
 for(int two=0;two<2;two++){
  #define MV if(two){RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,r.right*2+20,r.bottom+5,1);printf(" cals %ld",(long)SendMessageA(h,MCM_FIRST+23,0,0));}
  NEW(40,0) MV SR(2026,12,30,2027,1,2)SR(2027,1,5,2027,1,6)SR(2026,12,30,2027,1,2)SR(2027,3,5,2027,3,6)SR(2026,12,30,2027,1,2)SR(2026,8,5,2026,8,6)SR(2026,12,30,2027,1,2)SR(2027,1,29,2027,2,2)SR(2026,10,29,2026,11,2)SR(2026,9,1,2026,10,5)puts("");DestroyWindow(h);
  NEW(40,0) MV SR(2026,11,28,2026,11,28)GR K(VK_RIGHT,2)K(VK_DOWN,2)K(VK_DOWN,2)K(VK_LEFT,2)K(VK_UP,2)K(VK_UP,2)K(VK_LEFT,0)GR K(VK_HOME,1)GR K(VK_END,1)GR K(VK_END,1)GR K(VK_HOME,1)GR puts("");DestroyWindow(h);
  h=mk("SysMonthCal32",0,0,10,10,0,0);{RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,r.right,r.bottom,1);}SetFocus(h);printf("single");MV CS(2026,11,28)GR K(VK_END,1)GR K(VK_END,1)GR K(VK_HOME,1)GR CS(2026,2,10)GR K(VK_END,1)CS(2026,2,10)K(VK_HOME,1)CS(2026,6,10)V(1)BT(2)BT(1)BT(1)V(0)CS(2026,6,10)V(2)BT(2)BT(1)BT(1)V(0)CS(2026,6,10)V(3)BT(2)BT(1)BT(1)V(0)puts("");DestroyWindow(h);
  NEW(7,0) MV SR(2026,6,10,2026,6,12)BT(2)BT(1)BT(1)SR(2026,6,10,2026,6,12)V(1)BT(2)BT(2)BT(1)BT(1)BT(1)V(0)SR(2026,6,10,2026,6,12)V(2)BT(2)BT(1)BT(1)V(0)SR(2026,6,10,2026,6,12)V(3)BT(2)BT(1)BT(1)V(0)puts("");DestroyWindow(h);
  NEW(7,0) MV SR(2026,6,10,2026,6,10)K(VK_RIGHT,2)V(1)BT(2)BT(1)BT(1)V(0)V(2)BT(2)BT(1)BT(1)V(3)BT(2)BT(1)puts("");DestroyWindow(h);
  h=mk("SysMonthCal32",MCS_DAYSTATE,0,10,10,0,0);{RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,r.right,r.bottom,1);}SetFocus(h);printf("daystate");MV
  #define CSL(a,b,c) lg=1;CS(a,b,c)lg=0;
  CSL(2026,6,10)CSL(2026,6,12)CSL(2026,7,12)CSL(2026,9,12)CSL(2026,3,12)K(VK_NEXT,0)K(VK_PRIOR,0)K(VK_UP,0)K(VK_UP,0)K(VK_DOWN,0)V(1)K(VK_RIGHT,0)V(0)BT(1)BT(2)puts("");DestroyWindow(h);
  NEW(40,MCS_DAYSTATE) MV lg=1;SR(2026,6,10,2026,6,12)lg=1;SR(2026,6,10,2026,8,12)lg=1;SR(2026,6,30,2026,7,2)lg=1;SR(2026,8,30,2026,9,2)lg=0;K(VK_NEXT,2)K(VK_PRIOR,2)K(VK_PRIOR,2)puts("");DestroyWindow(h);
  NEW(7,0) printf(" first anchor"); MV SR(2026,6,10,2026,6,10)K(VK_RIGHT,2)BT(2)BT(1)BT(1)K(VK_RIGHT,2)BT(1)puts("");DestroyWindow(h);
  NEW(40,0) MV SR(2026,6,20,2026,7,5)BT(2)BT(1)BT(1)BT(1)puts("");DestroyWindow(h);
 }
 return 0;}
int main(int c,char**v){ACTCTXA a={sizeof a};a.lpSource=v[1];HANDLE k=CreateActCtxA(&a);ULONG_PTR u;ActivateActCtx(k,&u);HMODULE cc=LoadLibraryA("comctl32.dll");mode=*v[2];setvbuf(stdout,0,_IONBF,0);INITCOMMONCONTROLSEX ic={sizeof ic,ICC_DATE_CLASSES|ICC_WIN95_CLASSES|ICC_STANDARD_CLASSES};((BOOL(WINAPI*)(void*))GetProcAddress(cc,"InitCommonControlsEx"))(&ic);HANDLE t=CreateThread(0,0,run,0,0,0);WaitForSingleObject(t,55000);return 0;}
