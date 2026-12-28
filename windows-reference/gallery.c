#define UNICODE
#define _UNICODE
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <commctrl.h>
#include <commdlg.h>
#include <shlobj.h>
#include <stdio.h>
#pragma comment(linker,"\"/manifestdependency:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\"")
static HFONT f; static HINSTANCE I;
static HWND mk(HWND p,const wchar_t*c,const wchar_t*t,DWORD s,DWORD e,int x,int y,int w,int h){HWND a=CreateWindowExW(e,c,t,WS_CHILD|WS_VISIBLE|s,x,y,w,h,p,0,I,0);SendMessageW(a,WM_SETFONT,(WPARAM)f,1);return a;}
static HMENU menu(void){HMENU m=CreateMenu(),a=CreatePopupMenu(),b=CreatePopupMenu();
 AppendMenuW(a,0,1,L"&New\tCtrl+N");AppendMenuW(a,0,2,L"&Open...\tCtrl+O");AppendMenuW(a,MF_CHECKED,3,L"&Word wrap");AppendMenuW(a,MF_GRAYED,4,L"&Disabled item");AppendMenuW(a,MF_SEPARATOR,0,0);AppendMenuW(b,0,5,L"Sub item");AppendMenuW(a,MF_POPUP,(UINT_PTR)b,L"&Recent files");AppendMenuW(a,0,6,L"E&xit\tAlt+F4");
 AppendMenuW(m,MF_POPUP,(UINT_PTR)a,L"&File");AppendMenuW(m,0,7,L"&Edit");AppendMenuW(m,0,8,L"&View");AppendMenuW(m,MF_GRAYED,9,L"&Help");AppendMenuW(m,0,10,L"\xFF0B");AppendMenuW(m,0,11,L"\x23F7");AppendMenuW(m,0,12,L"\x2715");AppendMenuW(m,0,13,L"\x65E5\x672C");return m;}
