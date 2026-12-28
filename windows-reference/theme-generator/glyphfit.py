# fit simple vector shapes (strokes, polygons, circles) to the measured glyph coverage
import sys,json,numpy as np,itertools
from fit import *
AB='../ab/'; D=thcmp.load(AB+'th_win.txt',AB+'th_win.bin')
Q=8
def grid(W,H): y,x=np.mgrid[0:H*Q,0:W*Q]; return (x+.5)/Q,(y+.5)/Q
def seg(x,y,a,b):
    ax,ay=a; bx,by=b; dx,dy=bx-ax,by-ay; L=dx*dx+dy*dy or 1e-9; t=np.clip(((x-ax)*dx+(y-ay)*dy)/L,0,1); return np.hypot(x-ax-t*dx,y-ay-t*dy)
def poly(x,y,P):
    m=np.zeros(x.shape,bool); n=len(P)
    for i in range(n):
        (x1,y1),(x2,y2)=P[i],P[(i+1)%n]; c=((y1>y)!=(y2>y)); m^=c&(x<(x2-x1)*(y-y1)/((y2-y1) or 1e-9)+x1)
    return m
def shape(kind,p,W,H,x,y):
    if kind=='chev':   # cx,cy(tip),half width,height(+ down tip),stroke
        cx,cy,hw,h,w=p; P=[(cx-hw,cy-h),(cx,cy),(cx+hw,cy-h)]; d=np.minimum(seg(x,y,P[0],P[1]),seg(x,y,P[1],P[2])); m=d<=w/2
    elif kind=='chevr': cx,cy,hh,l,w=p; P=[(cx-l,cy-hh),(cx,cy),(cx-l,cy+hh)]; m=np.minimum(seg(x,y,P[0],P[1]),seg(x,y,P[1],P[2]))<=w/2
    elif kind=='tick': x0,y0,x1,y1,x2,y2,w=p; m=np.minimum(seg(x,y,(x0,y0),(x1,y1)),seg(x,y,(x1,y1),(x2,y2)))<=w/2
    elif kind=='cross': x0,y0,x1,y1,w=p; m=np.minimum(seg(x,y,(x0,y0),(x1,y1)),seg(x,y,(x0,y1),(x1,y0)))<=w/2
    elif kind=='tri':  # rounded triangle pointing up(+)/down(-): cx, base y, half width, height, corner radius
        cx,by,hw,h,r=p; P=[(cx-hw,by),(cx+hw,by),(cx,by-h)]; m=poly(x,y,P)
        if r>0: m|=np.minimum.reduce([seg(x,y,P[i],P[(i+1)%3]) for i in range(3)])<=r
    elif kind=='trir': bx,cy,hh,l,r=p; P=[(bx,cy-hh),(bx,cy+hh),(bx+l,cy)]; m=poly(x,y,P); m=m|(np.minimum.reduce([seg(x,y,P[i],P[(i+1)%3]) for i in range(3)])<=r) if r>0 else m
    elif kind=='circ': cx,cy,r=p; m=np.hypot(x-cx,y-cy)<=r
    elif kind=='line': x0,y0,x1,y1=p; m=(x>=x0)&(x<x1)&(y>=y0)&(y<y1)
    return m.reshape(H,Q,W,Q).mean((1,3))
def fit(kind,p0,C,step=.5,free=None):
    H,W=C.shape; x,y=grid(W,H); f=lambda p: float(((shape(kind,p,W,H,x,y)-C)**2).sum())
    p=list(p0); e=f(p); s=step; free=free or range(len(p))
    while s>=.05:
        moved=False
        for i in free:
            for d in(s,-s):
                q=list(p); q[i]=round(q[i]+d,3); g=f(q)
                if g<e-1e-9: p,e,moved=q,g,True
        # move strokes as a whole too
        if not moved: s/=2
    c=shape(kind,p,W,H,x,y); return p,round(e,3),round(float(np.abs(c-C).max()),2)
import hashlib,pickle,os,atexit
_gf='fit_cache.pkl'; _gc=pickle.load(open(_gf,'rb')) if os.path.exists(_gf) else {}; _fit=fit
def fit(kind,p0,C,step=.5,free=None):
    k=hashlib.md5(C.tobytes()+repr((kind,list(p0),C.shape,step,free)).encode()).hexdigest()
    if k not in _gc: _gc[k]=_fit(kind,p0,C,step,free)
    r=_gc[k]; return list(r[0]),r[1],r[2]
