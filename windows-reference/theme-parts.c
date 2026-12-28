#include <windows.h>
#include <uxtheme.h>
#include <vssym32.h>
#include <stdio.h>
/* every class, part and state of the active theme: sizes, margins, colors, and the pixels drawn at two sizes on white and on black */
static const wchar_t*C[]={L"Button",L"ComboBox",L"DatePicker",L"Edit",L"ExplorerBar",L"Header",L"ListBox",L"ListView",L"Explorer::ListView",L"ItemsView::ListView",L"Menu",L"MonthCal",L"Navigation",L"Page",L"Progress",L"Rebar",L"ScrollBar",L"SearchEditBox",L"Spin",L"Status",L"Tab",L"TaskDialog",L"TextStyle",L"Toolbar",L"ToolTip",L"TrackBar",L"TreeView",L"Explorer::TreeView",L"Window",L"DWMWindow",L"Communications::Rebar",L"DragDrop",L"Link",L"AeroWizard",L"ControlPanel",L"Flyout",L"PreviewPane",L"ReadingPane",L"InfoBar",L"BreadcrumbBar",L"AddressBand",L"CommandModule",0};
static FILE*tx,*px;static HDC dc;
static unsigned long draw(HTHEME t,int p,int s,int W,int H,int bl){BITMAPINFO bi={{sizeof(BITMAPINFOHEADER),W,-H,1,32}};DWORD*b;HBITMAP m=CreateDIBSection(dc,&bi,0,(void**)&b,0,0);HGDIOBJ o=SelectObject(dc,m);RECT r={0,0,W,H};FillRect(dc,&r,GetStockObject(bl?BLACK_BRUSH:WHITE_BRUSH));DrawThemeBackground(t,dc,p,s,&r,0);GdiFlush();unsigned long at=ftell(px);for(int i=0;i<W*H;i++){fputc(b[i]>>16,px);fputc(b[i]>>8,px);fputc(b[i],px);}SelectObject(dc,o);DeleteObject(m);return at;}
int main(int c,char**v){tx=fopen(v[1],"w");px=fopen(v[2],"wb");HWND w=CreateWindowA("static","",WS_POPUP,0,0,100,100,0,0,0,0);dc=CreateCompatibleDC(0);
 int ci[]={TMT_TEXTCOLOR,TMT_FILLCOLOR,TMT_BORDERCOLOR,TMT_EDGELIGHTCOLOR,TMT_EDGESHADOWCOLOR,TMT_EDGEFILLCOLOR};int mi[]={TMT_CONTENTMARGINS,TMT_SIZINGMARGINS};
 for(int k=0;C[k];k++){HTHEME t=OpenThemeData(w,C[k]);if(!t){fprintf(tx,"NOCLASS|%ls\n",C[k]);continue;}
  for(int p=0;p<=48;p++){if(p&&!IsThemePartDefined(t,p,0)&&!IsThemePartDefined(t,p,1))continue;for(int s=p?1:0;s<=(p?20:0);s++){
   SIZE z={0},n={0};HRESULT hz=GetThemePartSize(t,dc,p,s,0,TS_TRUE,&z);GetThemePartSize(t,dc,p,s,0,TS_MIN,&n);fprintf(tx,"P|%ls|%d|%d|true %ldx%ld|min %ldx%ld",C[k],p,s,z.cx,z.cy,n.cx,n.cy);
   for(int i=0;i<2;i++){MARGINS m;if(GetThemeMargins(t,dc,p,s,mi[i],0,&m)==S_OK)fprintf(tx,"|m%d %d %d %d %d",i,m.cxLeftWidth,m.cxRightWidth,m.cyTopHeight,m.cyBottomHeight);else fprintf(tx,"|m%d -",i);}
   for(int i=0;i<6;i++){COLORREF q;if(GetThemeColor(t,p,s,ci[i],&q)==S_OK)fprintf(tx,"|c%d %02x%02x%02x",i,GetRValue(q),GetGValue(q),GetBValue(q));else fprintf(tx,"|c%d -",i);}
   LOGFONTW f;if(GetThemeFont(t,dc,p,s,TMT_FONT,&f)==S_OK)fprintf(tx,"|font %ls %ld %ld",f.lfFaceName,f.lfHeight,f.lfWeight);else fprintf(tx,"|font -");
   int W=z.cx,H=z.cy;if(hz||W<1||H<1||W>64||H>64)W=H=0;if(W)fprintf(tx,"|a %d %d %lu %lu",W,H,draw(t,p,s,W,H,0),draw(t,p,s,W,H,1));else fprintf(tx,"|a 0 0 0 0");
   fprintf(tx,"|b 48 26 %lu %lu\n",draw(t,p,s,48,26,0),draw(t,p,s,48,26,1));}}CloseThemeData(t);}
 fclose(tx);fclose(px);}