static LRESULT CALLBACK P(HWND h,UINT m,WPARAM w,LPARAM l){ if(m==WM_DESTROY){PostQuitMessage(0);return 0;}
 if(m==WM_CREATE){int i;HWND a;
  mk(h,L"BUTTON",L"Group box",BS_GROUPBOX,0,10,34,230,176);
  mk(h,L"BUTTON",L"Checked",BS_AUTOCHECKBOX,0,22,56,100,20);SendDlgItemMessageW(h,0,0,0,0);
  a=mk(h,L"BUTTON",L"Check on",BS_AUTOCHECKBOX,0,22,56,100,20);SendMessageW(a,BM_SETCHECK,1,0);
  mk(h,L"BUTTON",L"Check off",BS_AUTOCHECKBOX,0,126,56,100,20);
  a=mk(h,L"BUTTON",L"Radio on",BS_AUTORADIOBUTTON,0,22,80,100,20);SendMessageW(a,BM_SETCHECK,1,0);
  mk(h,L"BUTTON",L"Radio off",BS_AUTORADIOBUTTON,0,126,80,100,20);
  mk(h,L"BUTTON",L"Disabled",BS_AUTOCHECKBOX|WS_DISABLED,0,22,104,100,20);
  mk(h,L"BUTTON",L"Default",BS_DEFPUSHBUTTON,0,22,134,90,26);mk(h,L"BUTTON",L"Button",0,0,126,134,90,26);
  mk(h,L"BUTTON",L"Disabled",WS_DISABLED,0,22,170,90,26);mk(h,L"BUTTON",L"Split",BS_SPLITBUTTON,0,126,170,90,26);
  mk(h,L"EDIT",L"Text field",WS_BORDER,WS_EX_CLIENTEDGE,250,42,170,23);
  a=mk(h,L"COMBOBOX",0,CBS_DROPDOWNLIST,0,250,72,170,120);SendMessageW(a,CB_ADDSTRING,0,(LPARAM)L"Drop-down list");SendMessageW(a,CB_SETCURSEL,0,0);
  a=mk(h,L"COMBOBOX",L"Editable",CBS_DROPDOWN,0,250,102,170,120);SetWindowTextW(a,L"Editable box");
  a=mk(h,PROGRESS_CLASSW,0,0,0,250,136,170,18);SendMessageW(a,PBM_SETPOS,60,0);
  a=mk(h,TRACKBAR_CLASSW,0,TBS_AUTOTICKS,0,246,160,178,30);SendMessageW(a,TBM_SETPOS,1,40);SendMessageW(a,TBM_SETTICFREQ,10,0);
  a=mk(h,L"LISTBOX",0,WS_VSCROLL|WS_BORDER,0,430,42,150,150);for(i=0;i<20;i++){wchar_t b[32];wsprintfW(b,L"List item %d",i+1);SendMessageW(a,LB_ADDSTRING,0,(LPARAM)b);}SendMessageW(a,LB_SETCURSEL,1,0);
  a=mk(h,WC_LISTVIEWW,0,LVS_REPORT|LVS_SHOWSELALWAYS|WS_BORDER,0,10,220,330,150);SendMessageW(a,LVM_SETEXTENDEDLISTVIEWSTYLE,0,LVS_EX_FULLROWSELECT|LVS_EX_CHECKBOXES);{wchar_t*c[3]={L"Name",L"Type",L"Size"};LVCOLUMNW k={LVCF_TEXT|LVCF_WIDTH};for(i=0;i<3;i++){k.pszText=c[i];k.cx=i?80:140;SendMessageW(a,LVM_INSERTCOLUMNW,i,(LPARAM)&k);}for(i=0;i<9;i++){wchar_t b[32];LVITEMW v={LVIF_TEXT};wsprintfW(b,L"File %d.txt",i+1);v.iItem=i;v.pszText=b;SendMessageW(a,LVM_INSERTITEMW,0,(LPARAM)&v);v.iSubItem=1;v.pszText=L"Text";SendMessageW(a,LVM_SETITEMTEXTW,i,(LPARAM)&v);v.iSubItem=2;v.pszText=L"12 KB";SendMessageW(a,LVM_SETITEMTEXTW,i,(LPARAM)&v);}{LVITEMW s={0};s.stateMask=s.state=LVIS_SELECTED|LVIS_FOCUSED;SendMessageW(a,LVM_SETITEMSTATE,1,(LPARAM)&s);}}
  a=mk(h,WC_TREEVIEWW,0,TVS_HASBUTTONS|TVS_LINESATROOT|TVS_HASLINES|TVS_SHOWSELALWAYS|WS_BORDER,0,350,220,230,150);{TVINSERTSTRUCTW t={0};HTREEITEM r;t.hInsertAfter=TVI_LAST;t.item.mask=TVIF_TEXT;t.item.pszText=L"Computer";r=(HTREEITEM)SendMessageW(a,TVM_INSERTITEMW,0,(LPARAM)&t);t.hParent=r;t.item.pszText=L"Documents";SendMessageW(a,TVM_INSERTITEMW,0,(LPARAM)&t);t.item.pszText=L"Pictures";SendMessageW(a,TVM_SELECTITEM,TVGN_CARET,SendMessageW(a,TVM_INSERTITEMW,0,(LPARAM)&t));SendMessageW(a,TVM_EXPAND,TVE_EXPAND,(LPARAM)r);t.hParent=0;t.item.pszText=L"Network";SendMessageW(a,TVM_INSERTITEMW,0,(LPARAM)&t);}
  a=mk(h,WC_TABCONTROLW,0,0,0,10,380,330,90);{TCITEMW t={TCIF_TEXT};wchar_t*c[3]={L"General",L"Details",L"Advanced"};for(i=0;i<3;i++){t.pszText=c[i];SendMessageW(a,TCM_INSERTITEMW,i,(LPARAM)&t);}}
  a=mk(h,DATETIMEPICK_CLASSW,0,DTS_SHORTDATEFORMAT,0,350,380,110,24);{SYSTEMTIME s={2026,1,0,15,12,0,0,0};SendMessageW(a,DTM_SETSYSTEMTIME,0,(LPARAM)&s);}
  mk(h,L"EDIT",L"5",WS_BORDER|ES_NUMBER,WS_EX_CLIENTEDGE,470,380,90,24);mk(h,UPDOWN_CLASSW,0,UDS_ARROWKEYS,0,560,380,18,24);
  mk(h,L"EDIT",L"Line one\r\nLine two\r\nLine three\r\nLine four",ES_MULTILINE|WS_VSCROLL|WS_HSCROLL|WS_BORDER,0,350,412,230,58);
  a=mk(h,TOOLBARCLASSNAMEW,0,TBSTYLE_FLAT|TBSTYLE_TOOLTIPS|CCS_NODIVIDER,0,0,0,0,0);SendMessageW(a,TB_BUTTONSTRUCTSIZE,sizeof(TBBUTTON),0);{TBADDBITMAP b={HINST_COMMCTRL,IDB_STD_SMALL_COLOR};SendMessageW(a,TB_ADDBITMAP,15,(LPARAM)&b);TBBUTTON t[7]={{STD_FILENEW,1,4,0},{STD_FILEOPEN,2,4,0},{STD_FILESAVE,3,4|1,BTNS_CHECK},{0,0,4,BTNS_SEP},{STD_CUT,4,0,0},{STD_COPY,5,4,0},{STD_FIND,6,4,0}};SendMessageW(a,TB_ADDBUTTONSW,7,(LPARAM)t);SendMessageW(a,TB_AUTOSIZE,0,0);}
  a=mk(h,STATUSCLASSNAMEW,L"Ready",SBARS_SIZEGRIP,0,0,0,0,0);{int w2[3]={300,460,-1};SendMessageW(a,SB_SETPARTS,3,(LPARAM)w2);SendMessageW(a,SB_SETTEXTW,0,(LPARAM)L"Ready");SendMessageW(a,SB_SETTEXTW,1,(LPARAM)L"Ln 1, Col 1");SendMessageW(a,SB_SETTEXTW,2,(LPARAM)L"UTF-8");}
 } return DefWindowProcW(h,m,w,l);}
