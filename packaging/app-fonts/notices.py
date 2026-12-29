"""Copyright and license of every free font that build.py and dings.py read, for the package's license folder."""
import os, sys
from fontTools.ttLib import TTFont
from build import FONTS, notice
from dings import UNICODE
from styles import STYLES

sys.stdout.reconfigure(encoding="utf-8", newline="\n")
print("The NeoDesk fonts are made from these fonts. The full license texts are next to this file.\n")
used = {source if isinstance(source, str) else source[0] for job in STYLES for source in job["sources"]} | set(UNICODE)
for name in sorted(os.listdir(FONTS)):
    if name in used or (name.startswith("FluentSystemIcons") and name.endswith(".ttf")):
        names = TTFont(os.path.join(FONTS, name), lazy=True)["name"]
        fluent = name.startswith("FluentSystemIcons")
        owner = "Copyright (c) 2020 Microsoft Corporation" if fluent else notice(names, 0).split("\n")[0]
        terms = "MIT License" if fluent else notice(names, 13).split("\n")[0]
        assert owner and terms, f"{name} doesn't say who made it or how it is licensed"
        print(f"{name}\n  {owner}\n  {terms}\n  {notice(names, 14)}".rstrip() + "\n")
