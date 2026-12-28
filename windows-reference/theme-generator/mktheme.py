#!/usr/bin/env python3
# Write the pictures and the values of the Windows theme from the measurement of Windows 11.
# Pictures are drawn as vector shapes: boxes from insets, colors and corner radius, glyphs from fitted strokes and polygons.
import sys,os,re,json,struct,glob,numpy as np
sys.path.insert(0,'.')
from fit import *; import glyphfit as GF, autospec as AS
D=GF.D; NAMES=json.load(open('names.json')); SRC='th/aero.msstyles'; OUT='out/aero.msstyles'
os.makedirs(OUT,exist_ok=True)
for f in glob.glob(OUT+'/*'): os.remove(f)
rc=open(SRC+'/aero.rc',encoding='utf-8',newline='').read().replace('\r\n','\n'); L=rc.split('\n')
SVGHEAD='<?xml version="1.0" encoding="UTF-8"?>\n<svg id="bitmap:%d-32" width="%d" height="%d" version="1.1" viewBox="0 0 %d %d" xmlns="http://www.w3.org/2000/svg">\n%s</svg>\n'
written={}; newimg=[]
def fnum(x): return ('%.3f'%x).rstrip('0').rstrip('.')
def col(c): return 'fill="#%02x%02x%02x"'%tuple(c[:3])+('' if len(c)<4 or c[3]==255 else ' fill-opacity="%s"'%fnum(c[3]/255))
def rr(W,H,i,q,oy):
    l,t,r,b=i; x0,y0,x1,y1=l,t+oy,W-r,H-b+oy; q=[min(v,(x1-x0)/2,(y1-y0)/2) for v in q]; f=fnum; a=lambda r,x,y: f'A{f(r)} {f(r)} 0 0 1 {f(x)} {f(y)}' if r else ''
    return f'M{f(x0+q[0])} {f(y0)}H{f(x1-q[1])}{a(q[1],x1,y0+q[1])}V{f(y1-q[2])}{a(q[2],x1-q[2],y1)}H{f(x0+q[3])}{a(q[3],x0,y1-q[3])}V{f(y0+q[0])}{a(q[0],x0+q[0],y0)}Z'
def boxsvg(sp,W,H,oy):
    o=''
    for op in sp:
        d=rr(W,H,op['i'],op['rad'],oy)
        if op.get('hole'): d+=rr(W,H,op['hole'][0],op['hole'][1],oy)
        if op['c'][3]: o+=f' <path d="{d}" fill-rule="evenodd" {col(op["c"])}/>\n'
        for k,c in (op.get('side') or {}).items():
            l,t,r,b=op['i']; q=op['rad']; n=op['next']; k=int(k)
            if k in(1,3): x0,x1=l+max(q[0 if k==1 else 3]-1,0),W-r-max(q[1 if k==1 else 2]-1,0); y0,y1=(t,n[1]) if k==1 else (H-n[3],H-b)
            else: y0,y1=t+max(q[0 if k==0 else 1]-1,0),H-b-max(q[3 if k==0 else 2]-1,0); x0,x1=(l,n[0]) if k==0 else (W-n[2],W-r)
            if x1>x0 and y1>y0 and c[3]: o+=f' <rect x="{fnum(x0)}" y="{fnum(y0+oy)}" width="{fnum(x1-x0)}" height="{fnum(y1-y0)}" {col(c)}/>\n'
    return o