int WINAPI wWinMain(HINSTANCE i,HINSTANCE q,PWSTR c,int n){I=i;INITCOMMONCONTROLSEX x={sizeof x,0xffff};InitCommonControlsEx(&x);SetProcessDPIAware();
 NONCLIENTMETRICSW m={sizeof m};SystemParametersInfoW(SPI_GETNONCLIENTMETRICS,sizeof m,&m,0);f=CreateFontIndirectW(&m.lfMessageFont);
 if(!wcscmp(c,L"info")){FILE*o=_wfopen(L"C:\\ndinfo.txt",L"w");if(!o)o=_wfopen(L"ndinfo.txt",L"w");LOGFONTW*L[5]={&m.lfCaptionFont,&m.lfSmCaptionFont,&m.lfMenuFont,&m.lfStatusFont,&m.lfMessageFont};int k;for(k=0;k<5;k++)fwprintf(o,L"font%d %ls %d %d\n",k,L[k]->lfFaceName,L[k]->lfHeight,L[k]->lfWeight);fwprintf(o,L"cap %d sm %d menu %d scroll %d pad %d\n",m.iCaptionHeight,m.iSmCaptionHeight,m.iMenuHeight,m.iScrollWidth,m.iPaddedBorderWidth);for(k=0;k<31;k++){COLORREF r=GetSysColor(k);fwprintf(o,L"c%d %d %d %d\n",k,GetRValue(r),GetGValue(r),GetBValue(r));}BOOL b=0;SystemParametersInfoW(SPI_GETKEYBOARDCUES,0,&b,0);UINT ct=0;BOOL cl=0;SystemParametersInfoW(SPI_GETCLEARTYPE,0,&cl,0);SystemParametersInfoW(SPI_GETFONTSMOOTHINGTYPE,0,&ct,0);fwprintf(o,L"cues %d cleartype %d type %d dbu %ld\n",b,cl,ct,GetDialogBaseUnits());fclose(o);return 0;}

 if(!wcscmp(c,L"fonts")){FILE*o=_wfopen(L"ndfonts.txt",L"wb");static const wchar_t*N[]={L"Segoe UI",L"Segoe UI Semibold",L"Segoe UI Light",L"Segoe UI Variable",L"Segoe UI Symbol",L"Segoe UI Emoji",L"Segoe UI Historic",L"Segoe MDL2 Assets",L"Segoe Fluent Icons",L"Segoe Print",L"Segoe Script",L"Tahoma",L"MS Shell Dlg",L"MS Shell Dlg 2",L"Microsoft Sans Serif",L"MS Sans Serif",L"Arial",L"Arial Black",L"Arial Narrow",L"Times New Roman",L"Courier New",L"Verdana",L"Georgia",L"Trebuchet MS",L"Comic Sans MS",L"Impact",L"Calibri",L"Cambria",L"Cambria Math",L"Candara",L"Consolas",L"Constantia",L"Corbel",L"Lucida Console",L"Lucida Sans Unicode",L"Palatino Linotype",L"Franklin Gothic Medium",L"Bahnschrift",L"Cascadia Mono",L"Symbol",L"Webdings",L"Wingdings",L"Marlett",L"MS Gothic",L"MS PGothic",L"Meiryo",L"Yu Gothic UI",L"SimSun",L"Microsoft YaHei UI",L"Microsoft JhengHei UI",L"Malgun Gothic",L"Gulim",L"Nirmala UI",L"Leelawadee UI",L"Aptos"};
  static const wchar_t T[]=L"The quick brown fox jumps over the lazy dog 0123456789";static const wchar_t G[]={0x65E5,0xAC00,0x0939,0x0E17,0x0645,0xFF0B,0x23F7,0x2715,0x2713,0x25BC,0xE700,0xE8BB,0};HDC d=CreateCompatibleDC(0);int k;
  for(k=0;k<sizeof N/sizeof*N;k++){HFONT q=CreateFontW(-100,0,0,0,400,0,0,0,DEFAULT_CHARSET,0,0,0,0,N[k]);SelectObject(d,q);SIZE z;GetTextExtentPoint32W(d,T,lstrlenW(T),&z);TEXTMETRICW t;GetTextMetricsW(d,&t);static char bf[8192];wchar_t*fam=L"?";UINT n2=GetOutlineTextMetricsW(d,sizeof bf,(void*)bf);if(n2)fam=(wchar_t*)(bf+(size_t)((OUTLINETEXTMETRICW*)bf)->otmpFamilyName);WORD g[16];GetGlyphIndicesW(d,G,12,g,1);char u8[256];char nm[256];WideCharToMultiByte(65001,0,fam,-1,u8,256,0,0);WideCharToMultiByte(65001,0,N[k],-1,nm,256,0,0);fprintf(o,"%s|%s|%ld|%ld|%ld|",nm,u8,z.cx,t.tmAscent,t.tmDescent);int j;for(j=0;j<12;j++)fputc(g[j]==0xffff?'0':'1',o);fputc('\n',o);DeleteObject(q);}fclose(o);return 0;}
 if(!wcscmp(c,L"msg")){return MessageBoxW(0,L"Do you want to save changes to Untitled?",L"Gallery",MB_YESNOCANCEL|MB_ICONWARNING);}
 if(!wcscmp(c,L"info1")){return MessageBoxW(0,L"The file was saved.",L"Gallery",MB_OK|MB_ICONINFORMATION);}
 if(!wcscmp(c,L"open")){wchar_t b[260]=L"";OPENFILENAMEW o={sizeof o};o.lpstrFile=b;o.nMaxFile=260;o.lpstrInitialDir=L"C:\\Windows";o.lpstrFilter=L"All files\0*.*\0";o.Flags=OFN_EXPLORER;return GetOpenFileNameW(&o);}
 if(!wcscmp(c,L"font")){LOGFONTW l=m.lfMessageFont;CHOOSEFONTW o={sizeof o};o.lpLogFont=&l;o.Flags=CF_SCREENFONTS|CF_INITTOLOGFONTSTRUCT|CF_EFFECTS;return ChooseFontW(&o);}
 if(!wcscmp(c,L"color")){static COLORREF cc[16];CHOOSECOLORW o={sizeof o};o.lpCustColors=cc;o.Flags=CC_FULLOPEN;return ChooseColorW(&o);}
 if(!wcscmp(c,L"folder")){BROWSEINFOW o={0};o.lpszTitle=L"Choose a folder";o.ulFlags=BIF_NEWDIALOGSTYLE;CoInitialize(0);return SHBrowseForFolderW(&o)!=0;}
 WNDCLASSW w={0};w.lpfnWndProc=P;w.hInstance=i;w.lpszClassName=L"NDGallery";w.hCursor=LoadCursorW(0,IDC_ARROW);w.hIcon=LoadIconW(0,IDI_APPLICATION);w.hbrBackground=(HBRUSH)(COLOR_BTNFACE+1);RegisterClassW(&w);
 HMENU mm=menu();RECT r={0,0,592,500};AdjustWindowRect(&r,WS_OVERLAPPEDWINDOW,1);
 HWND h=CreateWindowW(L"NDGallery",L"Control gallery",WS_OVERLAPPEDWINDOW|WS_VISIBLE,80,80,r.right-r.left,r.bottom-r.top,0,mm,i,0);
 if(!wcscmp(c,L"nc")){FILE*o=_wfopen(L"C:\\ndnc.txt",L"w");if(!o)o=_wfopen(L"ndnc.txt",L"w");RECT w2,cr;POINT z={0,0};MENUBARINFO b={sizeof b};RECT it;GetWindowRect(h,&w2);GetClientRect(h,&cr);ClientToScreen(h,&z);GetMenuBarInfo(h,OBJID_MENU,0,&b);GetMenuItemRect(h,mm,0,&it);fprintf(o,"client_top %ld menubar %ld-%ld item0 %ld-%ld | SM caption %d menu %d menusize %d frame %d dlgframe %d edge %d border %d padded %d\n",z.y-w2.top,b.rcBar.top-w2.top,b.rcBar.bottom-w2.top,it.top-w2.top,it.bottom-w2.top,GetSystemMetrics(SM_CYCAPTION),GetSystemMetrics(SM_CYMENU),GetSystemMetrics(SM_CYMENUSIZE),GetSystemMetrics(SM_CYFRAME),GetSystemMetrics(SM_CYDLGFRAME),GetSystemMetrics(SM_CYEDGE),GetSystemMetrics(SM_CYBORDER),GetSystemMetrics(92));fclose(o);return 0;}
 if(!wcscmp(c,L"menu")){POINT p={20,0};ClientToScreen(h,&p);SetForegroundWindow(h);TrackPopupMenu(GetSubMenu(mm,0),0,p.x,p.y,0,h,0);}
 MSG g;while(GetMessageW(&g,0,0,0)>0){TranslateMessage(&g);DispatchMessageW(&g);}return 0;}
