"""Which symbols do the native libraries of the apps need that no library gives them? natscan.py <apk>..."""
import io, os, subprocess, sys, tempfile, zipfile
from collections import defaultdict
def syms(path):
    und, dfn, need = {}, set(), []
    for l in subprocess.run(['readelf', '-WsdD' if False else '-W', '--dyn-syms', '-d', path], capture_output=True, text=True).stdout.splitlines():
        p = l.split()
        if len(p) >= 8 and p[0].endswith(':') and p[0][:-1].isdigit():
            n = p[7].split('@')[0]
            if p[6] == 'UND': und[n] = p[4]
            else: dfn.add(n)
        elif '(NEEDED)' in l: need.append(l.split('[')[1].split(']')[0])
    return und, dfn, need
own = subprocess.run("pacman -Ql android-translation-layer-neodesk | awk '{print $2}' | grep '\\.so'", shell=True, capture_output=True, text=True).stdout.split()
sysd = set(); names = {}
for so in own:
    if os.path.isfile(so): u, d, n = syms(so); sysd |= d; names[os.path.basename(so)] = len(d)
print(len(own), 'libraries of the layer,', len(sysd), 'symbols')
for so in ('/usr/lib/libz.so', '/usr/lib/libGLESv2.so', '/usr/lib/libGLESv1_CM.so', '/usr/lib/libEGL.so', '/usr/lib/libvulkan.so', '/usr/lib/libstdc++.so', '/usr/lib/libc.so.6', '/usr/lib/libm.so.6', '/usr/lib/libgcc_s.so.1', '/usr/lib/libdl.so.2', '/usr/lib/libpthread.so.0', '/usr/lib/libOpenSLES.so.1', '/usr/lib/libopenxr_loader.so'):
    if os.path.exists(so): sysd |= syms(so)[1]
miss = defaultdict(set); lib = {}
for apk in sys.argv[1:]:
    z = zipfile.ZipFile(apk); L = [n for n in z.namelist() if n.startswith('lib/x86_64/') and n.endswith('.so')]
    if not L: print(apk.split('/')[-1], 'no x86_64 libraries', sorted({n.split('/')[1] for n in z.namelist() if n.startswith('lib/') and n.count('/') > 1})); continue
    with tempfile.TemporaryDirectory(dir='/home/tester/mb') as t:
        R = {}
        for n in L: p = os.path.join(t, os.path.basename(n)); open(p, 'wb').write(z.read(n)); R[os.path.basename(n)] = syms(p)
    have = set().union(*(r[1] for r in R.values()))
    for n, (u, d, need) in R.items():
        for s, b in u.items():
            if s and b != 'WEAK' and s not in have and s not in sysd and 'bionic_' + s not in sysd: miss[s].add((apk.split('/')[-1][:-4], n))
print(len(miss), 'symbols missing')
for s, a in sorted(miss.items(), key=lambda x: (-len({b[0] for b in x[1]}), x[0])): print(len({b[0] for b in a}), s, sorted({b[0].split('.')[-1] + ':' + b[1] for b in a})[:3])
