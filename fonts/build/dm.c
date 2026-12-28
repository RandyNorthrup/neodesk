#include <windows.h>
#include <stdio.h>
/* design metrics of the fonts, asked from GDI at the size of the em square */
int main(void){const WCHAR*f[]={L"Segoe UI",L"Segoe UI Semibold",L"Segoe UI Light",L"Segoe UI Semilight",L"Microsoft Sans Serif",L"Arial",L"Times New Roman",L"Courier New",L"Lucida Console",L"Consolas",L"Arial Black",L"Arial Narrow",L"Georgia",L"Comic Sans MS"};HDC dc=CreateCompatibleDC(0);
 for(int i=0;i<14;i++)for(int s=0;s<4;s++){BYTE b[2048];OUTLINETEXTMETRICW*o=(void*)b;HFONT h=CreateFontW(-100,0,0,0,s&1?700:400,s>>1,0,0,1,0,0,0,0,f[i]);SelectObject(dc,h);GetOutlineTextMetricsW(dc,sizeof b,o);int em=o->otmEMSquare;h=CreateFontW(-em,0,0,0,s&1?700:400,s>>1,0,0,1,0,0,0,0,f[i]);SelectObject(dc,h);GetOutlineTextMetricsW(dc,sizeof b,o);int w[95];GetCharWidth32W(dc,32,126,w);
 printf("%ls|%d|%d|%d %d %d|%ld %ld|%d %d|%u %d",f[i],s,em,o->otmAscent,o->otmDescent,o->otmLineGap,o->otmTextMetrics.tmAscent,o->otmTextMetrics.tmDescent,o->otmMacAscent,o->otmMacDescent,o->otmsUnderscoreSize,o->otmsUnderscorePosition);printf("|");for(int k=0;k<95;k++)printf("%d ",w[k]);printf("\n");}}
