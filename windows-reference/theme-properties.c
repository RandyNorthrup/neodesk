#include <windows.h>
#include <uxtheme.h>
#include <vssym32.h>
#include <stdio.h>
/* theme values that a picture does not show: tpr.exe <manifest> <h|s>, part list from parts.txt */
int main(int n,char**v){ACTCTXA a={sizeof a};a.lpSource=v[1];ULONG_PTR k;ActivateActCtx(CreateActCtxA(&a),&k);LoadLibraryA("comctl32.dll");FILE*f=fopen("parts.txt","r");char c[99];int p,s;HDC m=CreateCompatibleDC(0);
while(fscanf(f,"%98s %d %d",c,&p,&s)==3){WCHAR w[99];MultiByteToWideChar(0,0,c,-1,w,99);HTHEME t=OpenThemeData(0,w);if(!t){printf("%s %d %d none\n",c,p,s);continue;}
BOOL b=-1,g=-1,d=-1;int bg=-1,sz=-1,gt=-1,bs=-1;HRESULT h1=GetThemeBool(t,p,s,TMT_TRANSPARENT,&b),h2=GetThemeBool(t,p,s,TMT_GLYPHTRANSPARENT,&g);GetThemeEnumValue(t,p,s,TMT_BGTYPE,&bg);GetThemeEnumValue(t,p,s,TMT_SIZINGTYPE,&sz);GetThemeEnumValue(t,p,s,TMT_GLYPHTYPE,&gt);GetThemeInt(t,p,s,TMT_BORDERSIZE,&bs);
RECT r={0,0,60,40},q={0},e={0};GetThemeBackgroundContentRect(t,m,p,s,&r,&q);GetThemeBackgroundExtent(t,m,p,s,&r,&e);SIZE z={0},zt={0},zm={0};GetThemePartSize(t,m,p,s,&r,TS_DRAW,&z);GetThemePartSize(t,m,p,s,0,TS_TRUE,&zt);GetThemePartSize(t,m,p,s,0,TS_MIN,&zm);
MARGINS M={0},M2={0};GetThemeMargins(t,m,p,s,TMT_CONTENTMARGINS,0,&M);GetThemeMargins(t,m,p,s,TMT_SIZINGMARGINS,0,&M2);LOGFONTW lf={0};HRESULT hf=GetThemeFont(t,m,p,s,TMT_FONT,&lf);
printf("%s %d %d def=%d partial=%d transp=%lx/%d glyph=%lx/%d bgtype=%d sizing=%d glyphtype=%d border=%d content=%ld,%ld,%ld,%ld extent=%ld,%ld,%ld,%ld draw=%ldx%ld true=%ldx%ld min=%ldx%ld cm=%d,%d,%d,%d sm=%d,%d,%d,%d font=%lx/%ld/%ld/%ls\n",c,p,s,IsThemePartDefined(t,p,0),IsThemeBackgroundPartiallyTransparent(t,p,s),h1,b,h2,g,bg,sz,gt,bs,q.left,q.top,q.right,q.bottom,e.left,e.top,e.right,e.bottom,z.cx,z.cy,zt.cx,zt.cy,zm.cx,zm.cy,M.cxLeftWidth,M.cxRightWidth,M.cyTopHeight,M.cyBottomHeight,M2.cxLeftWidth,M2.cxRightWidth,M2.cyTopHeight,M2.cyBottomHeight,hf,lf.lfHeight,lf.lfWeight,lf.lfFaceName);CloseThemeData(t);}return 0;}
