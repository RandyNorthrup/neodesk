import re,collections
def R(f):
    d=collections.defaultdict(set)
    for l in open(f,errors='replace'):
        m=re.match(r'(Q\d view \d) at \d+,\d+ (.*)',l.strip())
        if m: d[m[1]].add(m[2])
    return d
W,N=R('mch_win.txt'),R('mch_nd.txt')
for k in W:
    a,b=W[k]-N[k],N[k]-W[k]
    print(k,len(W[k]),'missing',len(a),'extra',len(b))
    for x in sorted(a)[:4]: print('   W',x)
    for x in sorted(b)[:4]: print('   N',x)
