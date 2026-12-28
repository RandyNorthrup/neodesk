import gi,sys
gi.require_version('Gtk','4.0'); from gi.repository import Gtk,GLib,Gdk
mode,style,hm=sys.argv[1:4]; S=[7+0.25*i for i in range(33)]; FAM=('Selawik','Adwaita Sans','Noto Sans')
def act(a):
    s=Gtk.Settings.get_default()
    if mode=='show':
        print({k:s.get_property(k) for k in ('gtk-font-rendering','gtk-xft-hinting','gtk-xft-hintstyle','gtk-hint-font-metrics','gtk-xft-dpi','gtk-xft-antialias')}); a.quit(); return
    s.set_property('gtk-font-rendering',Gtk.FontRendering.MANUAL if mode=='manual' else Gtk.FontRendering.AUTOMATIC); s.set_property('gtk-xft-hinting',1); s.set_property('gtk-xft-hintstyle',style); s.set_property('gtk-hint-font-metrics',hm=='1')
    w=Gtk.ApplicationWindow(application=a,title='tt'); f=Gtk.Fixed(); f.add_css_class('bg'); w.set_decorated(False); css='.bg{background:#000;}'
    for k,z in enumerate(S):
        for c,fam in enumerate(FAM):
            l=Gtk.Label(label='T'); l.add_css_class('s%d%d'%(k,c)); css+='.s%d%d{color:#fff;font-family:"%s";font-size:%.2fpt;}'%(k,c,fam,z); f.put(l,10+c*40,10+k*28)
    p=Gtk.CssProvider(); p.load_from_string(css); Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(),p,900); w.set_child(f); w.present()
    def shot():
        r=w.get_native().get_renderer(); pa=Gtk.WidgetPaintable.new(f); W,H=pa.get_intrinsic_width(),pa.get_intrinsic_height(); sn=Gtk.Snapshot(); pa.snapshot(sn,W,H); t=r.render_texture(sn.to_node(),None)
        d=Gdk.TextureDownloader.new(t); d.set_format(Gdk.MemoryFormat.R8G8B8A8); b,st=d.download_bytes(); b=b.get_data(); out=[]
        for c in range(3):
            bad=[]
            for k,z in enumerate(S):
                rows=[[b[y*st+x*4] for x in range(10+c*40,40+c*40)] for y in range(10+k*28,36+k*28)]
                ink=[r for r in rows if max(r)>60]
                if not ink or max(sum(v>90 for v in r) for r in ink[:2])<4: bad.append('%g'%z)
            out.append(FAM[c]+': '+(' '.join(bad) or 'all good'))
        print(mode,style,'metrics',hm,'|',' | '.join(out),flush=True); a.quit()
    GLib.timeout_add(500,shot)
a=Gtk.Application(application_id='x.y.t%s%s%s'%(mode,style,hm)); a.connect('activate',act); a.run([])
