# derive a drawing (stack of rounded rectangles) for box-like parts and check it against the measurement
import sys,json,numpy as np
from fit import *
import os; AB='../ab/'
D=thcmp.load(AB+'th_win.txt',AB+'th_win.bin')
T0=(0,0,0,0)
def side(px):
    "colors from the edge inwards until the center color"
    n=len(px); mid=tuple(px[n//2]); o=[]
    for p in px[:n//2]:
        if tuple(p)==mid: break
        o.append(tuple(int(v) for v in p))
    return o,tuple(int(v) for v in mid)
def cands(): 
    for r in (0,.5,1,1.25,1.5,1.75,2,2.25,2.5,2.75,3,3.5,4,4.5,5,6,8): yield r
def spec(i,inner=False):
    H,W=i.shape[:2]; mr,mc=i[H//2],i[:,W//2]
    L,f=side(mr); R,_=side(mr[::-1]); T,_=side(mc); B,_=side(mc[::-1])
    if max(map(len,(L,R,T,B)))>6: return None
    n=max(map(len,(L,R,T,B)))
    # transparent outer rows are plain insets
    ins=[0,0,0,0]
    S=[list(L),list(T),list(R),list(B)]
    for k in range(4):
        while S[k] and S[k][0][3]==0: S[k].pop(0); ins[k]+=1
    ops=[]; m=max(map(len,S))
    off=[m-len(x) if inner else 0 for x in S]
    for j in range(m):
        cs=[S[k][j-off[k]] if 0<=j-off[k]<len(S[k]) else None for k in range(4)]; have=[c for c in cs if c]; main=max(set(have),key=have.count)
        # sides without this ring do not take part
        ops.append(dict(i=[ins[k]+min(max(j-off[k],0),len(S[k])) for k in range(4)],c=main,side={k:c for k,c in enumerate(cs) if c and c!=main}))
    fi=[ins[k]+len(S[k]) for k in range(4)]
    return ins,ops,f,fi
def build(sp,rad):
    ins,ops,f,fi=sp; out=[]
    for j,o in enumerate(ops):
        r=[max(0,q-j) for q in rad]; nx=ops[j+1]['i'] if j+1<len(ops) else fi
        opq=all(x['c'][3]==255 for x in ops) and f[3] in(0,255)
        hole=(nx,[max(0,q-j-1) for q in rad])
        out.append(dict(i=o['i'],rad=r,c=o['c'],hole=hole if (f[3]!=255 or not opq) else None,side=o['side'],next=nx))
    if f[3]: out.append(dict(i=fi,rad=[max(0,q-len(ops)) for q in rad],c=f))
    return out
def draw(sp,W,H):
    im=render(sp,W,H).astype(float)
    # sides in another color: recolor the straight part of the line
    for op in sp:
        for k,c in (op.get('side') or {}).items():
            l,t,r,b=op['i']; q=op['rad']; n=op['next']
            if k==3: ys=slice(H-n[3],H-b); xs=slice(int(np.ceil(l+max(q[3]-1,0))),W-int(np.ceil(r+max(q[2]-1,0))))
            if k==1: ys=slice(t,n[1]); xs=slice(int(np.ceil(l+max(q[0]-1,0))),W-int(np.ceil(r+max(q[1]-1,0))))
            if k==0: xs=slice(l,n[0]); ys=slice(int(np.ceil(t+max(q[0]-1,0))),H-int(np.ceil(b+max(q[3]-1,0))))
            if k==2: xs=slice(W-n[2],W-r); ys=slice(int(np.ceil(t+max(q[1]-1,0))),H-int(np.ceil(b+max(q[2]-1,0))))
            im[ys,xs]=c
    return im.astype(int)
def build2(sp,rad,dl):
    S=build(sp,rad); n=len(S)
    for j,o in enumerate(S):
        o['rad']=[max(0,q-dl*j) for q in rad]
        if o.get('hole'): o['hole']=(o['hole'][0],[max(0,q-dl*(j+1)) for q in rad])
    return S
def best(i):
    H,W=i.shape[:2]; tgt=onwhite(i); R=[]
    for inner in(False,True):
        sp=spec(i,inner)
        if sp is None: return None
        for dl in(1,.5,0,1.5):
            rad=[0,0,0,0]; reg=[(slice(0,9),slice(0,9)),(slice(0,9),slice(-9,None)),(slice(-9,None),slice(-9,None)),(slice(-9,None),slice(0,9))]
            E=[[] for _ in reg]
            for r in cands():   # corners do not touch, so all four can be tried at once
                im=draw(build2(sp,[r]*4,dl),W,H); w=np.abs(onwhite(im)-tgt).sum(2)+np.abs(im[...,3]-i[...,3])
                for k in range(4): E[k].append((w[reg[k]].sum(),r))
            rad=[min(e)[1] for e in E]; S=build2(sp,rad,dl); d=np.abs(onwhite(draw(S,W,H))-tgt).max(2); R.append((float(d.sum()),len(R),S,rad,int(d.max()),int((d>8).sum())))
            if d.max()<=2: return R[-1][2:]
    r=min(R,key=lambda x:x[:2]); return r[2:]
import hashlib,pickle,os,atexit
_f='out_cache.pkl'; _cache=pickle.load(open(_f,'rb')) if os.path.exists(_f) else {}; _best=best
def best(i):
    k=hashlib.md5(i.astype('int32').tobytes()+str(i.shape).encode()).hexdigest()
    if k not in _cache: _cache[k]=_best(i)
    return _cache[k]
atexit.register(lambda: pickle.dump(_cache,open(_f,'wb')))
if __name__=='__main__':
    import collections
    ok=0; bad=[]
    for a in sys.argv[1:]:
        c,p=a.split('/')
        for k,v in D.items():
            if k[0]!=c or k[1]!=int(p) or v.get('dup'): continue
            r=best(rgba(v['bw'],v['bb']))
            if r is None: print(k,'NOT A BOX'); continue
            S,rad,mx,n=r; print(f"{k[0]}/{k[1]}/{k[2]} radius {rad} layers {[(o['i'],'%02x%02x%02x/%d'%tuple(o['c']),{('L','T','R','B')[q]:'%02x%02x%02x'%tuple(w[:3]) for q,w in (o.get('side') or {}).items()}) for o in S]} max {mx} px>8 {n}"[:330])
