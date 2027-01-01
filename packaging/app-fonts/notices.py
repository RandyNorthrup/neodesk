"""Copyright and license of every free font and picture that the scripts read, for the package's license folder."""

import sys

from common import FONTS, notice
from fontTools.ttLib import TTFont
from icons import UNICODE
from styles import STYLES

INTRODUCTION = "The NeoDesk fonts are made from these fonts. The full license texts are next to this file.\n"
PICTURES = """The color emoji of NeoDeskUIEmoji.ttf are changed from these pictures:

Fluent Emoji
  Copyright (c) Microsoft Corporation.
  MIT License
  https://github.com/microsoft/fluentui-emoji

Noto Emoji (seven pictures: U+1FA89, U+1FA8F, U+1FABE, U+1FAC6, U+1FADC, U+1FADF, U+1FAE9)
  Copyright Google Inc.
  Apache License 2.0
  https://github.com/googlefonts/noto-emoji
"""


def main() -> None:
    """Print the notices of the fonts that are used."""
    used = {source.path for job in STYLES for source in job.sources} | set(UNICODE)
    text = [INTRODUCTION]
    for path in sorted(FONTS.glob("*.[ot]tf")):
        fluent = path.name.startswith("FluentSystemIcons")
        if path.name not in used and not fluent:
            continue
        names = TTFont(path, lazy=True)["name"]
        owner = "Copyright (c) 2020 Microsoft Corporation" if fluent else notice(names, 0).split("\n")[0]
        terms = "MIT License" if fluent else notice(names, 13).split("\n")[0]
        if not owner or not terms:
            sys.exit(f"{path.name} doesn't say who made it or how it is licensed")
        text.append(f"{path.name}\n  {owner}\n  {terms}\n  {notice(names, 14)}".rstrip() + "\n")
    text.append(PICTURES)
    sys.stdout.buffer.write(("\n".join(text) + "\n").encode())


if __name__ == "__main__":
    main()
