import re,json
H=''.join(open(f,encoding='utf-8',errors='replace').read() for f in('th/vsstyle.h','th/vssym32.h')); H=re.sub(r'/\*.*?\*/','',H,flags=re.S); C={}
for m in re.finditer(r'enum\s*\w*\s*\{(.*?)\}',H,re.S):
    v=0
    for e in m[1].split(','):
        e=e.strip()
        if not e: continue
        n,_,x=e.partition('='); n=n.strip(); x=x.strip(); v=(int(x,0) if re.fullmatch(r'(0x)?[0-9a-fA-F]+',x) else C.get(x,0)) if x else v; C[n]=v; v+=1
for m in re.finditer(r'#define\s+(\w+)\s+(\d+)\s*$',H,re.M): C.setdefault(m[1],int(m[2]))
s=open('th/stylemap.c').read(); maps={}
for m in re.finditer(r'static const MSSTYLES_CLASS_MAP (\w+)\[\] = \{(.*?)\n\};',s,re.S):
    maps[m[1]]=[(C.get(a,-1),int(b) if b.isdigit() else C.get(b,-1),n) for a,b,n in re.findall(r'\{\s*(\w+)\s*,\s*(\w+)\s*,\s*L"(\w*)"',m[2])]
cl=re.findall(r'\{\s*(\w+)\s*,\s*L"([^"]*)"\s*\}',s)
R={b.lower():maps.get(a,[]) for a,b in cl}; json.dump(R,open('names.json','w'))
print(len(C),R['button'][:5],'unknown:',sum(1 for v in R.values() for x in v if -1 in x[:2]))
