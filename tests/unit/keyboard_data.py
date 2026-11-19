"""A small XKB rules list and a user hyprland.lua for keyboard tests."""

LST = "! model\n  pc105  Generic\n\n! layout\n  us   English (US)\n  de   German\n  fr   French\n\n! option\n  x  y\n"
USER_LUA = """hl.monitor({ output = "" })
hl.bind("SUPER + Return", hl.dsp.exec_cmd("kitty"))
hl.bind("SUPER + R", hl.dsp.exec_cmd("papers"))  -- Reader
hl.bind("SUPER + left", hl.dsp.focus({ direction = "l" }))
hl.bind("SUPER + G", gba_overlay_toggle)
hl.bind("SUPER + E", hl.dsp.exec_cmd("notify-send \\"hi there\\""))
"""
