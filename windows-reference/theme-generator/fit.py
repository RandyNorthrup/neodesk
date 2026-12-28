# geometry of box-like theme parts from the measurement: insets, border and fill colors, corner radius
import sys,numpy as np; sys.path.insert(0,'../ab')
import thcmp
def rgba(w,b):
    a=np.clip(255-(w-b).max(2),0,255); c=np.where(a[...,None]>0,b*255/np.maximum(a[...,None],1),0).round().clip(0,255).astype(int); return np.dstack([c,a])
SS=16
import functools
@functools.lru_cache(None)
def quad(q):
    "coverage of the top left corner tile, radius q"
    n=int(np.ceil(q)) if q>0 else 0
    if not n: return np.ones((0,0))
    y,x=np.mgrid[0:n*SS,0:n*SS]; x=(x+.5)/SS; y=(y+.5)/SS; m=~((x<q)&(y<q)&((x-q)**2+(y-q)**2>q*q)); return m.reshape(n,SS,n,SS).mean((1,3))
def rrect_cov(W,H,l,t,r,b,rad):
    "coverage of a rounded rectangle, rad = 4 corner radii (tl,tr,br,bl)"
    c=np.zeros((H,W)); c[t:H-b,l:W-r]=1
    for k,q in enumerate(rad):
        z=quad(q); n=len(z)
        if not n or t+n>H-b or l+n>W-r: continue
        if k==0: c[t:t+n,l:l+n]=z
        if k==1: c[t:t+n,W-r-n:W-r]=z[:,::-1]
        if k==2: c[H-b-n:H-b,W-r-n:W-r]=z[::-1,::-1]
        if k==3: c[H-b-n:H-b,l:l+n]=z[::-1]
    return c
def over(dst,cov,col):
    "src-over with premultiplied floats; col=(r,g,b,a) 0..255"
    a=cov*col[3]/255.; out=np.empty_like(dst); 
    for i in range(3): out[...,i]=a*col[i]+dst[...,i]*(1-a)
    out[...,3]=a*255+dst[...,3]*(1-a); return out
def render(sp,W,H):
    im=np.zeros((H,W,4))
    for op in sp:
        c=rrect_cov(W,H,*op['i'],op['rad'])
        if op.get('hole'): c=c-rrect_cov(W,H,*op['hole'][0],op['hole'][1])
        im=over(im,c,op['c'])
    a=im[...,3]; rgb=np.where(a[...,None]>0,im[...,:3]*255/np.maximum(a[...,None],1e-9),0); return np.dstack([rgb.round().clip(0,255),a.round()]).astype(int)
def onwhite(i): a=i[...,3:4]/255.; return i[...,:3]*a+255*(1-a)
