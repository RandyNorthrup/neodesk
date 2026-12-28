#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
static const char*col(HICON h){ static char s[256][24]; static int k; char*o=s[k=(k+1)&255]; ICONINFO i; if(!h||!GetIconInfo(h,&i)) return "none"; BITMAP b; GetObject(i.hbmColor,sizeof b,&b); HDC d=CreateCompatibleDC(0); SelectObject(d,i.hbmColor); COLORREF c=GetPixel(d,b.bmWidth/2,b.bmHeight/2); DeleteDC(d); int r=c&255,g=c>>8&255,bl=c>>16&255; const char*n= r>200&&g<60&&bl<60?"r16":r<60&&g<60&&bl>200?"b32":r<60&&g>200&&bl<60?"g48":r<60&&g>200&&bl>200?"c256":r>200&&g>90&&bl<60?"o20":r>200&&g<60&&bl>200?"m24":"?"; sprintf(o,"%s>%ld",n,b.bmWidth); return o; }
int main(int ac,char**av){ HINSTANCE m=GetModuleHandle(0); LPCSTR r=MAKEINTRESOURCEA(1); int sz=atoi(av[1]),sh=atoi(av[2]),pre=atoi(av[3]); if(pre) LoadImageA(m,r,1,pre,pre,LR_SHARED); HICON h=(HICON)LoadImageA(m,r,1,sz,sz,sh?LR_SHARED:0);
 int T[]={0,16,20,24,32,48,64,256}; for(int f=0;f<2;f++){ printf("load %2d%s, shared copy %2d in memory, %-7s:",sz,sh?" shared":"       ",pre,f?"DEFAULT":""); for(int t=0;t<8;t++) printf(" %8s",col((HICON)CopyImage(h,1,T[t],T[t],LR_COPYFROMRESOURCE|(f?LR_DEFAULTSIZE:0)))); printf("\n"); } return 0; }
