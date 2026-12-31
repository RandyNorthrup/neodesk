/* dflt.c <out> [scale]: what programs see of two monitors, and what CW_USEDEFAULT gives. Windows are never shown */
#include <windows.h>
#include <stdio.h>
typedef struct { DISPLAYCONFIG_DEVICE_INFO_HEADER h; int min,cur,max; } DG; typedef struct { DISPLAYCONFIG_DEVICE_INFO_HEADER h; int rel; } DS;
static int scale(int rel,int *old)
{
    UINT np=32,nmo=64,i; static DISPLAYCONFIG_PATH_INFO p[32]; static DISPLAYCONFIG_MODE_INFO m[64]; int n=0; if(QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS,&np,p,&nmo,m,NULL)) return -1;
    for(i=0;i<np;i++){ DG g={{-3,sizeof(g),p[i].sourceInfo.adapterId,p[i].sourceInfo.id}}; POINTL o=m[p[i].sourceInfo.modeInfoIdx].sourceMode.position; LONG e=DisplayConfigGetDeviceInfo(&g.h); if(e||(!o.x&&!o.y)) continue; if(old) *old=g.cur; { DS s={{-4,sizeof(s),p[i].sourceInfo.adapterId,p[i].sourceInfo.id},rel}; printf("scale %d -> %d: %ld\n",g.cur,rel,DisplayConfigSetDeviceInfo(&s.h)); } n++; }
    return n;
}
static RECT mr[8]; static int nm;
static BOOL CALLBACK em(HMONITOR m,HDC d,LPRECT r,LPARAM l){ MONITORINFO i={sizeof(i)}; GetMonitorInfoW(m,&i); printf("  monitor %d: %ld,%ld %ldx%ld work %ld,%ld %ldx%ld%s\n",++nm,i.rcMonitor.left,i.rcMonitor.top,i.rcMonitor.right-i.rcMonitor.left,i.rcMonitor.bottom-i.rcMonitor.top,i.rcWork.left,i.rcWork.top,i.rcWork.right-i.rcWork.left,i.rcWork.bottom-i.rcWork.top,(i.dwFlags&1)?" primary":""); mr[nm-1]=i.rcMonitor; return nm<8; }
static void one(const char *t,HWND o,int x,int y,int cx,int cy)
{
    HWND h=CreateWindowExW(WS_EX_NOACTIVATE,L"dflt",L"w",WS_OVERLAPPEDWINDOW,x,y,cx,cy,o,0,0,0); RECT r; GetWindowRect(h,&r);
    printf("  %-34s %ld,%ld %ldx%ld\n",t,r.left,r.top,r.right-r.left,r.bottom-r.top); DestroyWindow(h);
}
#define D CW_USEDEFAULT
static void ctx(const char *n,DPI_AWARENESS_CONTEXT c)
{
    int i; char b[80]; RECT r; printf("== %s\n",n); SetThreadDpiAwarenessContext(c); nm=0; EnumDisplayMonitors(0,0,em,0);
    printf("  virtual screen %d,%d %dx%d, screen %dx%d, full screen client %dx%d, monitors %d\n",GetSystemMetrics(76),GetSystemMetrics(77),GetSystemMetrics(78),GetSystemMetrics(79),GetSystemMetrics(0),GetSystemMetrics(1),GetSystemMetrics(16),GetSystemMetrics(17),GetSystemMetrics(80));
    SystemParametersInfoW(SPI_GETWORKAREA,0,&r,0); printf("  work area %ld,%ld %ldx%ld\n",r.left,r.top,r.right-r.left,r.bottom-r.top);
    for(i=0;i<=nm;i++)
    {
        HWND o=0; if(i){ o=CreateWindowExW(WS_EX_NOACTIVATE,L"dflt",L"o",WS_OVERLAPPEDWINDOW,mr[i-1].left+60,mr[i-1].top+60,400,300,0,0,0,0); sprintf(b,"owner on monitor %d:",i); } else strcpy(b,"no owner:");
        printf(" %s\n",b); one("all default",o,D,0,D,0); one("all default again",o,D,0,D,0); one("place 300,200, size default",o,300,200,D,0); one("place 1900,300, size default",o,1900,300,D,0); one("place default, size 500x400",o,D,0,500,400); one("place 300,200, width 500, height d",o,300,200,500,D); one("place 300,200, width d, height 400",o,300,200,D,400);
        if(o) DestroyWindow(o);
    }
}
int main(int argc,char **argv)
{
    WNDCLASSW wc={0}; int old=0; if(argc>1) freopen(argv[1],"w",stdout); SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); wc.lpfnWndProc=DefWindowProcW; wc.lpszClassName=L"dflt"; RegisterClassW(&wc);
    if(argc>2){ scale(atoi(argv[2]),&old); Sleep(3000); }
    ctx("per monitor v2",DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); ctx("system aware",DPI_AWARENESS_CONTEXT_SYSTEM_AWARE); ctx("unaware",DPI_AWARENESS_CONTEXT_UNAWARE);
    if(argc>2){ SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); scale(old,NULL); }
    printf("END\n"); return 0;
}
