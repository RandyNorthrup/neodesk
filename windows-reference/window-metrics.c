#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <stdio.h>
/* NONCLIENTMETRICS: both sizes, A and W, with and without the padded border; SPI_GETBORDER; metrics; AdjustWindowRectEx */
int main(void){
 for(int w=0;w<2;w++) for(int sz=0;sz<4;sz++){ union{NONCLIENTMETRICSW w;NONCLIENTMETRICSA a;char c[1024];} n; memset(&n,0x5a,sizeof n);
  int full=w?sizeof(NONCLIENTMETRICSW):sizeof(NONCLIENTMETRICSA); int cb= sz==0?full: sz==1?full-4: sz==2?full+4: 0; *(UINT*)n.c=cb; SetLastError(0xdead);
  BOOL r=w?SystemParametersInfoW(SPI_GETNONCLIENTMETRICS,cb,&n,0):SystemParametersInfoA(SPI_GETNONCLIENTMETRICS,cb,&n,0); DWORD e=GetLastError();
  int *pad=(int*)(n.c+full-4);
  printf("%c size %s: ret %d err %lu cb %d border %d scrollw %d scrollh %d capw %d caph %d smw %d smh %d menuw %d menuh %d padded %s%d\n",w?'W':'A',sz==0?"full":sz==1?"old":sz==2?"larger":"0",r,r?0:e,*(UINT*)n.c-cb,n.w.iBorderWidth,n.w.iScrollWidth,n.w.iScrollHeight,n.w.iCaptionWidth,n.w.iCaptionHeight,
   w?n.w.iSmCaptionWidth:n.a.iSmCaptionWidth,w?n.w.iSmCaptionHeight:n.a.iSmCaptionHeight,w?n.w.iMenuWidth:n.a.iMenuWidth,w?n.w.iMenuHeight:n.a.iMenuHeight,*pad==0x5a5a5a5a?"untouched ":"",*pad==0x5a5a5a5a?0:*pad); }
 for(int d=96;d<=192;d+=48){ NONCLIENTMETRICSW n; for(int o=0;o<2;o++){ memset(&n,0x5a,sizeof n); n.cbSize=sizeof n-4*o; BOOL r=SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS,n.cbSize,&n,0,d); printf("for dpi %d %s: %d border %d caph %d padded %d\n",d,o?"old":"full",r,n.iBorderWidth,n.iCaptionHeight,n.iPaddedBorderWidth==0x5a5a5a5a?-1:n.iPaddedBorderWidth); }
  printf("  metrics %d: ",d); static const int M[]={SM_CXBORDER,SM_CYBORDER,SM_CXDLGFRAME,SM_CYDLGFRAME,SM_CXFRAME,SM_CYFRAME,SM_CXPADDEDBORDER,SM_CXEDGE,SM_CYEDGE,SM_CYCAPTION,SM_CYSMCAPTION,SM_CXSIZE,SM_CYSIZE,SM_CYMENU,SM_CYMENUSIZE}; for(int i=0;i<15;i++) printf("%d ",GetSystemMetricsForDpi(M[i],d)); puts(""); }
 int b[3]={-1,-1,-1}; BOOL r=SystemParametersInfoW(SPI_GETBORDER,0,b,0); printf("SPI_GETBORDER %d: %d %d %d\n",r,b[0],b[1],b[2]);
 static const DWORD S[]={WS_OVERLAPPEDWINDOW,WS_CAPTION,WS_POPUP|WS_DLGFRAME,WS_BORDER,WS_THICKFRAME,WS_POPUP}; for(int i=0;i<6;i++) for(int x=0;x<4;x++){ static const DWORD X[]={0,WS_EX_CLIENTEDGE,WS_EX_DLGMODALFRAME,WS_EX_TOOLWINDOW}; RECT q={0,0,0,0}; AdjustWindowRectEx(&q,S[i],0,X[x]); printf("adjust %08lx %08lx: %ld %ld %ld %ld\n",S[i],X[x],q.left,q.top,q.right,q.bottom); }
 return 0; }
