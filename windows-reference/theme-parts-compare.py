import re,sys,numpy as np
from collections import OrderedDict,Counter
hdr=open('vss.txt').read() if False else ''
def load(t,b):
    raw=np.memmap(b,np.uint8,'r'); D=OrderedDict()
    for l in open(t,encoding='utf-8',errors='replace'):
        if not l.startswith('P|'): continue
        f=l.strip().split('|'); k=(f[1],int(f[2]),int(f[3])); a=[int(x) for x in f[-2].split()[1:]]; q=[int(x) for x in f[-1].split()[1:]]
        g=lambda W,H,o: np.array(raw[o:o+W*H*3]).reshape(H,W,3).astype(int) if W else None
        D[k]=dict(true=f[4],mn=f[5],m=f[6:8],c=f[8:14],font=f[14],aw=g(a[0],a[1],a[2]),ab=g(a[0],a[1],a[3]),bw=g(q[0],q[1],q[2]),bb=g(q[0],q[1],q[3]))
    # drop states that only repeat state 1 (undefined states)
    out=OrderedDict()
    for k,v in D.items():
        one=D.get((k[0],k[1],1))
        if k[2]>1 and one is not None and all((x is None and y is None) or (x is not None and y is not None and x.shape==y.shape and (x==y).all()) for x,y in ((v[z],one[z]) for z in('aw','ab','bw','bb'))) and v['c']==one['c']: v['dup']=1
        out[k]=v
    return out
if __name__=='__main__':
    W,N=load('th_win.txt','th_win.bin'),load('th_nd.txt','th_nd.bin')
    cls=OrderedDict()
    for k,v in W.items():
        if v.get('dup') and N.get(k,{}).get('dup',1): continue
        r=cls.setdefault(k[0],Counter()); r['parts/states']+=1; n=N.get(k)
        if n is None: r['missing']+=1; continue
        r['pixels']+= int(not((v['bw']==n['bw']).all() and (v['bb']==n['bb']).all())); r['size']+=int(v['true']!=n['true'] or v['mn']!=n['mn']); r['margins']+=int(v['m']!=n['m']); r['colors']+=int(v['c']!=n['c']); r['same']+=int((v['bw']==n['bw']).all() and (v['bb']==n['bb']).all() and v['true']==n['true'] and v['m']==n['m'])
    print(f"{'class':24}{'states':>7}{'same':>6}{'missing':>8}{'pixels':>7}{'size':>6}{'marg':>6}{'color':>6}"); T=Counter()
    for c,r in cls.items():
        print(f"{c:24}{r['parts/states']:7}{r['same']:6}{r['missing']:8}{r['pixels']:7}{r['size']:6}{r['margins']:6}{r['colors']:6}"); T+=r
    print(dict(T))