atexit.register(lambda: pickle.dump(_gc,open(_gf,'wb')))
def crop(k,w=None,h=None):
    v=D[k]
    if w is None: return rgba(v['aw'],v['ab'])
    i=rgba(v['bw'],v['bb']); y0,x0=(26-h)//2,(48-w)//2; return i[y0:y0+h,x0:x0+w]
def cov(i,bg=None,fg=None):
    if bg is None: return i[...,3]/255.
    b,f=np.array(bg,float),np.array(fg,float); return np.clip(((i[...,:3]-b)@(f-b))/((f-b)@(f-b)),0,1)
if __name__=='__main__':
    T=[]
    def t(n,*a,**k): r=fit(*a,**k); T.append(n); print(f'{n:28} {a[0]:5} {r[0]} err {r[1]} max {r[2]}')
    c=cov(crop(('ComboBox',6,1),11,7)); t('combo chevron','chev',[5.5,5,3.5,3.5,1],c)
    c=cov(crop(('Header',4,1))) ; print('hdr',c.shape); t('sort up','chev',[6.5,1,3.5,-3.5,1],c); t('sort down','chev',[6.5,4,3.5,3.5,1],cov(crop(('Header',4,2))))
    f0=(240,)*3
    for s,n,w in ((2,'up hot','tri'),(3,'up pressed','tri'),(4,'up disabled','tri'),(17,'up hover','tri')):
        i=crop(('ScrollBar',1,s)); i=i.copy(); i[:,0]=[240,240,240,255]; fg={2:(102,)*3,3:(102,)*3,4:(164,)*3,17:(133,)*3}[s]; t('scroll '+n,w,[8.5,12,4,6,.6],cov(i,f0,fg))
    i=crop(('ScrollBar',1,14)).copy(); i[0]=[240,240,240,255]; t('scroll right hot','trir',[6,8.5,4,6,.6],cov(i,f0,(102,)*3))
    t('spin up','tri',[3.5,4,3,4,0],cov(crop(('Spin',1,1),7,8),(250,)*3,(26,)*3)); t('spin down','tri',[3.5,2,3,-4,0],cov(crop(('Spin',2,1),7,8),(250,)*3,(26,)*3))
    t('spin right','trir',[2,4,3,4,0],cov(crop(('Spin',3,1),8,8),(250,)*3,(26,)*3)); t('spin left','trir',[6,4,3,-4,0],cov(crop(('Spin',4,1),8,8),(250,)*3,(26,)*3))
    t('toolbar arrow','tri',[3.5,1,3.5,-4,0],cov(crop(('Toolbar',7,1))))
    for s in (1,2,5): 
        k=('Button',2,s); t(f'radio {s} outer','circ',[6.5,6.5,6.5],cov(crop(k)))
    t('radio dot','circ',[6.5,6.5,2.5],cov(crop(('Button',2,5)),(0,95,184),(255,)*3)); t('radio dot hot','circ',[6.5,6.5,3],cov(crop(('Button',2,6)),(26,111,191),(255,)*3)); t('radio dot pressed','circ',[6.5,6.5,2],cov(crop(('Button',2,7)),(49,126,198),(255,)*3))
    t('check mark','tick',[3.5,7,5.5,9,9.5,4.5,1],cov(crop(('Button',3,5)),(0,95,184),(255,)*3)); t('check dash','line',[4,6,9,7],cov(crop(('Button',3,9)),(0,95,184),(255,)*3)); t('check cross','cross',[4,4,9,9,1],cov(crop(('Button',3,17)),(0,95,184),(255,)*3))
    t('menu check','tick',[4,8.5,6.5,11,12,5.5,1],cov(crop(('Menu',11,1)))); t('menu bullet','circ',[7.7,7.7,2],cov(crop(('Menu',11,3)))); t('submenu','chevr',[8,5.5,4,4,1],cov(crop(('Menu',16,1)))); t('sys close','cross',[1,1,8,8,1.2],cov(crop(('Menu',17,1))))
    t('tree closed','chevr',[10,8.5,4,4,1],cov(crop(('Explorer::TreeView',2,1)))); t('tree open','chev',[7.5,9.5,4,4,1.5],cov(crop(('Explorer::TreeView',2,2)))); t('expando','chev',[9.5,13,5,5,1],cov(crop(('TaskDialog',13,1))))
