import glob
exec(open('mktheme.py').read())
E=lambda c: tuple(int(c[i:i+2],16) for i in(0,2,4))+(255,)
# ---- boxes, no glyph
for c,ps in {'Button':[1,4,6],'ComboBox':[4,5],'Edit':[1,3,5,6,7,8,9],'Header':[1],'ListView':[1,6,7],'Explorer::ListView':[1,6],'Explorer::TreeView':[1],'TreeView':[1],
 'Menu':[7,8,9,10,12,13,14,15],'Progress':[1,2,3,4,5,6,11,12],'ScrollBar':[4,5,6,7],'Status':[1],'Tab':[1,2,3,4,5,6,7,8,9,10,11],
 'TaskDialog':[1,8,15,17],'Toolbar':[1,2,3,5,6],'ToolTip':[1,3],'TrackBar':[1,2,3,6]}.items():
    for p in ps:
        if (c,p,1) in D: box(c,p)
# ---- boxes with a glyph in the middle
for c,ps in {'ComboBox':[1,6,7],'Spin':[1,2,3,4],'Toolbar':[4],'ScrollBar':[1]}.items():
    for p in ps: box(c,p,mask=True)
for _s in('combobox_dropdownbutton_glyph','combobox_dropdownbutton_right_glyph','combobox_dropdownbutton_left_glyph'): NEWSIZE[_s]=[(a,w,2*w) for a,w,h in sizes(_s,4)]
CH=[6.0,6.625,3.5,3.25,.75]
cc=lambda: cov_crop(('ComboBox',6,1),11,7)
for p,st in((1,'combobox_dropdownbutton_glyph'),(6,'combobox_dropdownbutton_right_glyph'),(7,'combobox_dropdownbutton_left_glyph')):
    # tip and center of the arrow measured per part
    i=rgba(D[('ComboBox',p,1)]['bw'],D[('ComboBox',p,1)]['bb'])[6:20,16:32]; bg=i[0,0]; 
    cv=GF.cov(i) if bg[3]==0 else GF.cov(i,bg[:3],(62,62,62)); r=GF.fit('chev',[7.5,9,3.5,3.25,.75],cv); print(st,r)
    q=[r[0][0]+16-19,r[0][1]+6-3]+r[0][2:]; glyph('ComboBox',p,st,'chev',q,10,20,10)
# scroll bar arrows, measured at the size of a real scroll bar
A={}
def arrow(s,kind,fg):
    i=rgba(D[('ScrollBar',1,s)]['aw'],D[('ScrollBar',1,s)]['ab']).copy(); i[0]=i[8,2]; i[:,0]=i[8,2] if tuple(i[8,2])!=(0,0,0,0) else i[2,2]; i[0]=[240,240,240,255]; i[:,0]=[240,240,240,255]
    cv=GF.cov(i,(240,)*3,(fg,)*3); best=None
    for r0 in(0,.6,1.2):
        for h0 in(3,4,5):
            c0=dict(u=[8.5,10.5,2.6,h0,r0],d=[8.5,6.5,2.6,-h0,r0],l=[10.5,8.5,2.6,-h0,r0],r=[6.5,8.5,2.6,h0,r0])[kind]; r=GF.fit('tri' if kind in 'ud' else 'trir',c0,cv,step=.4); best=min(best or r,r,key=lambda x:x[1])
    print('arrow',s,best); return ('tri' if kind in 'ud' else 'trir',best[0])
for d,s0 in(('u',1),('d',5),('l',9),('r',13)):
    for k,fg in((1,102),(2,102),(3,164)): A[s0+k]=arrow(s0+k,d,fg)
    A[s0]=None
