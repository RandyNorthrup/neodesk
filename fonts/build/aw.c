#include <windows.h>
#include <stdio.h>
/* design width of every character a font has (U+0020..U+FFFD), at the size of the em square */
int main(void){const WCHAR*f[]={L"Segoe UI",L"Segoe UI Semibold",L"Segoe UI Light",L"Segoe UI Semilight",L"Microsoft Sans Serif",L"Arial",L"Times New Roman",L"Courier New",L"Lucida Console",L"Consolas",L"Arial Black",L"Arial Narrow",L"Georgia",L"Comic Sans MS",L"Cambria",L"Calibri"};HDC dc=CreateCompatibleDC(0);static WCHAR c[65536];static WORD g[65536];int n=0;for(int i=0x20;i<0xfffe;i++)if(i<0xd800||i>0xf8ff)c[n++]=i;
 for(int i=0;i<16;i++)for(int s=0;s<4;s++){SelectObject(dc,CreateFontW(-2048,0,0,0,s&1?700:400,s>>1,0,0,1,0,0,0,0,f[i]));GetGlyphIndicesW(dc,c,n,g,GGI_MARK_NONEXISTING_GLYPHS);printf("%ls|%d|",f[i],s);for(int k=0;k<n;k++)if(g[k]!=0xffff){int w;GetCharWidthI(dc,g[k],1,0,&w);printf("%x:%d ",c[k],w);}printf("\n");}}