def shp(kind,p,c,sc=1,ox=0,oy=0,cx=0,cy=0):
    "shape in base coordinates, scaled around (cx,cy) onto the image center (ox,oy)"
    X=lambda x:fnum((x-cx)*sc+ox); Y=lambda y:fnum((y-cy)*sc+oy); st=lambda w:col(c).replace('fill=','stroke=').replace('fill-op','stroke-op')+f' fill="none" stroke-width="{fnum(w*sc)}" stroke-linecap="round" stroke-linejoin="round"'
    if kind=='chev': a,b,hw,h,w=p; return f' <path d="M{X(a-hw)} {Y(b-h)}L{X(a)} {Y(b)}L{X(a+hw)} {Y(b-h)}" {st(w)}/>\n'
    if kind=='chevr': a,b,hh,l,w=p; return f' <path d="M{X(a-l)} {Y(b-hh)}L{X(a)} {Y(b)}L{X(a-l)} {Y(b+hh)}" {st(w)}/>\n'
    if kind=='tick': return f' <path d="M{X(p[0])} {Y(p[1])}L{X(p[2])} {Y(p[3])}L{X(p[4])} {Y(p[5])}" {st(p[6])}/>\n'
    if kind=='cross': return f' <path d="M{X(p[0])} {Y(p[1])}L{X(p[2])} {Y(p[3])}M{X(p[0])} {Y(p[3])}L{X(p[2])} {Y(p[1])}" {st(p[4])}/>\n'
    if kind in('tri','trir'):
        if kind=='tri': a,b,hw,h,r=p; P=[(a-hw,b),(a+hw,b),(a,b-h)]
        else: a,b,hh,l,r=p; P=[(a,b-hh),(a,b+hh),(a+l,b)]
        s=' stroke-width="%s" stroke-linejoin="round" %s'%(fnum(2*r*sc),col(c).replace('fill','stroke')) if r>0 else ''
        return ' <path d="M'+'L'.join(f'{X(x)} {Y(y)}' for x,y in P)+f'Z" {col(c)}{s}/>\n'
    if kind=='poly': return ' <path d="M'+'L'.join(f'{X(x)} {Y(y)}' for x,y in p)+f'Z" {col(c)}/>\n'
    if kind=='circ': return f' <circle cx="{X(p[0])}" cy="{Y(p[1])}" r="{fnum(p[2]*sc)}" {col(c)}/>\n'
    if kind=='line': return f' <rect x="{X(p[0])}" y="{Y(p[1])}" width="{fnum((p[2]-p[0])*sc)}" height="{fnum((p[3]-p[1])*sc)}" {col(c)}/>\n'
def save(name,W,H,body):
    open(f'{OUT}/blue_{name}.svg','w',newline='\n').write(SVGHEAD%(W,W,H,W,H,body)); written[name]=(W,H)
    if not os.path.exists(f'{SRC}/blue_{name}.bmp'): newimg.append(name)
# ---- values
def block(sec):
    k='"[%s]\\r\\n"'%sec; i=next((n for n,l in enumerate(L) if l.strip().lower()==k.lower()),None)
    if i is None: return None
    j=i+1
    while j<len(L) and not L[j].startswith('"[') and L[j].startswith('"') or (j<len(L) and L[j].strip()=='' and j+1<len(L) and L[j+1].startswith('"') and not L[j+1].startswith('"[') and not L[j+1].startswith('"\\r\\n;')): j+=1
    return i,j
def setvals(sec,vals,drop=(),after=None):
    b=block(sec); keep=[]
    if b:
        i,j=b; cur=[]; 
        for l in L[i+1:j]:
            m=re.match(r'"\s*(\w+)\s*=',l)
            if m: cur=[m[1].lower(),[l]]; keep.append(cur)
            elif cur and l.strip(): cur[1].append(l)
        lv={k.lower() for k in vals}; keep=[k for k in keep if k[0] not in lv and not any(re.fullmatch(d,k[0]) for d in drop)]
        new=[L[i]]+['"%s = %s\\r\\n"'%kv for kv in vals.items()]+[x for k in keep for x in k[1]]+['']
        L[i:j]=new
    else:
        a=block(after) if after else None; at=a[1] if a else None
        if at is None: # behind the last section of the class
            pre='"['+sec.split('.')[0].lower()+'.'; ii=[n for n,l in enumerate(L) if l.lower().startswith(pre)]
            if ii: at=block(re.match(r'"\[([^\]]+)\]',L[ii[-1]])[1])[1]
        if at is None: raise SystemExit('no place for '+sec)
        L[at:at]=['','"[%s]\\r\\n"'%sec]+['"%s = %s\\r\\n"'%kv for kv in vals.items()]+['']
def rgb(h): return '%d %d %d'%tuple(int(h[i:i+2],16) for i in(0,2,4))
L=[re.sub(r'^"\[Tooltip\.Ballon',r'"[Tooltip.Balloon',l) for l in L]
CN={}
for l in L:
    m=re.match(r'"\[([^.\]()]+)[.\](]',l)
    if m: CN.setdefault(m[1].lower(),m[1])
