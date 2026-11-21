"""The OSD's actions, by key (plain data: ``neodesk osd`` lists them without loading anything else).

brightness-up/down   F1/F2     the screen
kbd-up/down          F5/F6     the keyboard backlight
media-previous, media-play-pause, media-next   F7-F9
mute, volume-down, volume-up                   F10-F12
show-brightness/kbd/volume/media   a card without a change (for testing)
"""

LIGHT_KEYS = {"brightness-up": 1, "brightness-down": -1}  # steps
KEYBOARD_KEYS = {"kbd-up": 1, "kbd-down": -1}
VOLUME_KEYS = ("volume-up", "volume-down", "mute")
MEDIA_KEYS = {"media-play-pause": "play-pause", "media-next": "next", "media-previous": "previous"}
SHOW = ("show-brightness", "show-kbd", "show-volume", "show-media")
ACTIONS = (*LIGHT_KEYS, *KEYBOARD_KEYS, *VOLUME_KEYS, *MEDIA_KEYS, *SHOW)
