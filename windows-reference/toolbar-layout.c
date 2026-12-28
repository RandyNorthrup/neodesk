#include <windows.h>
#include <commctrl.h>
#include <uxtheme.h>
#include <stdio.h>
/* where a toolbar puts icon, arrow and text for every button kind and state */
static HWND top;static FILE*f;static const char*TX="HHH";static int only=-1;
static void run(const char*nm,DWORD style,DWORD ex,int text,int bw,int pad,int themed){
 HWND tb=CreateWindowExA(0,"ToolbarWindow32","",WS_CHILD|WS_VISIBLE|CCS_NODIVIDER|CCS_NORESIZE|style,0,0,1400,60,top,0,0,0);if(!themed)SetWindowTheme(tb,L"",L"");
 SendMessage(tb,TB_BUTTONSTRUCTSIZE,sizeof(TBBUTTON),0);if(ex)SendMessage(tb,TB_SETEXTENDEDSTYLE,0,ex);if(pad>=0)SendMessage(tb,TB_SETPADDING,0,MAKELONG(pad,pad));
 HIMAGELIST il=ImageList_Create(bw?bw:16,16,ILC_COLOR32|ILC_MASK,1,0);HDC sd=GetDC(0),dc=CreateCompatibleDC(sd);HBITMAP b=CreateCompatibleBitmap(sd,bw?bw:16,16);HGDIOBJ o=SelectObject(dc,b);RECT r={0,0,bw,16};HBRUSH red=CreateSolidBrush(RGB(255,0,0));FillRect(dc,&r,red);SelectObject(dc,o);ImageList_Add(il,b,0);
 if(bw)SendMessage(tb,TB_SETIMAGELIST,0,(LPARAM)il);
 BYTE sty[]={BTNS_BUTTON,BTNS_BUTTON,BTNS_BUTTON,BTNS_DROPDOWN,BTNS_DROPDOWN,BTNS_DROPDOWN,BTNS_WHOLEDROPDOWN,BTNS_WHOLEDROPDOWN,BTNS_WHOLEDROPDOWN};BYTE st[]={0,TBSTATE_CHECKED,TBSTATE_PRESSED,0,TBSTATE_CHECKED,TBSTATE_PRESSED,0,TBSTATE_CHECKED,TBSTATE_PRESSED};const char*kn[]={"plain","plain chk","plain prs","drop","drop chk","drop prs","whole","whole chk","whole prs"};
 int nb=0;for(int i=0;i<9;i++){if(only>=0&&i/3!=only)continue;TBBUTTON t={0};t.iBitmap=0;t.idCommand=i+1;t.fsState=TBSTATE_ENABLED|st[i];t.fsStyle=sty[i]|(text?BTNS_AUTOSIZE|BTNS_SHOWTEXT:0);t.iString=text?(INT_PTR)TX:0;SendMessageA(tb,TB_ADDBUTTONSA,1,(LPARAM)&t);}
 int W=1400,H=60;BITMAPINFO bi={{sizeof(BITMAPINFOHEADER),W,-H,1,32}};DWORD*p;HBITMAP m=CreateDIBSection(dc,&bi,0,(void**)&p,0,0);SelectObject(dc,m);RECT a={0,0,W,H};FillRect(dc,&a,GetStockObject(WHITE_BRUSH));SendMessage(tb,WM_PRINTCLIENT,(WPARAM)dc,PRF_CLIENT|PRF_ERASEBKGND);GdiFlush();
 fprintf(f,"%s\n",nm);int z=0;for(int i=0;i<9;i++){if(only>=0&&i/3!=only)continue;RECT q;SendMessage(tb,TB_GETITEMRECT,z++,(LPARAM)&q);int x0=999,y0=999,x1=-1,y1=-1,ax0=999,ay0=999,ax1=-1,ay1=-1;for(int y=max(q.top,0);y<min(q.bottom,H);y++)for(int x=q.left;x<q.right&&x<W;x++){DWORD c=p[y*W+x]&0xffffff;if(c==0xff0000){if(x<x0)x0=x;if(x>x1)x1=x;if(y<y0)y0=y;if(y>y1)y1=y;}else if((c&255)<70&&(c>>8&255)<70&&(c>>16)<70){if(x<ax0)ax0=x;if(x>ax1)ax1=x;if(y<ay0)ay0=y;if(y>ay1)ay1=y;}}
 fprintf(f," %-9s %ldx%ld icon %d,%d %dx%d dark %d,%d %dx%d\n",kn[i],q.right-q.left,q.bottom-q.top,x1<0?-1:x0-(int)q.left,y1<0?-1:y0-(int)q.top,x1<0?0:x1-x0+1,y1<0?0:y1-y0+1,ax1<0?-1:ax0-(int)q.left,ay1<0?-1:ay0-(int)q.top,ax1<0?0:ax1-ax0+1,ay1<0?0:ay1-ay0+1);}
 DestroyWindow(tb);}
int main(int c,char**v){f=fopen(c>1?v[1]:"tbi.txt","w");INITCOMMONCONTROLSEX i={sizeof i,ICC_WIN95_CLASSES};InitCommonControlsEx(&i);ACTCTXA ac={sizeof ac};ac.lpSource=c>2?v[2]:"v6.manifest";ULONG_PTR k;HANDLE h=CreateActCtxA(&ac);if(h!=INVALID_HANDLE_VALUE)ActivateActCtx(h,&k);LoadLibraryA("comctl32.dll");
 WNDCLASSA wc={0};wc.lpfnWndProc=DefWindowProcA;wc.lpszClassName="wh";wc.hbrBackground=GetStockObject(WHITE_BRUSH);RegisterClassA(&wc);top=CreateWindowA("wh","",WS_POPUP,0,0,1400,200,0,0,0,0);
 for(int th=1;th>=0;th--)for(int fl=0;fl<2;fl++)for(int bw=16;bw<33;bw+=8){char n[99];sprintf(n,"theme %d flat %d icon %d arrows 1",th,fl,bw);run(n,fl?TBSTYLE_FLAT:0,TBSTYLE_EX_DRAWDDARROWS,0,bw,-1,th);}
 const char*tx[]={"H","HHH","HHHHHHHH"};for(int th=1;th>=0;th--)for(int l=0;l<2;l++)for(only=-1;only<3;only++)for(int k=0;k<3;k++)for(int d=0;d<2;d++){char n[99];TX=tx[k];if(only!=1&&!d)continue;sprintf(n,"theme %d text %s list %d only %d arrows %d",th,TX,l,only,d);run(n,TBSTYLE_FLAT|(l?TBSTYLE_LIST:0),d?TBSTYLE_EX_DRAWDDARROWS:0,1,16,-1,th);}
 for(int th=1;th>=0;th--)for(only=0;only<3;only++){char n[99];sprintf(n,"theme %d no icons list only %d",th,only);TX="HHH";run(n,TBSTYLE_FLAT|TBSTYLE_LIST,TBSTYLE_EX_DRAWDDARROWS,1,0,-1,th);}
 fclose(f);return 0;}
