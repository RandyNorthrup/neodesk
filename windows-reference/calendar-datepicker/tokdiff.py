import sys,re
from dpcmp_ import rd
seen={}
for t in sys.argv[1:]:
    a,b=rd(t+'_win.txt'),rd(t+'_nd.txt')
    for i,(x,y) in enumerate(zip(a,b)):
        if x==y: continue
        # split into tokens "n=hit[...]" or words
        f=lambda s: re.findall(r'\S+=\w+\[[^\]]*\]|\S+',s)
        p,q=f(x),f(y); d=[(u,v) for u,v in zip(p,q) if u!=v]; k=' '.join(p[:3])
        if len(p)!=len(q): d.append(('len%d'%len(p),'len%d'%len(q)))
        print(t,i,k,'|',' ; '.join('%s <> %s'%z for z in d[:3]),'+%d'%max(0,len(d)-3))