def secname(cls,part,state=0):
    base=cls.split('::')[-1].lower(); nm=[n for p,s,n in NAMES.get(base,[]) if p==part and s==state]
    p0=[n for p,s,n in NAMES.get(base,[]) if p==part and s==0]
    if not p0: return None
    c=CN.get(cls.lower(),cls); pn=p0[0].title()
    # keep the spelling of the file
    for l in L:
        m=re.match(r'"\[%s\.(\w+)[\](]'%re.escape(c),l)
        if m and m[1].lower()==p0[0].lower(): pn=m[1]; break
    else:
        for l in L:
            m=re.match(r'"\[[^\]]*\.(\w+)[\](]',l)
            if m and m[1].lower()==p0[0].lower(): pn=m[1]; break
    return f'{c}.{pn}' if not state else (f'{c}.{pn}({nm[0].title()})' if nm else None)
def nstates(cls,part): 
    b=[s for p,s,n in NAMES.get(cls.split('::')[-1].lower(),[]) if p==part]; return max(b+[1]) or 1
def colors(cls,part,sec):
    ch=[('c0','TextColor'),('c1','FillColor'),('c2','BorderColor'),('c3','EdgeLightColor'),('c4','EdgeShadowColor'),('c5','EdgeFillColor')]
    one=D[(cls,part,1)]['c']; g=D[('Button',0,0)]['c']; base={}
    for (k,n),v in zip(ch,one):
        v=v.split()[1]
        if v!='-' and not (k in('c3','c4','c5')): base[n]=rgb(v)
    st={}
    for s in range(2,nstates(cls,part)+1):
        v=D[(cls,part,s)]['c']; x=v[0].split()[1]
        if x!='-' and v[0]!=one[0]: st[s]=rgb(x)
    return base,st
def margins(cls,part):
    v=D[(cls,part,1)]; r={}
    for i,n in((1,'SizingMargins'),(0,'ContentMargins')):
        m=v['m'][i].split()[1:]
        if m!=['-']: r[n]=', '.join(m)
    return r
def imgof(sec):
    b=block(sec)
    if not b: return None
    for l in L[b[0]:b[1]]:
        m=re.match(r'"\s*ImageFile\s*=\s*blue_(\w+)\.bmp',l)
        if m: return m[1]
def textstates(cls,part,sec,st):
    for s in range(1,nstates(cls,part)+1):
        n=secname(cls,part,s)
        if not n: continue
        if s in st: setvals(n,{'TextColor':st[s]},after=sec)
        elif block(n): 
            b=block(n); L[b[0]:b[1]]=[l for l in L[b[0]:b[1]] if not re.match(r'"\s*TextColor\s*=',l)]
def stateimg(cls,part,s,mask):
    i=rgba(D[(cls,part,s)]['bw'],D[(cls,part,s)]['bb']).copy()
    if mask: i[4:22,13:35]=i[13,9]; 
    return i
log=[]
def rects(i):
    "a picture that is only a few straight lines, as rectangles"
    H,W=i.shape[:2]; done=np.zeros((H,W),bool); o=[]
    for y in range(H):
        for x in range(W):
            if done[y,x]: continue
            c=tuple(int(v) for v in i[y,x]); w=1
            while x+w<W and not done[y,x+w] and tuple(i[y,x+w])==c: w+=1
            h=1
            while y+h<H and not done[y+h,x:x+w].any() and all(tuple(p)==c for p in i[y+h,x:x+w]): h+=1
            done[y:y+h,x:x+w]=True
            if c[3]: o.append((x,y,w,h,c))
    return o if len(o)<=8 else None
