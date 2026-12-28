import re,sys
def rd(f):
    r=[]
    for l in open(f,encoding='utf-8',errors='replace').read().replace('\r','').split('\n'):
        l=re.sub(r' capture \S+( active \S+)?','',l); l=l.replace('SysDateTimePick32','P'); l=re.sub(r' cs \w+','',l); l=re.sub(r' N-12(?!\d)','',l); r.append(l.strip())
    return r
tot=0
for t in sys.argv[1:]:
    a,b=rd(t+'_win.txt'),rd(t+'_nd.txt'); n=0; out=[]
    for i in range(max(len(a),len(b))):
        x=a[i] if i<len(a) else '<none>'; y=b[i] if i<len(b) else '<none>'
        if x!=y: n+=1; out+=['W '+x[:330],'N '+y[:330]]
    print('==',t,len(a),'lines,',n,'differ'); print('\n'.join(out[:int(__import__("os").environ.get("N","24"))])); tot+=n
print('total',tot)
