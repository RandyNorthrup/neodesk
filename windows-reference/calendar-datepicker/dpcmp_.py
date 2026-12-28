import re,sys
def rd(f):
    r=[]
    for l in open(f,encoding='utf-8',errors='replace').read().replace('\r','').split('\n'):
        l=re.sub(r' capture \S+( active \S+)?','',l); l=l.replace('SysDateTimePick32','P'); l=re.sub(r' cs \w+','',l); l=re.sub(r' N-12(?!\d)','',l); r.append(l.strip())
    return r
