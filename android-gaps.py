"""Which parts of Android do apps use that the Android layer doesn't have?

android-gaps.py <framework jar,jar,...> <api-versions.xml> <apk>...

An app is told the oldest Android version that it accepts (minSdkVersion). It uses everything that this version has
without asking, so each missing part is an error (NoSuchMethodError, NoClassDefFoundError) as soon as the app gets there.
api-versions.xml comes with the Android SDK: https://dl.google.com/android/repository/platform-35_r02.zip, folder data.
"""
import struct
import sys
import xml.etree.ElementTree as E
import zipfile
from collections import Counter, defaultdict

def uleb(b, p):
    r = s = 0
    while True:
        c = b[p]; p += 1; r |= (c & 127) << s; s += 7
        if c < 128: return r, p

class Dex:
    def __init__(self, b):
        self.b = b; h = struct.unpack_from('<14I', b, 0x38)
        (ns, os_, nt, ot, np_, op, nf, of, nm, om, nc, oc) = h[:12]
        self.S = []
        for i in range(ns):
            p = struct.unpack_from('<I', b, os_ + 4 * i)[0]; _, p = uleb(b, p); e = b.index(0, p); self.S.append(b[p:e].decode('utf-8', 'surrogatepass') if b[p:e].isascii() else b[p:e].decode('utf-8', 'replace'))
        self.T = [self.S[struct.unpack_from('<I', b, ot + 4 * i)[0]] for i in range(nt)]
        self.P = []
        for i in range(np_):
            _, r, a = struct.unpack_from('<III', b, op + 12 * i); args = []
            if a:
                n = struct.unpack_from('<I', b, a)[0]; args = [self.T[x] for x in struct.unpack_from(f'<{n}H', b, a + 4)]
            self.P.append('(' + ''.join(args) + ')' + self.T[r])
        self.F = [(self.T[c], self.S[n], self.T[t]) for c, t, n in (struct.unpack_from('<HHI', b, of + 8 * i) for i in range(nf))]
        self.M = [(self.T[c], self.S[n], self.P[t]) for c, t, n in (struct.unpack_from('<HHI', b, om + 8 * i) for i in range(nm))]
        self.C = {}
        for i in range(nc):
            c, acc, sup, inter, src, ann, data, st = struct.unpack_from('<8I', b, oc + 32 * i); ms, fs = set(), set(); ifs = []
            if inter:
                n = struct.unpack_from('<I', b, inter)[0]; ifs = [self.T[x] for x in struct.unpack_from(f'<{n}H', b, inter + 4)]
            if data:
                p = data; cnt = []
                for _ in range(4): v, p = uleb(b, p); cnt.append(v)
                for k in (0, 1):
                    idx = 0
                    for _ in range(cnt[k]): d, p = uleb(b, p); _, p = uleb(b, p); idx += d; fs.add(self.F[idx][1:])
                for k in (2, 3):
                    idx = 0
                    for _ in range(cnt[k]): d, p = uleb(b, p); _, p = uleb(b, p); _, p = uleb(b, p); idx += d; ms.add(self.M[idx][1:])
            self.C[self.T[c]] = (self.T[sup] if sup != 0xffffffff else None, ifs, ms, fs)

def dexes(path):
    z = zipfile.ZipFile(path)
    for n in z.namelist():
        if n.endswith('.dex') and '/' not in n: yield Dex(z.read(n))

fw = {}
for j in sys.argv[1].split(','):
    for d in dexes(j): fw.update({c: v for c, v in d.C.items() if c not in fw})

def has(cls, what, k, seen=None):
    if cls not in fw: return None
    sup, ifs, ms, fs = fw[cls]
    if what in (ms if k else fs): return True
    unknown = False
    for s in [sup] + ifs:
        if s:
            r = has(s, what, k)
            if r: return True
            unknown |= r is None
    return None if unknown else False

miss = defaultdict(set)
for apk in sys.argv[3:]:
    name = apk.split('/')[-1]; own = set(); D = list(dexes(apk))
    for d in D: own |= d.C.keys()
    for d in D:
        for t in d.T:
            t = t.lstrip('[')
            if t.startswith('Landroid/') and t not in fw and t not in own: miss['class', t].add(name)
        for k, L in ((1, d.M), (0, d.F)):
            for c, n, p in L:
                if c.startswith('Landroid/') and c in fw and c not in own and has(c, (n, p), k) is False: miss['method' if k else 'field', c + n + p if k else c + n].add(name)
R = E.parse(sys.argv[2]).getroot()
C = {}
for c in R.iter('class'):
    s = int(float(c.get('since', '1'))); C[c.get('name')] = (s, {m.get('name'): int(float(m.get('since', s))) for m in c if m.tag in ('method', 'field')}, [m.get('name') for m in c if m.tag in ('extends', 'implements')])
def level(cls, k):
    if cls not in C: return None
    s, m, up = C[cls]
    if k in m: return max(m[k], s)
    l = [x for x in (level(u, k) for u in up) if x]; return min(l) if l else None
def minsdk(apk):
    b = zipfile.ZipFile(apk).read('AndroidManifest.xml'); p = 8; ids = []
    while p < len(b):
        t, hs, sz = struct.unpack_from('<HHI', b, p)
        if t == 0x180: ids = struct.unpack_from(f'<{(sz - hs) // 4}I', b, p + hs)
        if t == 0x102:
            st, asz, cnt = struct.unpack_from('<HHH', b, p + hs + 8)
            for i in range(cnt):
                ns, nm, raw, vs, vt, v = struct.unpack_from('<IIIHHI', b, p + hs + st + i * asz)
                if nm < len(ids) and ids[nm] == 0x0101020c: return v
        p += sz
    return 1
ms = {p.split('/')[-1]: minsdk(p) for p in sys.argv[3:]}
sure = []
for (kind, what), apps in miss.items():
    cls, rest = (what[1:-1], None) if kind == 'class' else what[1:].split(';', 1)
    l = (C[cls][0] if cls in C else None) if kind == 'class' else level(cls, rest)
    hit = sorted(a for a in apps if l is not None and l <= ms[a])
    if hit: sure.append((len(hit), l, kind, what, hit))
sure.sort(key=lambda x: (-x[0], x[3]))
print('apps  since  what')
for n, l, kind, what, hit in sure: print(f'{n:4} {l:6}  {kind:6} {what}  [{", ".join(a[:-4] for a in hit)}]')
print(Counter(x[2] for x in sure), Counter(a for x in sure for a in x[4]).most_common(), file=sys.stderr)
