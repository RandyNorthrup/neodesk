#include <windows.h>
#include <stdio.h>
/* width of every printable ASCII character at 100 px, and line heights by em size 1..255 */
int wmain(int c,WCHAR**v){const WCHAR*f[]={L"Consolas",L"Lucida Console",L"Cascadia Mono",L"Arial Black",L"Arial Narrow",L"Georgia",L"Comic Sans MS",L"Verdana",L"Impact",L"Arial",L"Times New Roman",L"Courier New",L"Calibri",L"Cambria",L"Segoe UI",L"Segoe UI Semibold",L"Segoe UI Light",L"Segoe UI Semilight",L"Tahoma",L"Microsoft Sans Serif",L"MS Shell Dlg",L"MS Shell Dlg 2",L"Trebuchet MS",L"Palatino Linotype"};
 HDC dc=CreateCompatibleDC(0);for(int i=0;i<24;i++)for(int s=0;s<4;s++){HFONT x=CreateFontW(-100,0,0,0,s&1?700:400,s>>1,0,0,DEFAULT_CHARSET,0,0,0,0,f[i]);SelectObject(dc,x);WCHAR face[64];GetTextFaceW(dc,64,face);int w[95];GetCharWidth32W(dc,32,126,w);printf("%ls|%d|%ls|W",f[i],s,face);for(int k=0;k<95;k++)printf(" %d",w[k]);
  printf("|H");for(int h=1;h<=255;h++){x=CreateFontW(-h,0,0,0,s&1?700:400,s>>1,0,0,DEFAULT_CHARSET,0,0,0,0,f[i]);DeleteObject(SelectObject(dc,x));TEXTMETRICW t;GetTextMetricsW(dc,&t);printf(" %ld,%ld",t.tmAscent,t.tmDescent);}printf("\n");}}
