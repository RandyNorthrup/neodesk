# apigap.py <api-versions.xml> <out.tsv> <framework dex/jar>... -- <apk>...
# Lists the framework methods, fields and classes that apps use and that the runtime lacks.
import sys,struct,zipfile,re,collections,xml.etree.ElementTree as ET
def uleb(b,o):
    r=s=0
    while True:
        c=b[o]; o+=1; r|=(c&127)<<s; s+=7
        if c<128: return r,o
class Dex:
    def __init__(s,b):
        s.b=b; u=lambda o,n:struct.unpack_from('<%dI'%n,b,o)
        (sn,so,tn,to,pn,po,fn,fo,mn,mo,cn,co)=u(56,12)
        st=[]
        for i in range(sn):
            o=u(so+4*i,1)[0]; _,o=uleb(b,o); e=b.index(b'\0',o); st.append(b[o:e].decode('utf-8','replace'))
        s.types=[st[x] for x in u(to,tn)] if tn else []
        protos=[]
        for i in range(pn):
            _,r,p=u(po+12*i,3); a=''
            if p:
                n=u(p,1)[0]; a=''.join(s.types[x] for x in struct.unpack_from('<%dH'%n,b,p+4))
            protos.append('('+a+')'+s.types[r])
        s.fields=[]
        for i in range(fn):
            c,t,n=struct.unpack_from('<HHI',b,fo+8*i); s.fields.append((s.types[c],st[n],s.types[t]))
        s.methods=[]
        for i in range(mn):
            c,p,n=struct.unpack_from('<HHI',b,mo+8*i); s.methods.append((s.types[c],st[n]+protos[p]))
        s.classes={}
        for i in range(cn):
            c,fl,sup,itf,src,an,data,sv=u(co+32*i,8); I=[]
            if itf:
                n=u(itf,1)[0]; I=[s.types[x] for x in struct.unpack_from('<%dH'%n,b,itf+4)]
            M=set(); F=set()
            if data:
                sf,o=uleb(b,data); nf,o=uleb(b,o); dm,o=uleb(b,o); vm,o=uleb(b,o)
                for n in (sf,nf):
                    x=0
                    for _ in range(n):
                        d,o=uleb(b,o); x+=d; _,o=uleb(b,o); F.add(s.fields[x][1]+':'+s.fields[x][2])
                for n in (dm,vm):
                    x=0
                    for _ in range(n):
                        d,o=uleb(b,o); x+=d; _,o=uleb(b,o); _,o=uleb(b,o); M.add(s.methods[x][1])
            s.classes[s.types[c]]=(None if sup==0xffffffff else s.types[sup],I,M,F)
def dexes(p):
    b=open(p,'rb').read()
    if b[:4]==b'dex\n': return [Dex(b)]
    z=zipfile.ZipFile(p); return [Dex(z.read(n)) for n in z.namelist() if re.fullmatch(r'classes\d*\.dex',n)]
def minsdk(p):  # binary manifest: attribute minSdkVersion (0x0101020c), type int
    b=zipfile.ZipFile(p).read('AndroidManifest.xml'); o=8; ids=[]; r=1
    while o<len(b):
        t,h,n=struct.unpack_from('<HHI',b,o)
        if t==0x180: ids=struct.unpack_from('<%dI'%((n-8)//4),b,o+8)
        if t==0x102:
            st,sz,cnt=struct.unpack_from('<HHH',b,o+24)
            for i in range(cnt):
                ns,nm,raw,_,_,ty,v=struct.unpack_from('<IIIHBBI',b,o+16+st+i*sz)
                if nm<len(ids) and ids[nm]==0x0101020c: r=v
        o+=n
    return r
a=sys.argv[3:]; k=a.index('--'); FW={}
for p in a[:k]:
    for d in dexes(p):
        for c,v in d.classes.items(): FW.setdefault(c,v)
root=ET.parse(sys.argv[1]).getroot(); API={}
for c in root.iter('class'):
    cs=int(c.get('since','1').split('.')[0]); rec={'since':cs,'sup':[],'m':{},'f':{}}
    for x in c:
        if x.tag in('extends','implements'): rec['sup'].append('L'+x.get('name')+';')
        elif x.tag=='method': rec['m'][x.get('name')]=int(x.get('since',str(cs)).split('.')[0])
        elif x.tag=='field': rec['f'][x.get('name')]=int(x.get('since',str(cs)).split('.')[0])
    API['L'+c.get('name')+';']=rec
def api(c,n,kind,seen=()):   # first level that has the member
    r=API.get(c)
    if not r or c in seen: return None
    if n in r[kind]: return max(r[kind][n],r['since'])
    v=[x for x in (api(s,n,kind,seen+(c,)) for s in r['sup']) if x]
    return max(min(v),r['since']) if v else None
def has(c,n,i,own):          # True/False, None when a parent is unknown
    todo=[c]; seen=set(); unk=False
    while todo:
        c=todo.pop()
        if c in seen: continue
        seen.add(c); v=own.get(c) or FW.get(c)
        if not v: unk=True; continue
        if n in v[i]: return True
        todo+= ([v[0]] if v[0] else ['Ljava/lang/Object;'] if c!='Ljava/lang/Object;' else [])+v[1]
    return False
out=collections.defaultdict(dict)
for p in a[k+1:]:
    app=p.split('/')[-1][:-4]
    try: ds=dexes(p); m=minsdk(p)
    except Exception as e: print('SKIP',app,repr(e)); continue
    own={}
    for d in ds: own.update(d.classes)
    n=0
    for d in ds:
        for c,name in d.methods:
            if c in own or c not in API: continue
            l=api(c,name,'m')
            if l is None: continue
            if c not in FW: out[('class',c,'',API[c]['since'])][app]=m; continue
            if not has(c,name,2,own): out[('method',c,name,l)][app]=m; n+=1
        for c,name,t in d.fields:
            if c in own or c not in API: continue
            l=api(c,name,'f')
            if l and c in FW and not has(c,name+':'+t,3,own): out[('field',c,name,l)][app]=m
    print('%-34s min %2d  missing methods used: %4d, of these in every version it supports: %d'%(app,m,n,sum(1 for q,v in out.items() if q[0]=='method' and app in v and q[3]<=v[app])))
rows=[]
for (kind,c,n,l),apps in out.items():
    must=[x for x,m in apps.items() if l<=m]; rows.append((len(must),len(apps),kind,c[1:-1].replace('/','.'),n,l,' '.join(must),' '.join(apps)))
rows.sort(key=lambda r:(-r[0],-r[1],r[3],r[4]))
with open(sys.argv[2],'w') as f:
    f.write('must\tused\tkind\tclass\tmember\tsince\tapps_must\tapps_used\n')
    for r in rows: f.write('\t'.join(map(str,r))+'\n')
print(len(rows),'gaps;',sum(1 for r in rows if r[0]),'reachable without a version check')
