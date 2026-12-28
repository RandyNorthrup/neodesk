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
 #define TT(n) {MCGRIDINFO g={sizeof g};g.dwPart=5;g.iCalendar=n;g.dwFlags=2;SendMessageA(h,MCM_FIRST+24,0,(LPARAM)&g);int X=(g.rc.left+g.rc.right)/2,Y=(g.rc.top+g.rc.bottom)/2;printf("\n   title %d:",n);lg=1;SendMessageA(h,WM_LBUTTONDOWN,1,MAKELPARAM(X,Y));SendMessageA(h,WM_LBUTTONUP,0,MAKELPARAM(X,Y));pump(350);lg=0;SV}
 #define CE(n,a,b) {MCGRIDINFO g={sizeof g};g.dwPart=8;g.iCalendar=n;g.iRow=a;g.iCol=b;g.dwFlags=2;SendMessageA(h,MCM_FIRST+24,0,(LPARAM)&g);int X=(g.rc.left+g.rc.right)/2,Y=(g.rc.top+g.rc.bottom)/2;printf("\n   cell %d %d %d:",n,a,b);lg=1;SendMessageA(h,WM_LBUTTONDOWN,1,MAKELPARAM(X,Y));SendMessageA(h,WM_LBUTTONUP,0,MAKELPARAM(X,Y));pump(350);lg=0;SV}
 #define SN(st) h=mk("SysMonthCal32",st,0,10,10,0,0);{RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,r.right,r.bottom,1);}SetFocus(h);printf("single %x",st);
 #define MV {RECT r;SendMessageA(h,MCM_GETMINREQRECT,0,(LPARAM)&r);MoveWindow(h,10,10,r.right*3+40,r.bottom+5,1);printf(" cals %ld",(long)SendMessageA(h,MCM_FIRST+23,0,0));}
 for(int n=0;n<2;n++){
  #define ON if(n)MV
  SN(MCS_NOSELCHANGEONNAV) ON CS(2026,8,10)CS(2027,6,10)CS(2026,8,10)BT(1)BT(1)BT(1)BT(1)BT(1)BT(1)BT(1)BT(1)BT(1)V(1)V(0)BT(1)BT(1)BT(1)BT(1)BT(1)V(2)V(0)BT(1)BT(1)BT(1)BT(1)BT(1)TT(0)V(0)puts("");DestroyWindow(h);
  SN(MCS_NOSELCHANGEONNAV) ON CS(2027,1,10)CS(2026,11,10)CS(2027,1,10)TT(0)V(0)CS(2026,11,10)CS(2027,1,10)TT(1)V(0)CS(2026,11,10)CS(2027,1,10)V(1)V(0)CS(2027,1,10)CS(2026,12,10)TT(1)V(0)CS(2027,1,10)CS(2026,12,10)TT(2)V(0)puts("");DestroyWindow(h);
  SN(MCS_NOSELCHANGEONNAV) ON CS(2026,8,10)V(1)BT(1)BT(1)BT(1)BT(1)BT(1)V(2)V(0)V(1)BT(1)BT(1)BT(1)BT(1)BT(1)TT(0)V(1)V(3)BT(2)BT(2)V(2)V(0)puts("");DestroyWindow(h);
  SN(0) ON CS(2026,8,10)BT(1)BT(1)BT(1)BT(1)BT(1)BT(1)K(VK_UP,1)K(VK_UP,1)K(VK_DOWN,1)K(VK_DOWN,1)puts("");DestroyWindow(h);
 }
 return 0;}
int main(int c,char**v){ACTCTXA a={sizeof a};a.lpSource=v[1];HANDLE k=CreateActCtxA(&a);ULONG_PTR u;ActivateActCtx(k,&u);HMODULE cc=LoadLibraryA("comctl32.dll");mode=*v[2];setvbuf(stdout,0,_IONBF,0);INITCOMMONCONTROLSEX ic={sizeof ic,ICC_DATE_CLASSES|ICC_WIN95_CLASSES|ICC_STANDARD_CLASSES};((BOOL(WINAPI*)(void*))GetProcAddress(cc,"InitCommonControlsEx"))(&ic);HANDLE t=CreateThread(0,0,run,0,0,0);WaitForSingleObject(t,55000);return 0;}
