/* prt.c: print a window with a frame and child windows in four ways. prt.exe <manifest> <out.bmp> */
#include <windows.h>
#include <commctrl.h>
#include <stdio.h>
static LRESULT CALLBACK box(HWND h,UINT m,WPARAM w,LPARAM l){
    if(m==WM_ERASEBKGND){RECT r;GetClientRect(h,&r);r.right+=500;r.bottom+=500;HBRUSH b=CreateSolidBrush(GetWindowLongPtrA(h,GWLP_USERDATA));FillRect((HDC)w,&r,b);DeleteObject(b);return 1;}
    return DefWindowProcA(h,m,w,l);}
int main(int c,char**v){
    ACTCTXA a={sizeof a};a.lpSource=v[1];ULONG_PTR k;ActivateActCtx(CreateActCtxA(&a),&k);
    INITCOMMONCONTROLSEX i={sizeof i,0xffff};InitCommonControlsEx(&i);
    SetThreadDesktop(CreateDesktopA("ndprt",0,0,0,GENERIC_ALL,0));
    WNDCLASSA wc={0,DefWindowProcA,0,0,0,0,LoadCursor(0,IDC_ARROW),(HBRUSH)(COLOR_WINDOW+1),0,"main"};RegisterClassA(&wc);
    wc.lpszClassName="box";wc.lpfnWndProc=box;wc.hbrBackground=0;RegisterClassA(&wc);
    HWND w=CreateWindowA("main","Print test",WS_OVERLAPPEDWINDOW|WS_VISIBLE,0,0,300,200,0,0,0,0);
    HWND b=CreateWindowA("box","",WS_CHILD|WS_VISIBLE|WS_CLIPSIBLINGS,20,20,60,40,w,0,0,0);SetWindowLongPtrA(b,GWLP_USERDATA,RGB(220,60,60));
    HWND b2=CreateWindowA("box","",WS_CHILD|WS_VISIBLE|WS_BORDER|WS_CLIPSIBLINGS,100,20,60,40,w,0,0,0);SetWindowLongPtrA(b2,GWLP_USERDATA,RGB(60,140,60));
    CreateWindowA("Button","OK",WS_CHILD|WS_VISIBLE,180,20,80,28,w,0,0,0);
    CreateWindowExA(WS_EX_CLIENTEDGE,"Edit","Text",WS_CHILD|WS_VISIBLE,20,90,120,24,w,0,0,0);
    MSG q;DWORD t=GetTickCount();while(GetTickCount()-t<500){while(PeekMessageA(&q,0,0,0,1)){TranslateMessage(&q);DispatchMessageA(&q);}Sleep(10);}
    int W=4*310,H=210;BITMAPINFO bi={{sizeof(BITMAPINFOHEADER),W,-H,1,32}};void*px;HDC m=CreateCompatibleDC(0);SelectObject(m,CreateDIBSection(m,&bi,0,&px,0,0));
    RECT all={0,0,W,H};HBRUSH g=CreateSolidBrush(RGB(120,140,200));FillRect(m,&all,g);
    for(int n=0;n<4;n++){HDC d=CreateCompatibleDC(m);HBITMAP o=CreateCompatibleBitmap(m,300,200);SelectObject(d,o);RECT r={0,0,300,200};FillRect(d,&r,g);
        BOOL ok=n<3?PrintWindow(w,d,n):(SendMessageA(w,WM_PRINT,(WPARAM)d,PRF_NONCLIENT|PRF_CLIENT|PRF_CHILDREN|PRF_ERASEBKGND),1);
        printf("%d returned %d\n",n,ok);BitBlt(m,n*310+5,5,300,200,d,0,0,SRCCOPY);DeleteDC(d);DeleteObject(o);}
    GdiFlush();BITMAPFILEHEADER f={0x4d42,54+W*H*4,0,0,54};FILE*o=fopen(v[2],"wb");fwrite(&f,14,1,o);fwrite(&bi,40,1,o);fwrite(px,W*H*4,1,o);fclose(o);return 0;}
