#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <stdio.h>
/* SPI_SETNONCLIENTMETRICS: what each size does to the border and the padded border. Puts the old values back. */
static void show(const char*t){ NONCLIENTMETRICSW n={sizeof n}; SystemParametersInfoW(SPI_GETNONCLIENTMETRICS,sizeof n,&n,0); int b=-1; SystemParametersInfoW(SPI_GETBORDER,0,&b,0); RECT q={0}; AdjustWindowRectEx(&q,WS_OVERLAPPEDWINDOW,0,0);
 printf("%-34s border %d padded %d SPI_GETBORDER %d SM_CXFRAME %d SM_CXPADDEDBORDER %d SM_CXBORDER %d adjust %ld %ld\n",t,n.iBorderWidth,n.iPaddedBorderWidth,b,GetSystemMetrics(SM_CXFRAME),GetSystemMetrics(SM_CXPADDEDBORDER),GetSystemMetrics(SM_CXBORDER),q.left,q.top); }
int main(void){ setvbuf(stdout,0,_IONBF,0); NONCLIENTMETRICSW o={sizeof o},n; SystemParametersInfoW(SPI_GETNONCLIENTMETRICS,sizeof o,&o,0); show("start");
 static const int V[][3]={{0,3,4},{0,3,0},{0,1,9},{0,7,2},{1,3,0},{1,7,0},{1,2,0},{0,0,0},{1,0,0},{1,1,0}};
 for(int i=0;i<10;i++){ n=o; n.cbSize=sizeof n-(V[i][0]?4:0); n.iBorderWidth=V[i][1]; n.iPaddedBorderWidth=V[i][2]; SetLastError(0xdead); BOOL r=SystemParametersInfoW(SPI_SETNONCLIENTMETRICS,n.cbSize,&n,0); char t[64]; sprintf(t,"set %s %d %d: %d",V[i][0]?"old size":"full",V[i][1],V[i][2],r); show(t); }
 for(int v=0;v<6;v+=2){ BOOL r=SystemParametersInfoW(SPI_SETBORDER,v,0,0); char t[64]; sprintf(t,"SPI_SETBORDER %d: %d",v,r); show(t); }
 BOOL r=SystemParametersInfoW(SPI_SETNONCLIENTMETRICS,sizeof o,&o,0); show(r?"put back":"PUT BACK FAILED"); return 0; }