def box(cls,part,mask=False,name=None,fix=None):
    sec=secname(cls,part); v=D.get((cls,part,1))
    if not sec or v is None: log.append((cls,part,'no name')); return
    n=nstates(cls,part); W,H=map(int,v['true'][5:].split('x')); m1=v['m'][1].split()[1:]; base,st=colors(cls,part,sec); body=''; worst=0
    if m1==['-']: # plain border fill
        i=stateimg(cls,part,1,mask); e,c=i[13,0],i[13,24]
        vals=dict(BgType='BorderFill',**base,**margins(cls,part)) if c[3] else dict(BgType='None',**base,**margins(cls,part))
        if c[3]: vals.update(FillColor=rgb('%02x%02x%02x'%tuple(c[:3])),BorderColor=rgb('%02x%02x%02x'%tuple(e[:3])),BorderSize='1' if (e!=c).any() else '0')
        setvals(sec,vals,drop=('image.*','sizing.*','glyph.*','transparent'),after=CN.get(cls.lower(),cls)); textstates(cls,part,sec,st)
        for s in range(2,n+1):
            q=stateimg(cls,part,s,mask); nm=secname(cls,part,s)
            if nm and tuple(q[13,24])!=tuple(c) and q[13,24][3]: setvals(nm,dict(FillColor=rgb('%02x%02x%02x'%tuple(q[13,24][:3]))),after=sec)
            if nm and tuple(q[13,0])!=tuple(e) and q[13,0][3]: setvals(nm,dict(BorderColor=rgb('%02x%02x%02x'%tuple(q[13,0][:3]))),after=sec)
        return
    for s in range(1,n+1):
        i=stateimg(cls,part,s,mask); 
        if fix: i=fix(i,s)
        r=AS.best(i)
        if r is None or r[2]>24:
            q=rects(rgba(v['aw'] if s==1 else D[(cls,part,s)]['aw'],D[(cls,part,s)]['ab'])) if W*H<=120 and not mask else None
            if q is not None: body+=''.join(f' <rect x="{x}" y="{y+(s-1)*H}" width="{w}" height="{h}" {col(c)}/>\n' for x,y,w,h,c in q); worst=max(worst,0); continue
        if r is None: log.append((cls,part,s,'not a box')); return
        worst=max(worst,r[2]); body+=boxsvg(r[0],W,H,(s-1)*H)
    name=name or imgof(sec) or f'{cls.split("::")[-1].lower()}_{sec.split(".")[1].lower()}'; save(name,W,H*n,body)
    setvals(sec,dict(BgType='ImageFile',SizingType='Stretch',ImageLayout='Vertical',ImageCount=n,Transparent='True',**margins(cls,part),ImageFile=f'blue_{name}.bmp',**base),drop=('bordersize','minsize','borderonly','alphathreshold') if not mask else ('bordersize','minsize'),after=CN.get(cls.lower(),cls)); textstates(cls,part,sec,st)
    if worst>24: log.append((cls,part,f'max {worst}'))
