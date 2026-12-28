"""Interface fonts for Windows apps: free fonts under their own names, with the character widths and line heights
that Windows 11 reports (GetTextMetrics, GetCharWidthI). Input: measurements in fw_win.txt, dm_win.txt, aw_win.txt."""
import sys,os
from fontTools.ttLib import TTFont,newTable
from fontTools.varLib.instancer import instantiateVariableFont
A='../ab/'
H={};D={};AW={}
for l in open(A+'fw_win.txt',encoding='utf-8'):
    p=l.rstrip('\n').split('|')
    if len(p)==5: H[(p[0],int(p[1]))]=[tuple(map(int,x.split(','))) for x in p[4][2:].split()]
for l in open(A+'dm_win.txt',encoding='utf-8'):
    p=l.rstrip('\n').split('|'); D[(p[0],int(p[1]))]=(int(p[2]),[int(x) for x in p[3].split()],[int(x) for x in p[4].split()],[int(x) for x in p[5].split()],[int(x) for x in p[6].split()])
for l in open(A+'aw_win.txt',encoding='utf-8'):
    p=l.rstrip('\n').split('|'); AW[(p[0],int(p[1]))]={int(x.split(':')[0],16):int(x.split(':')[1]) for x in p[2].split()}
N='lib/liberation-narrow-fonts-ttf-1.07.6/LiberationSansNarrow-'
S4=['Regular','Bold','Italic','BoldItalic']; ST=['Regular','Bold','Italic','Bold Italic']
J=[('selawk',{},'Segoe UI',0,'NeoDesk UI','Regular'),('selawkb',{},'Segoe UI',1,'NeoDesk UI','Bold'),('selawksb',{},'Segoe UI Semibold',0,'NeoDesk UI Semibold','Regular'),('selawkl',{},'Segoe UI Light',0,'NeoDesk UI Light','Regular'),('selawksl',{},'Segoe UI Semilight',0,'NeoDesk UI Semilight','Regular'),
 ('LiberationSans-Regular',{},'Microsoft Sans Serif',0,'NeoDesk Dialog','Regular'),('DejaVuSansMono',{},'Lucida Console',0,'NeoDesk Console','Regular'),('Inconsolata-SemiExpanded',{},'Consolas',0,'NeoDesk Code','Regular'),('Inconsolata-SemiExpandedBold',{},'Consolas',1,'NeoDesk Code','Bold'),('archivoblack',{},'Arial Black',0,'NeoDesk Black','Regular'),
 ('comicrelief',{},'Comic Sans MS',0,'NeoDesk Comic','Regular'),('comicrelief-b',{},'Comic Sans MS',1,'NeoDesk Comic','Bold'),('gelasio',{'wght':400},'Georgia',0,'NeoDesk Book','Regular'),('gelasio',{'wght':700},'Georgia',1,'NeoDesk Book','Bold'),('gelasio-i',{'wght':400},'Georgia',2,'NeoDesk Book','Italic'),('gelasio-i',{'wght':700},'Georgia',3,'NeoDesk Book','Bold Italic')]
for i in range(4):
    J+= [('LiberationSans-'+S4[i],{},'Arial',i,'NeoDesk Sans',ST[i]),('LiberationSerif-'+S4[i],{},'Times New Roman',i,'NeoDesk Serif',ST[i]),('LiberationMono-'+S4[i],{},'Courier New',i,'NeoDesk Mono',ST[i]),(N+S4[i],{},'Arial Narrow',i,'NeoDesk Narrow',ST[i])]
os.makedirs('out',exist_ok=True)
for src,ax,win,s,fam,sty in J:
    f=TTFont(src+'.ttf' if '/' in src else f'dl/{src}.ttf')
    if ax: f=instantiateVariableFont(f,ax)
    u=f['head'].unitsPerEm; em,typo,wina,mac,und=D[(win,s)]; k=u/em; r=lambda x:round(x*k)
    aw=AW[(win,s)]; cm=f.getBestCmap(); hm=f['hmtx']; done={}; big=0; both=[c for c in cm if c in aw]
    diff=[c for c in both if abs(hm[cm[c]][0]-aw[c]*k)>1.01*max(k,1)]
    small=[c for c in diff if abs(hm[cm[c]][0]-aw[c]*k)<=0.06*u]
    if small:
        for c in small:
            g=cm[c]
            if g in done: continue
            a,l=hm[g]; n=r(aw[c]); done[g]=n; big=max(big,abs(n-a)/u); gl=f['glyf'][g] if 'glyf' in f else None; sh=(n-a)//2
            if gl is not None and gl.numberOfContours>0: gl.coordinates.translate((sh,0)); gl.recalcBounds(f['glyf']); hm[g]=(n,l+sh)
            else: hm[g]=(n,l)
        fixed=len(done)
    else: fixed=0
    o,h=f['OS/2'],f['hhea']; o.sTypoAscender,o.sTypoDescender,o.sTypoLineGap=map(r,typo); o.usWinAscent,o.usWinDescent=map(r,wina); h.ascent,h.descent=map(r,mac); h.lineGap=0
    b,i='Bold' in sty,'Italic' in sty; f['head'].macStyle=b|i<<1; o.fsSelection=(o.fsSelection&~0x61)|(i|b<<5 or 0x40); o.usWeightClass=700 if b else {'NeoDesk UI Semibold':600,'NeoDesk UI Light':300,'NeoDesk UI Semilight':350}.get(fam,400)
    t=newTable('VDMX'); t.version=1; t.numRatios=1; t.numRecs=1; t.ratRanges=[{'bCharSet':1,'xRatio':0,'yStartRatio':0,'yEndRatio':0,'groupIndex':0}]; t.groups=[{p+1:(a,-d) for p,(a,d) in enumerate(H[(win,s)])}]; f['VDMX']=t
    full=fam if sty=='Regular' else f'{fam} {sty}'; ps=full.replace(' ','')
    nm=f['name']; lic={i:nm.getDebugName(i) for i in (0,13,14)}; nm.names=[]
    for i,v in {0:lic[0],1:fam,2:sty,3:'NeoDesk;'+ps,4:full,5:'Version 1.000',6:ps,10:'Free font with the widths and line heights that Windows apps expect',13:lic[13],14:lic[14]}.items():
        if v: nm.setName(v,i,3,1,0x409); 
    for x in ('DSIG','hdmx','LTSH','STAT','MVAR'):
        if x in f: del f[x]
    f.save(f'out/{ps}.ttf'); print(f"{ps:26} for {win} {ST[s]:12} shared characters {len(both):5}, other width {len(diff):4}, set {len(small):4} (largest change {big:.3f} em), left {len(diff)-len(small)}: {''.join(chr(c) for c in diff if c not in small and c<0x250)[:30]}")