for d,s in(('u',17),('d',18),('l',19),('r',20)): A[s]=arrow(s,d,133)
glyph('ScrollBar',1,'scrollbar_arrow_glyphs',None,A,17,17,13,natural=True)
# spin buttons
for p,st,k,q,w,h in((1,'spin_glyph_up','tri',[3.5,5.5,2.125,2.375,.5],7,6),(2,'spin_glyph_down','tri',[3.5,2,3.04,-3.73,0],7,6),(3,'spin_glyph_right','trir',[2,3.5,3.04,3.73,0],6,7),(4,'spin_glyph_left','trir',[6,3.5,3.04,-3.73,0],6,7)):
    # positions were measured in a centered 7x8 or 8x8 crop
    cw,ch=(7,8) if p<3 else (8,8); q=[q[0]+(48-cw)//2-(48-w)//2,q[1]+(26-ch)//2-(26-h)//2]+q[2:]; glyph('Spin',p,st,k,q,w,h,w)

# scroll bar handles: a rounded bar on the track
def handle(p,name,W,H,vert):
    n=nstates('ScrollBar',p); body=''
    for s in range(1,n+1):
        i=rgba(D[('ScrollBar',p,s)]['aw'],D[('ScrollBar',p,s)]['ab']); 
        if not vert: i=i.transpose(1,0,2)
        h,w=i.shape[:2]; trk=i[h//2,1]; edge=i[h//2,0]; row=[tuple(x)!=tuple(trk) for x in i[h//2,1:]]; o=[]
        o.append(('line',[0,0,w,h],trk)); o.append(('line',[0,0,1,h],edge))
        if any(row):
            x0=1+row.index(True); x1=1+max(k for k,v in enumerate(row) if v)+1; c=i[h//2,(x0+x1)//2]; best=None
            for r in np.arange(0,(x1-x0)/2+.01,.25):
                cv=rrect_cov(w,h,x0,0,w-x1,0,[r]*4)[...,None]; im=trk[:3]*(1-cv)+c[:3]*cv; e=np.abs(im[:,1:]-i[:,1:,:3]).sum(); best=min(best or (e,r),(e,r))
            o.append(('rr',[x0,0,w-x1,0,best[1]],c))
        for k,q,c in o:
            if vert: 
                body+=f' <path d="{rr(W,H,q[:4],[q[4]]*4,(s-1)*H)}" {col(c)}/>\n' if k=='rr' else shp('line',[q[0],q[1]+(s-1)*H,q[2],q[3]+(s-1)*H],c)
            else:
                body+=f' <path d="{rr(W,H,[q[1],q[0],q[3],q[2]],[q[4]]*4,(s-1)*H)}" {col(c)}/>\n' if k=='rr' else shp('line',[q[1],q[0]+(s-1)*H,q[3],q[2]+(s-1)*H],c)
    save(name,W,H*n,body); sec=secname('ScrollBar',p); setvals(sec,dict(BgType='ImageFile',SizingType='Stretch',ImageLayout='Vertical',ImageCount=n,**margins('ScrollBar',p),ImageFile=f'blue_{name}.bmp'),drop=('bordersize','minsize'))
handle(3,'scrollbar_thumb_vertical',17,11,True); handle(2,'scrollbar_thumb_horizontal',20,17,False)
# round and square choice buttons
def nat(c,p,s): return rgba(D[(c,p,s)]['aw'],D[(c,p,s)]['ab'])
def many(cls,part,stem,base,draw):
    n=nstates(cls,part)
    for nm,w,h in sizes(stem,n):
        sc=w/base; save(f'{stem}_{nm}',w,h*n,''.join(''.join(shp(k,q,c,sc,w/2,(s-1)*h+h/2,base/2,D[(cls,part,s)]['aw'].shape[0]/2) for k,q,c in draw(s)) for s in range(1,n+1)))
def radio(s):
    i=nat('Button',2,s); ring=i[6,0]; ring=(*ring[:3],255); fill=i[6,2]; mid=i[6,6]; o=[('circ',[6.5,6.5,6.5],ring),('circ',[6.5,6.5,5.5],fill)]
    if s>=5 or tuple(mid[:3])!=tuple(fill[:3]):
        cv=GF.cov(i,fill[:3],(255,)*3); cv[:3]=cv[10:]=0; cv[:,:3]=cv[:,10:]=0; r=GF.fit('circ',[6.5,6.5,2.2],cv)[0]; o.append(('circ',r,(255,255,255,255)))
    return o
many('Button',2,'radiobutton',13,radio)
MK={2:('tick',[3.625,7.0,5.562,8.75,9.438,4.875,.75]),3:('line',[3.875,6.25,9.125,7]),4:('tick',[3.625,7.0,5.562,8.75,9.438,4.875,.75]),5:('cross',[4.062,4.062,8.875,8.875,.625])}
def rbox(q,c): return ('rrb',q,c)
_shp=shp
def shp(kind,p,c,sc=1,ox=0,oy=0,cx=0,cy=0):
    if kind!='rrb': return _shp(kind,p,c,sc,ox,oy,cx,cy)
    x,y,w,h,r=p; return f' <rect x="{fnum((x-cx)*sc+ox)}" y="{fnum((y-cy)*sc+oy)}" width="{fnum(w*sc)}" height="{fnum(h*sc)}" rx="{fnum(r*sc)}" {col(c)}/>\n'
def check(s):
    i=nat('Button',3,s); g=(s-1)//4+1; ring=(*i[6,0][:3],255); fill=(*i[2,6][:3],255); o=[('rrb',[0,0,13,13,3],ring),('rrb',[1,1,11,11,2],fill)]
    if g>1:
        k,q=MK[g]; gx,gy=GF.grid(13,13); cv=GF.shape(k,q,13,13,gx,gy); m=cv>.35; a=cv[...,None]; f=((i[...,:3]-np.array(fill[:3])*(1-a))[m]*cv[m][:,None]).sum(0)/(cv[m]**2).sum(); o.append((k,q,tuple(int(v) for v in f.round().clip(0,255))+(255,)))
    return o
many('Button',3,'checkbox',13,check)
# arrows and signs without a background
def sign(cls,part,stem,base,sh):
    n=nstates(cls,part)
    def dr(s):
        k=sh.get(s) if isinstance(sh,dict) else sh
        if k is None: return []
        i=nat(cls,part,s); H,W=i.shape[:2]; gx,gy=GF.grid(W,H); cv=GF.shape(k[0],k[1],W,H,gx,gy) if k[0]!='poly' else GF.poly(gx,gy,k[1]).reshape(H,GF.Q,W,GF.Q).mean((1,3)); c=lsq(cls,part,s,cv,0,0,True); return [(k[0],k[1],c)] if c else []
    many(cls,part,stem,base,dr)
stair=lambda x,y,w,n: ('poly',[(x,y)]+[(x+w,y)]+[q for j in range(n) for q in ((x+w-j,y+j+1),(x+w-j-1,y+j+1))][:-1]+[q for j in range(n-1,-1,-1) for q in ((x+j,y+j+1),(x+j,y+j))][:-1])
sign('Toolbar',7,'toolbar_dropdown_button_glyph',7,stair(0,2,7,4))
setvals('Toolbar.DropDownButtonGlyph',dict(SizingType='TrueSize',TrueSizeScalingType='Dpi'))
sign('Header',4,'header_sort_arrow',13,{1:('chev',[6.5,.75,3.25,-3.25,.75]),2:('chev',[6.5,4.375,3.375,3.5,.5])})
sign('Menu',11,'menu_popup_check',16,{1:('tick',[4.188,8.375,6.75,11,11.75,5.875,.875]),2:('tick',[4.188,8.375,6.75,11,11.75,5.875,.875]),3:('circ',[8.012,8.012,1.812]),4:('circ',[8.012,8.012,1.812])})
sign('Menu',17,'menu_system_close',11,('cross',[1,1.5,8,8.5,1.075]))
sign('Explorer::TreeView',2,'explorer_treeview_glyph',16,{1:('chevr',[9.5,8.5,3.562,3.562,1.5]),2:('chev',[7.5,9.4,3.6,3.6,1.7])}); sign('Explorer::TreeView',4,'explorer_treeview_hot_glyph',16,{1:('chevr',[9.5,8.5,3.562,3.562,1.5]),2:('chev',[7.5,9.4,3.6,3.6,1.7])})
for p,st,P in((4,'trackbar_thumb_down',[(0,0),(11,0),(11,14),(5.5,19.5),(0,14)]),(5,'trackbar_thumb_up',[(0,19),(11,19),(11,5),(5.5,-.5),(0,5)]),(7,'trackbar_thumb_left',[(19,0),(19,11),(5,11),(-.5,5.5),(5,0)]),(8,'trackbar_thumb_right',[(0,0),(0,11),(14,11),(19.5,5.5),(14,0)])):
    sign('TrackBar',p,st,11 if p<6 else 19,('poly',P))
# arrow of a split button in a toolbar
n=nstates('Toolbar',4)
for nm,w,h in sizes('toolbar_buttons_split_dropdown_glyph',n):
    sc=w/7; body=''
    i0=rgba(D[('Toolbar',4,1)]['bw'],D[('Toolbar',4,1)]['bb'])
    ys,xs=np.where(i0[...,3]>0); x0,y0=xs.min(),ys.min(); by=(26-6)//2; bx=(48-7)//2
    for s in range(1,n+1):
        if s==7: continue
        i=rgba(D[('Toolbar',4,s)]['bw'],D[('Toolbar',4,s)]['bb']); c=tuple(int(v) for v in i[y0,x0+3]); 
        if c[3]==0: continue
        k,q=stair(x0-bx,y0-by,7,4); body+=shp(k,q,c,sc,w/2,(s-1)*h+h/2,3.5,3)
    save(f'toolbar_buttons_split_dropdown_glyph_{nm}',w,h*n,body)

# ---- signs that Windows draws in another size or shape than the old theme
B_=lambda x,y,w,h,r: ('rrb',[x,y,w,h,r])
def layers(cls,part,stem,base,draw): many(cls,part,stem,base,draw)
def sgn(cls,part,stem,w,h,draw,extra={}): n=nstates(cls,part); dpisigns(cls,part,stem,w,h,n,extra); many(cls,part,stem,w,draw)
def ft(cls,part,kind,p): # fit the shape to the first state
    i=nat(cls,part,1); c=i[...,3]/255.; q=c.max(); r=GF.fit(kind,p,c/max(q,.6)); print('fit',cls,part,r); return (kind,r[0])
def one(cls,part,k): # one shape, color of every state measured
    def dr(s):
        i=nat(cls,part,s); H,W=i.shape[:2]; gx,gy=GF.grid(W,H); q=k(s) if callable(k) else k
        cv=GF.shape(q[0],q[1],W,H,gx,gy); c=lsq(cls,part,s,cv,0,0,True); return [(q[0],q[1],c)] if c else []
    return dr
sgn('Menu',16,'menu_popup_submenu',11,10,one('Menu',16,('chevr',[7.375,5.5,3.5,3.56,1.06])))
al={1:229,2:93}; K=lambda s,a=1: (0,0,0,int(al[s]*a))
sgn('Menu',19,'menu_system_minimize',11,10,lambda s:[('line',[.375,4,8.375,5.25],K(s))])
def frame(x,y,w,h,r,t,c): return ('ring',[x,y,w,h,r,t],c)
__shp=shp
def shp(kind,p,c,sc=1,ox=0,oy=0,cx=0,cy=0):
    if kind!='ring': return __shp(kind,p,c,sc,ox,oy,cx,cy)
    x,y,w,h,r,t=p; f=lambda v,o,z: fnum((v-z)*sc+o); return f' <rect x="{f(x+t/2,ox,cx)}" y="{f(y+t/2,oy,cy)}" width="{fnum((w-t)*sc)}" height="{fnum((h-t)*sc)}" rx="{fnum((r-t/2)*sc)}" {col(c).replace("fill=","stroke=").replace("fill-op","stroke-op")} fill="none" stroke-width="{fnum(t*sc)}"/>\n'
sgn('Menu',18,'menu_system_maximize',11,10,lambda s:[frame(.5,1,8,8,1.6,1.25,K(s))])
___shp=shp
def shp(kind,p,c,sc=1,ox=0,oy=0,cx=0,cy=0):
    X=lambda x:fnum((x-cx)*sc+ox); Y=lambda y:fnum((y-cy)*sc+oy); st=lambda w,cap='butt':col(c).replace('fill=','stroke=').replace('fill-op','stroke-op')+f' fill="none" stroke-width="{fnum(w*sc)}" stroke-linecap="{cap}" stroke-linejoin="round"'
    if kind=='tick2': a,b,d,e,g,h,i,j,w=p; return f' <path d="M{X(a)} {Y(b)}H{X(d)}Q{X(g)} {Y(b)} {X(g)} {Y(h)}V{Y(j)}" {st(w)}/>\n'
    if kind=='arr': # arrow: shaft from x0 to tip x1 at height y, head size h
        x0,x1,y,h,w=p; d=1 if x1>x0 else -1; return f' <path d="M{X(x0)} {Y(y)}H{X(x1)}M{X(x1-d*h)} {Y(y-h)}L{X(x1)} {Y(y)}L{X(x1-d*h)} {Y(y+h)}" {st(w).replace("round","miter")}/>\n'
    return ___shp(kind,p,c,sc,ox,oy,cx,cy)
sgn('Menu',20,'menu_system_restore',11,10,lambda s:[frame(.5,2.75,6.25,6.25,1.4,1.25,K(s)),('tick2',[2.2,1.62,6.2,1.62,7.9,3.2,7.9,7.2,1.25],K(s))])
def flat(cls,part): # color of the strongest pixels
    def c(s): i=nat(cls,part,s); m=i[...,3]==i[...,3].max(); u,n=np.unique(i[m],axis=0,return_counts=True); return tuple(int(v) for v in u[n.argmax()])
    return c
cl=flat('Button',7)
n7=nstates('Button',7); dpisigns('Button',7,'commandlink_glyph',20,20,n7); many('Button',7,'commandlink_glyph',20,lambda s:[('arr',[1.25,18.4,12.1,6.1,1.75],cl(min(s,4) if s<5 else 1))] if (('Button',7,s) in D) else [('arr',[1.25,18.4,12.1,6.1,1.75],cl(1))])
def plusbox(s):
    o=[('rrb',[0,0,9,9,.6],(145,145,145,255)),('line',[1,1,8,3],(252,252,252,255)),('line',[1,3,8,5],(250,251,251,255)),('line',[1,5,8,6],(237,237,236,255)),('line',[1,6,8,8],(227,227,227,255)),('line',[2,4,7,5],(75,99,167,255))]
    return o+([('line',[4,2,5,4],(41,66,114,255)),('line',[4,5,5,7],(41,66,114,255))] if s==1 else [])
many('TreeView',2,'treeview_expand_collapse',9,plusbox)
# expand arrow of a task dialog
gr=flat('TaskDialog',13); up={4,5,6,8}
sgn('TaskDialog',13,'taskdialog_expando',19,21,lambda s:[('chev',[9.5,8.6,4.7,-4.7,1.1] if s in up else [9.5,13.0,4.7,4.7,1.1],gr(s))])
# balloon tips
sgn('ToolTip',5,'tooltip_close',17,16,lambda s:([] if s==1 else [('ring',[.5,0,16,16,2,1],tuple(int(v) for v in nat('ToolTip',5,s)[0,8]))])+[('poly',[(4+a,4+b) for a,b in((0,0),(3,0),(4.5,1.5),(6,0),(9,0),(6,3.5),(6,4.5),(9,8),(6,8),(4.5,6.5),(3,8),(0,8),(3,4.5),(3,3.5))],{1:(150,150,150,255),2:(154,45,45,255),3:(154,45,45,255)}[s])])
# plain borders of lists, trees and friends
for c in('ListBox','ListView','TreeView','TrackBar','Tab','Progress'): classbox(c)
# the file list of Explorer: a class of its own in Windows
_l=[n for n,l in enumerate(L) if l.lower().startswith('"[explorer::listview')][-1]; _e=block(re.match(r'"\[([^\]]+)\]',L[_l])[1])[1]
L[_e:_e]=['','"[ItemsView::ListView]\\r\\n"','']; CN['itemsview::listview']='ItemsView::ListView'; NAMES['listview']=NAMES['listview']; classbox('ItemsView::ListView')
for c in('ListView','Explorer::ListView','ItemsView::ListView'): stateboxes(c,6,c.split('::')[0].lower()+('_groupheader' if '::' not in c else '_listview_groupheader'),[2,4,6,8,10,11,12,13,14,15,16])
setvals('ComboBox.DropDownItem(Normal)',dict(FillColor=rgb('ffffe1'))); setvals('ComboBox.DropDownItem(HighLighted)',dict(FillColor=rgb('0078d4')))
for c in('Explorer::ListView','Explorer::TreeView'): classbox(c); stateboxes(c,1,c.lower().replace('::','_')+'_item',[2,3,5,6])
stateboxes('ItemsView::ListView',1,'itemsview_listview_item',[2,3,5,6]); box('ItemsView::ListView',7)
sgn('ItemsView::ListView',8,'itemsview_listview_expand',15,15,one('ItemsView::ListView',8,ft('ItemsView::ListView',8,'chevr',[10,7.5,5,5,1])))
sgn('ItemsView::ListView',9,'itemsview_listview_collapse',15,15,one('ItemsView::ListView',9,ft('ItemsView::ListView',9,'chev',[7.5,10,5,5,1])))

# back and forward buttons
def nav(fw):
    def dr(s):
        i=nat('Navigation',2 if fw else 1,s); q=lambda y,x: tuple(int(v) for v in i[y,x]); o=[]; X=(lambda x:30-x) if fw else (lambda x:x)
        if s in(2,3): o=[('rrb',[0,0,30,30,3],q(12,0)[:3]+(255,)),('rrb',[1,1,28,28,2],q(5,5)[:3]+(255,))]
        a=[tuple(int(v) for v in p) for p in i[14:16,9:20].reshape(-1,4)]; d=min(a,key=lambda p:sum(p[:3])-p[3]*3); return o+[('arr',[X(20.82),X(10.0),15.13,4.9,1.55],d)]
    return dr
many('Navigation',1,'navigation_back_button',30,nav(False)); many('Navigation',2,'navigation_forward_button',30,nav(True))
ch=ft('Navigation',3,'chev',[6.5,15.5,3.5,3.5,1.5])
def navm(s):
    i=nat('Navigation',3,s); o=[]
    if s in(2,3): o=[('rrb',[0,0,13,27,3],tuple(int(v) for v in i[12,0])[:3]+(255,)),('rrb',[1,1,11,25,2],tuple(int(v) for v in i[5,5])[:3]+(255,))]
    d=min((tuple(int(v) for v in p) for p in i[11:16,3:10].reshape(-1,4)),key=lambda p:sum(p[:3])-p[3]*3); return o+[(ch[0],ch[1],d)]
many('Navigation',3,'navigation_menu_button',13,navm)
# arrows of list groups
def grp(up):
    P=[(4,5),(6,5),(7.5,6.5),(9,5),(11,5),(11,6.6),(7.5,10.1),(4,6.6)]; P=[(x,15-y) for x,y in P] if up else P
    f={2:(222,242,250,255),3:(176,210,224,255)}
    return lambda s:([('circ',[7.5,7.5,7.5],(32,87,168,255)),('circ',[7.5,7.5,6.5],f[s])] if s>1 else [])+[('poly',P,(0,51,153,255) if s==1 else (0,2,98,255))]
many('ListView',8,'listview_expand_button',15,grp(False)); many('ListView',9,'listview_collapse_button',15,grp(True))
L[:]=[l.replace('_button_46px.bmp','_button_45px.bmp') for l in L] # the file is called 45px, the picture for 288 DPI was never found
e=ft('Explorer::TreeView',2,'chevr',[9.5,8.5,3.5,3.5,1.5])
for p,st in((2,'explorer_treeview_glyph'),(4,'explorer_treeview_hot_glyph')): sign('Explorer::TreeView',p,st,16,{1:e,2:('chev',[7.5,9.55,3.55,3.55,1.45])})
# tip of a balloon
for f in glob.glob(SRC+'/blue_tooltip_ballon_stem_*.svg'):
    b=open(f,encoding='utf-8').read(); b=re.sub(r'#[0-9a-fA-F]{6}',lambda m:'#ffffff' if m[0].lower()=='#ffffff' else '#767676',b); nm=os.path.basename(f)[5:-4]; open(f'{OUT}/blue_{nm}.svg','w',newline='\n').write(b); written[nm]=(0,0)
# grip of a toolbar band: raised dots
save('rebar_gripper_horizontal',5,4,shp('line',[2,1,4,3],(0,0,0,60))+shp('line',[1,0,3,2],(255,255,255,178)))
save('rebar_gripper_vertical',4,5,shp('line',[1,2,3,4],(0,0,0,60))+shp('line',[0,1,2,3],(255,255,255,178)))
for s in('Rebar.Gripper','Rebar.GripperVert'): setvals(s,dict(SizingMargins='0, 0, 0, 0'))
W0,H0=2,1; nm=imgof('ListView.ColumnDetail')
if nm: save(nm,2,1,shp('line',[0,0,1,1],(255,255,255,38))+shp('line',[1,0,2,1],(0,115,242,20))); setvals('ListView.ColumnDetail',dict(SizingMargins='0, 0, 0, 0'))
save('status_bar',3,4,shp('line',[0,0,3,4],(240,240,240,255))+shp('line',[0,0,3,1],(215,215,215,255))); setvals('Status',dict(ImageFile='blue_status_bar.bmp'))
for p in(5,6,7): box('Header',p,mask=True)
# ---- calendar and date picker: classes that the old theme does not have
def newclass(c,before,vals):
    CN[c.lower()]=c; i=next(n for n,l in enumerate(L) if l.lower().startswith('"['+before.lower()+']') or l.lower().startswith('"['+before.lower()+'.'))
    while i>0 and L[i-1].strip().startswith('"\\r\\n;'): i-=1
    L[i:i]=['"[%s]\\r\\n"'%c]+['"%s = %s\\r\\n"'%kv for kv in vals.items()]+['']
def last(c): # last section of a class, new sections go behind it
    x=[l for l in L if re.match(r'"\[%s[.\]]'%re.escape(c),l,re.I)][-1]; return re.match(r'"\[([^\]]+)\]',x)[1]
def put(c,p,s,vals): setvals(secname(c,p,s),vals,after=last(c))
def tc(c,p,s): v=D[(c,p,s)]['c'][0].split()[1]; return rgb(v)
newclass('DatePicker','Edit',dict(BgType='BorderFill',FillType='Solid',FillColor=rgb('ffffff'),BorderColor=rgb('828790'),BorderSize=1))
put('DatePicker',1,0,dict(TextColor=tc('DatePicker',1,1)))
for s in(2,3): put('DatePicker',1,s,dict(TextColor=tc('DatePicker',1,s)))
put('DatePicker',2,0,dict(BgType='None')); box('DatePicker',2)
put('DatePicker',3,0,dict(BgType='None'))
# button: the box, and in the middle of it a sheet with days and an arrow
W,H=5,23; b=''
for s in(2,3):
    e,c=[tuple(int(v) for v in stateimg('DatePicker',3,s,True)[13,x]) for x in(0,5)]
    b+=boxsvg([dict(i=[0,0,0,0],c=e,rad=[2]*4),dict(i=[1]*4,c=c,rad=[1]*4)],W,H,(s-1)*H)
save('datepicker_button',W,H*4,b)
def sheet(s,sc,y0): # frame with a turned corner, page that gets darker to the lower right, days, soft shadow, arrow
    X=lambda v:fnum((v+2)*sc); Y=lambda v:fnum((v+2)*sc+y0); R=lambda x,y,w,h,a,r=0: f'<rect x="{X(x)}" y="{Y(y)}" width="{fnum(w*sc)}" height="{fnum(h*sc)}"'+(f' rx="{fnum(r*sc)}"' if r else '')+f' {a}/>'
    P=lambda *p:'M'+'L'.join(f'{X(x)} {Y(y)}' for x,y in p)+'Z'
    o=[f'<g{"" if s<4 else chr(32)+"opacity="+chr(34)+".4"+chr(34)}>',f'<linearGradient id="p{s}" gradientUnits="userSpaceOnUse" x1="{X(2.5)}" y1="{Y(2.5)}" x2="{X(9.5)}" y2="{Y(9.5)}"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#d6dfef"/></linearGradient>']
    o+=[R(1,3,11,11,'fill="#000" fill-opacity=".06"',2),R(2,4,9,9,'fill="#000" fill-opacity=".13"',2)]
    o+=[f'<path d="{P((.9,0),(10.1,0),(11,.9),(11,10),(9,12),(.9,12),(0,11.1),(0,.9))}" fill="#776b68"/>',f'<path d="{P((1,1),(10,1),(10,9),(8,9),(8,11),(1,11))}" shape-rendering="crispEdges" fill="url(#p{s})"/>',f'<path d="{P((9,10),(11,10),(9,12))}" fill="#fff" fill-opacity=".25"/>']
    o+=[f'<path d="{P((2,1),(9,1),(9,2),(2,2))+P((2,3),(9,3),(9,10),(2,10))+"".join(P((x,y),(x,y+1),(x+1,y+1),(x+1,y)) for y in(4,6,8) for x in(3,5,7))}" shape-rendering="crispEdges" fill="#000" fill-opacity=".216"/>']
    o+=[f'<path d="{P((12.5,4),(20.5,4),(16.5,8))}" shape-rendering="crispEdges" fill="{"#4d6185" if s<4 else "#787869"}"/>','</g>']
    return ''.join(' '+l+'\n' for l in o)
____shp=shp
def shp(kind,p,c,sc=1,ox=0,oy=0,cx=0,cy=0):
    X=lambda x:fnum((x-cx)*sc+ox); Y=lambda y:fnum((y-cy)*sc+oy); P=lambda p:'M'+'L'.join(f'{X(x)} {Y(y)}' for x,y in p)+'Z'
    if kind=='crisp': return f' <path d="{P(p)}" shape-rendering="crispEdges" {col(c)}/>\n'
    if kind=='grad': # triangle with a color change from top to bottom
        ys=[y for x,y in p]; k='g%d'%round(oy*8); t=lambda v:'stop-color="#%02x%02x%02x"'%v[:3]+('' if v[3]==255 else ' stop-opacity="%s"'%fnum(v[3]/255))
        return f' <linearGradient id="{k}" gradientUnits="userSpaceOnUse" x1="0" y1="{Y(min(ys))}" x2="0" y2="{Y(max(ys))}"><stop offset="0" {t(c[0])}/><stop offset=".45" {t(c[1])}/><stop offset="1" {t(c[2])}/></linearGradient>\n <path d="{P(p)}" shape-rendering="crispEdges" fill="url(#{k})"/>\n'
    return ____shp(kind,p,c,sc,ox,oy,cx,cy)
NEWSIZE['datepicker_calendar']=[(f'{round(23*d/96)}px',round(23*d/96),round(16*d/96)) for d in DPI]
for nm,w,h in NEWSIZE['datepicker_calendar']: save(f'datepicker_calendar_{nm}',w,h*4,''.join(sheet(s,w/23,(s-1)*h) for s in range(1,5)))
setvals('DatePicker.ShowCalendarButtonRight',dict(BgType='ImageFile',SizingType='Stretch',ImageLayout='Vertical',ImageCount=4,Transparent='True',SizingMargins='2, 2, 7, 8',ImageFile='blue_datepicker_button.bmp',GlyphType='ImageGlyph',GlyphTransparent='True',ImageSelectType='Dpi',TrueSizeScalingType='Dpi',**{f'ImageFile{i+1}':f'blue_datepicker_calendar_{z[0]}.bmp' for i,z in enumerate(NEWSIZE['datepicker_calendar'])},**{f'MinDpi{i+1}':d for i,d in enumerate(DPI)}))
newclass('MonthCal','Navigation',dict(Font='Segoe UI, 9'))
put('MonthCal',1,0,dict(BgType='BorderFill',FillType='Solid',BorderSize=0,FillColor=rgb('ffffff')))
put('MonthCal',2,0,dict(BgType='BorderFill',BorderOnly='True',BorderSize=1,BorderColor=rgb('979797')))
put('MonthCal',3,0,dict(BgType='BorderFill',FillType='Solid',BorderSize=0,FillColor=rgb('ffffff')))
put('MonthCal',4,0,dict(BgType='BorderFill',FillType='Solid',BorderSize=0,FillColor=rgb('f5f5f5')))
RG=lambda c,q=2,w=1: ('ring',[0,0,7,7,q,w],c)
F=lambda c,q=1: ('rrb',[1,1,5,5,q],c)
CELL={1:('selected',[F((0,140,255,51)),RG((0,120,212,255))],3),2:('hot',[('rrb',[0,0,7,7,2],(0,137,255,26))],3),3:('selectedhot',[F((0,140,255,51)),RG((0,0,0,255))],3),4:('selectednotfocused',[('rrb',[1,1,5,5,0],(0,0,0,38)),('ring',[0,0,7,7,.5,1],(0,0,0,107))],3),5:('today',[RG((0,102,204,255))],3),6:('today',None,3)}
for s,(n,o,m) in CELL.items():
    if o: save(f'monthcal_cell_{n}',7,7,''.join(shp(k,q,c) for k,q,c in o))
    put('MonthCal',5,s,dict(BgType='ImageFile',SizingType='Stretch',ImageCount=1,Transparent='True',SizingMargins=f'{m}, {m}, {m}, {m}',ImageFile=f'blue_monthcal_cell_{n}.bmp'))
for p in(6,7,8,9):
    put('MonthCal',p,0,dict(TextColor=tc('MonthCal',p,0) if ('MonthCal',p,0) in D else rgb('000000' if p<8 else '646464')))
    for s in range(1,nstates('MonthCal',p)+1): put('MonthCal',p,s,dict(TextColor=tc('MonthCal',p,s),**(dict(Font='Segoe UI, 9, bold') if '700' in D[('MonthCal',p,s)]['font'] else {})))
g3=[tuple([v]*3+[255]) for v in(0x3d,0x31,0x04)]; g4=[tuple([v]*3+[102]) for v in(0x3e,0x32,0x05)]; hot=[(0,102,204,255)]*3
for p,st,P in((10,'monthcal_next',[(7,3.5),(11,7.5),(7,11.5)]),(11,'monthcal_previous',[(9,3.5),(5,7.5),(9,11.5)])):
    dpisigns('MonthCal',p,st,16,16,4); many('MonthCal',p,st,16,lambda s,P=P:[('grad',P,{1:g3,2:hot,3:g3,4:g4}[s])])
# ---- fonts, measured on Windows
_c=''
for _n,_l in enumerate(L):
    _m=re.match(r'"\[([^\]]+)\]',_l); _c=_m[1].lower() if _m else _c
    _m=re.match(r'("\s*(\w*Font) = )Tahoma, (-?\d+)(.*)',_l)
    if _m and _m[2]!='GlyphFont':
        q='12' if _c in('button.commandlink','taskdialog.maininstructionpane','tooltip.balloontitle') and _m[2]=='Font' else '9'; L[_n]=f'{_m[1]}Segoe UI, {q}'+(', bold' if 'bold' in _m[4] else '')+'\\r\\n"'
for s in('ItemsView::ListView.GroupHeader',): setvals(s,{k:'Segoe UI, 9' for k in('Font','Heading1Font','Heading2Font','BodyFont')})
# ---- pictures without transparent pixels are not marked as transparent (programs then don't draw the parent behind them)
AB='../ab/'
_pt=OrderedDict() if 'OrderedDict' in globals() else {}
for _l in open(AB+'tpr_win.txt',encoding='utf-8'):
    _f=_l.split(); _pt.setdefault((_f[0],int(_f[1])),[]).append((int(_f[2]),' partial=0 ' in _l,' bgtype=0 ' in _l))
for (c,p),v in _pt.items():
    if not any(b for _,_,b in v): continue
    for s in [0]+[s for s,_,_ in v]:
        n=secname(c,p,s) if s==0 or any(q==s for _,q,_ in NAMES.get(c.split('::')[-1].lower(),[])) else None
        b=block(n) if n else None
        if not b: continue
        i,j=b; own=[a for q,a,_ in v if s in(0,q)]
        if all(own):
            k=[x for x in range(i,j) if re.match(r'"\s*Transparent\s*=',L[x])]
            if k: setvals(n,{},drop=('transparent',)); log.append(('opaque',n))
# the corners of spin buttons are filled, on Windows too
for _n in('up','down','right','left'):
    _p=glob.glob(OUT+'/blue_spin_background_%s*.svg'%_n)
    for _f in _p:
        _s=open(_f).read(); _w,_h=re.search(r'viewBox="0 0 (\d+) (\d+)"',_s).groups()
        if 'id="base"' not in _s: open(_f,'w',newline='\n').write(_s.replace('xmlns="http://www.w3.org/2000/svg">\n','xmlns="http://www.w3.org/2000/svg">\n <rect id="base" width="%s" height="%s" fill="#f0f0f0"/>\n'%(_w,_h),1))
    log.append(('spin base',_n,len(_p)))
json.dump(dict(new=newimg,written=sorted(written),log=[str(x) for x in log]),open('out/report.json','w'))
open(OUT+'/aero.rc.body','w',newline='\n').write('\n'.join(L)); print(len(written),'pictures, new',newimg); print('\n'.join(map(str,log)))