NEWSIZE={}
def sizes(stem,n):
    if stem in NEWSIZE: return NEWSIZE[stem]
    r=[]
    for f in glob.glob(f'{SRC}/blue_{stem}_*.bmp'):
        m=re.fullmatch(re.escape(f'blue_{stem}_')+r'(\d+(x\d+)?px)\.bmp',os.path.basename(f))
        if m: w,h=struct.unpack('<ii',open(f,'rb').read(26)[18:26]); r.append((m[1],w,abs(h)//n))
    return sorted(r,key=lambda x:x[1])
def lsq(cls,part,s,cv,x0,y0,natural=False):
    "color of a glyph with known coverage over the background of that state"
    v=D[(cls,part,s)]; i=rgba(v['aw'],v['ab']) if natural else rgba(v['bw'],v['bb']); h,w=cv.shape; c=i[y0:y0+h,x0:x0+w].astype(float); m=cv>.35; out=cv==0
    if not m.any(): return None
    solid=c[cv>=.98]
    if len(solid)>=3 and (c[...,3][out]==255).mean()>.5:
        u,n=np.unique(solid,axis=0,return_counts=True)
        if n.max()>=len(solid)*.5:
            f=u[n.argmax()]; bg=np.median(c[...,:3][out&(c[...,3]==255)],axis=0); return None if np.abs(f[:3]-bg).max()<3 else tuple(int(x) for x in f)
    if (c[...,3][out]==255).mean()>.5: # on an opaque background
        bg=np.median(c[...,:3][out&(c[...,3]==255)],axis=0); a=cv[...,None]; f=((c[...,:3]-bg*(1-a))[m]*cv[m][:,None]).sum(0)/(cv[m]**2).sum()
        if np.abs(c[...,:3][m]-bg).max()<3: return None
        return tuple(int(x) for x in f.round().clip(0,255))+(255,)
    m=c[...,3]>60
    if not m.any(): return None
    f=(c[...,:3][m]*c[...,3][m][:,None]).sum(0)/c[...,3][m].sum(); a=(c[...,3][m]*cv[m]).sum()/max((cv[m]**2).sum(),1e-9); return tuple(int(x) for x in f.round())+(int(min(255,round(a))),)
def glyph(cls,part,stem,kind,params,cropw,croph,base,states=None,natural=False,extra=()):
    "params: shape in the coordinates of the centered crop; one shape for all states or {state: (kind, params)}"
    n=nstates(cls,part); Z=sizes(stem,n); x0,y0=(0,0) if natural else ((48-cropw)//2,(26-croph)//2); ctr=(D[(cls,part,1)]['aw'].shape[1]/2,D[(cls,part,1)]['aw'].shape[0]/2) if natural else (24-x0,13-y0); b=[z for z in Z if z[1]==base][-1]; res=[]
    for s in range(1,n+1):
        kp=params.get(s) if isinstance(params,dict) else (kind,params)
        if kp is None: res.append(None); continue
        gx,gy=GF.grid(cropw,croph); cv=GF.shape(kp[0],kp[1],cropw,croph,gx,gy); c=lsq(cls,part,s,cv,x0,y0,natural); res.append((kp,c) if c else None)
    for nm,w,h in Z:
        sc=w/base; body=''
        # keep the pixel grid of the centered drawing at the base size
        for s,r in enumerate(res):
            if r is None: continue
            (k,p),c=r; ox=(w/2 if w%2==0 or natural or w!=base else w/2+.5-0) ; oy=h/2
            if not natural and w==base: ox=24-(48-w)//2; oy=13-(26-h)//2
            body+=shp(k,p,c,sc,ox,s*h+oy,*ctr)
        save(f'{stem}_{nm}',w,h*n,body)
    return res

DPI=[96,120,144,192,240,288,384]
def dpisigns(cls,part,stem,w,h,n,extra={}):
    "pictures for every display scale: w x h at 96 DPI"
    NEWSIZE[stem]=[(f'{round(w*d/96)}px',round(w*d/96),round(h*d/96)) for d in DPI]; sec=secname(cls,part)
    v=dict(BgType='ImageFile',SizingType='TrueSize',ImageSelectType='Dpi',TrueSizeScalingType='Dpi',ImageLayout='Vertical',ImageCount=n,Transparent='True'); v.update(margins(cls,part)); v.pop('SizingMargins',None); v.update(extra)
    for i,(nm,_,_) in enumerate(NEWSIZE[stem]): v[f'ImageFile{i+1}']=f'blue_{stem}_{nm}.bmp'
    for i,d in enumerate(DPI): v[f'MinDpi{i+1}']=d
    for l in [l for l in L if l.lower().startswith('"['+sec.lower()+'(')]: # state sections with pictures of their own
        b=block(re.match(r'"\[([^\]]+)\]',l)[1]); L[b[0]:b[1]]=[x for x in L[b[0]:b[1]] if not re.match(r'"\s*(BgType|ImageFile\d*|ImageSelectType|TrueSizeScalingType|MinDpi\d*|ImageCount|SizingType|ImageLayout)\s*=',x,re.I)]
    setvals(sec,v,drop=('imagefile\\d*','mindpi\\d*','width','height','uniformsizing','bordersize','fillcolor','bordercolor','sizingmargins','filltype'),after=CN.get(cls.lower(),cls))
def stateboxes(cls,part,stem,states):
    "every state has its own picture; equal pictures are written once"
    seen={}; sec=secname(cls,part)
    if not block(sec): setvals(sec,dict(BgType="None"),after=CN.get(cls.lower(),cls))
    for s in states:
        v=D[(cls,part,s)]; W,H=map(int,v['true'][5:].split('x')); r=AS.best(rgba(v['bw'],v['bb'])); nm=secname(cls,part,s)
        if r is None: log.append((cls,part,s,'no box')); continue
        if r[2]>24: log.append((cls,part,s,f'max {r[2]}'))
        b=boxsvg(r[0],W,H,0)
        if b not in seen: seen[b]=f'{stem}_{nm.split("(")[1][:-1].lower()}'; save(seen[b],W,H,b)
        mg=v['m']; x={}
        for i,k in((1,'SizingMargins'),(0,'ContentMargins')):
            q=mg[i].split()[1:]
            if q!=['-']: x[k]=', '.join(q)
        setvals(nm,dict(BgType='ImageFile',SizingType='Stretch',ImageCount=1,Transparent='True',**x,ImageFile=f'blue_{seen[b]}.bmp'),drop=('bordersize','fillcolor','bordercolor','filltype'),after=sec)
def classbox(cls,part=0):
    i=rgba(D[(cls,0,0)]['bw'],D[(cls,0,0)]['bb']); e,c=i[13,0],i[13,24]; b=block(cls); txt=' '.join(L[b[0]:b[1]]) if b else ''
    setvals(CN.get(cls.lower(),cls),dict(BgType='BorderFill',FillType='Solid',FillColor=rgb('%02x%02x%02x'%tuple(c[:3])),BorderColor=rgb('%02x%02x%02x'%tuple(e[:3])),BorderSize=1 if tuple(e)!=tuple(c) else 0),drop=())
