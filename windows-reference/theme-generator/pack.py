import json,os,re
r=json.load(open('out/report.json')); t=open('out/aero.msstyles/aero.rc.body').read(); os.remove('out/aero.msstyles/aero.rc.body')
used={x.lower() for x in re.findall(r'(?m)^"\s*(?:Glyph)?ImageFile\d*\s*=\s*blue_(\w+)\.bmp',t)}
print('used but no picture:',sorted(u for u in used if u not in {x.lower() for x in r['written']} and not os.path.exists(f'th/aero.msstyles/blue_{u}.bmp'))); print('written, not used:',[x for x in r['written'] if x.lower() not in used])
for n in r['new']:
    if f'"blue_{n}.bmp"' in t and f'BITMAP "blue_{n}.bmp"' in t: continue
    t=t.rstrip('\n')+f'\n\n/* @makedep: blue_{n}.bmp */\nBLUE_{n.upper()}_BMP BITMAP "blue_{n}.bmp"\n'
open('out/aero.msstyles/aero.rc','w',newline='\n').write(t)
m=open('th/aero.msstyles/Makefile.in').read(); L=m.rstrip('\n').split('\n'); src=[l.strip(' \t\\') for l in L[L.index('SOURCES = \\')+1:]]
src=sorted(set(src)|{f'blue_{n}.svg' for n in r['new']}); src.remove('aero.rc'); L=L[:L.index('SOURCES = \\')+1]+['\t'+x+(' \\' if i<len(src) else '') for i,x in enumerate(['aero.rc']+src)]
open('out/aero.msstyles/Makefile.in','w',newline='\n').write('\n'.join(L)+'\n'); print(len(src))
