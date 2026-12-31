/* monc.c <out> [<primary scale> <second scale>]...: monitors and window places seen from every DPI awareness. Windows are never shown */
#include <windows.h>
#include <shellscalingapi.h>
#include <stdio.h>
typedef struct { DISPLAYCONFIG_DEVICE_INFO_HEADER h; int min,cur,max; } DG; typedef struct { DISPLAYCONFIG_DEVICE_INFO_HEADER h; int rel; } DS;
static HRESULT (WINAPI *gdm)(HMONITOR,int,UINT*,UINT*);
static void scale(int *rel,int *old)
{
    UINT np=32,nmo=64,i; static DISPLAYCONFIG_PATH_INFO p[32]; static DISPLAYCONFIG_MODE_INFO m[64]; if(QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS,&np,p,&nmo,m,NULL)) return;
    for(i=0;i<np;i++){ DG g={{-3,sizeof(g),p[i].sourceInfo.adapterId,p[i].sourceInfo.id}}; POINTL o=m[p[i].sourceInfo.modeInfoIdx].sourceMode.position; int k=(o.x||o.y); LONG e=DisplayConfigGetDeviceInfo(&g.h); if(e) continue; if(old) old[k]=g.cur; if(g.cur==rel[k]) continue; { DS s={{-4,sizeof(s),p[i].sourceInfo.adapterId,p[i].sourceInfo.id},rel[k]}; printf("scale of %d: %d -> %d: %ld\n",k,g.cur,rel[k],DisplayConfigSetDeviceInfo(&s.h)); } }
}
static HMONITOR mon[8]; static RECT mr[8]; static int nm; static int quiet;
static BOOL CALLBACK em(HMONITOR m,HDC d,LPRECT r,LPARAM l){ MONITORINFO i={sizeof(i)}; UINT x=0,y; GetMonitorInfoW(m,&i); gdm(m,0,&x,&y); mon[nm]=m; mr[nm++]=i.rcMonitor; if(!quiet) printf("  monitor %s: %ld,%ld %ldx%ld dpi %u\n",(i.dwFlags&1)?"primary":"second ",i.rcMonitor.left,i.rcMonitor.top,i.rcMonitor.right-i.rcMonitor.left,i.rcMonitor.bottom-i.rcMonitor.top,x); return nm<8; }
static void run(void)
{
    static const DPI_AWARENESS_CONTEXT c[]={DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,DPI_AWARENESS_CONTEXT_UNAWARE}; static const char *n[]={"per monitor","system aware","unaware"};
    HWND w[8]; int i,j,k,nw=0; char what[8][60]; RECT r; POINT p;
    SetThreadDpiAwarenessContext(c[0]); nm=0; quiet=1; EnumDisplayMonitors(0,0,em,0); quiet=0;
    for(i=0;i<nm;i++) for(j=0;j<2;j++){ int d=j?700:100; w[nw]=CreateWindowExW(WS_EX_NOACTIVATE,L"monc",L"w",WS_POPUP,mr[i].left+d,mr[i].top+d/2,300,240,0,0,0,0); sprintf(what[nw],"%ld,%ld 300x240",mr[i].left+d,mr[i].top+d/2); nw++; }
    for(k=0;k<3;k++)
    {
        SetThreadDpiAwarenessContext(c[k]); printf(" %s, system dpi %u\n",n[k],GetDpiForSystem()); nm=0; EnumDisplayMonitors(0,0,em,0);
        printf("  virtual screen %d,%d %dx%d screen %dx%d\n",GetSystemMetrics(76),GetSystemMetrics(77),GetSystemMetrics(78),GetSystemMetrics(79),GetSystemMetrics(0),GetSystemMetrics(1));
        for(i=0;i<nw;i++){ HMONITOR m=MonitorFromWindow(w[i],MONITOR_DEFAULTTONULL); GetWindowRect(w[i],&r); p.x=r.left+5; p.y=r.top+5; printf("  window at %s: %ld,%ld %ldx%ld, its monitor %d, of its corner %d\n",what[i],r.left,r.top,r.right-r.left,r.bottom-r.top,m==mon[0]?1:m==mon[1]?2:0,MonitorFromPoint(p,MONITOR_DEFAULTTONULL)==mon[0]?1:MonitorFromPoint(p,MONITOR_DEFAULTTONULL)==mon[1]?2:0); }
        if(k) for(i=0;i<nm;i++){ HWND h=CreateWindowExW(WS_EX_NOACTIVATE,L"monc",L"w",WS_POPUP,mr[i].left+40,mr[i].top+30,200,100,0,0,0,0); GetWindowRect(h,&r); printf("  made at %ld,%ld 200x100: %ld,%ld %ldx%ld",mr[i].left+40,mr[i].top+30,r.left,r.top,r.right-r.left,r.bottom-r.top); SetThreadDpiAwarenessContext(c[0]); GetWindowRect(h,&r); printf(", per monitor %ld,%ld %ldx%ld\n",r.left,r.top,r.right-r.left,r.bottom-r.top); SetThreadDpiAwarenessContext(c[k]); DestroyWindow(h); }
    }
    for(i=0;i<nw;i++) DestroyWindow(w[i]);
}
int main(int argc,char **argv)
{
    WNDCLASSW wc={0}; int i,old[2]={0},no[2]; if(argc>1) freopen(argv[1],"w",stdout); gdm=(void*)GetProcAddress(LoadLibraryA("shcore"),"GetDpiForMonitor"); SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); wc.lpfnWndProc=DefWindowProcW; wc.lpszClassName=L"monc"; RegisterClassW(&wc);
    if(argc<4) run();
    for(i=2;i+1<argc;i+=2){ int rel[2]={atoi(argv[i]),atoi(argv[i+1])}; printf("== scale steps %d and %d\n",rel[0],rel[1]); scale(rel,i==2?old:no); fflush(stdout); Sleep(3500); run(); fflush(stdout); }
    if(argc>=4) scale(old,NULL);
    printf("END\n"); return 0;
}
