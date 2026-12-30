# Fonts for Windows apps

Windows apps ask for the fonts of Windows by name, and lay out their windows by the widths and line heights of these fonts. This folder makes free fonts that answer to those names with the same sizes: 272 files, one for every style of every font that comes with Windows 11, and of the common fonts of Microsoft Office (Arial Narrow, Book Antiqua, Bookman Old Style, Century, Century Gothic, Garamond, Wingdings 2 and 3). The package `app-fonts-neodesk` installs them.

| What a stand-in shares with the Windows font | Checked by `check.py` |
|---|---|
| the width of every character, at every size | all up to 254 pixels |
| line height at every size from 1 to 255 pixels, and the size of the letters for a line of a given height | all, and at which sizes the font has a table for it |
| line height for browsers, superscript and subscript, slope of italics, underline and strikeout, x-height, average width, character sets | all but x-height and average width |
| where the width of a letter comes from that Windows makes bold itself (`sizes.py` tells about it) | all |
| kerning pairs and joined letters (`fi`, `ffl`) | |
| the box for a character that the font doesn't have | all |
| thickness of the strokes, as far as the free font allows | |

The letters themselves come from free fonts that look alike. **No outline, hint, or table is copied from a Windows font.** The input is only what Windows reports to any program that asks for the size of its text (`GetTextMetrics`, `GetCharWidth`, `GetGlyphOutline` with `GGO_METRICS`, `GetKerningPairs`, `ScriptPlace`).

## Names

The fonts have names of their own (`NeoDesk UI`), and that is how Linux apps get them: `60-neodesk-windows-fonts.conf` tells fontconfig which one to take for `Segoe UI`. A font of that name that the user installed comes first. The emoji are not among them: Linux apps have Noto Color Emoji, and would take some pictures from here if the font were in the same folder. So it is in `/usr/share/app-fonts-neodesk/wine`, only for Windows apps.

Many Windows programs open the font files themselves and look for the name in them, or go through DirectWrite, which does the same. So NeoDesk makes a second set for them, once per user, in `~/.local/share/neodesk/compat/windows/.app-fonts`: the same fonts with the names that they have on Windows (`crates/neodesk-compat/src/font_names.rs`). Each app gets them as `C:\Windows\Fonts\segoeui.ttf` and so on. On btrfs all apps together need the space once.

The maker's mark `NEOD` in the files tells NeoDesk and Wine that they are stand-ins. A real font always wins.

## Files

| | |
|---|---|
| `styles.py` | which free font stands in for which Windows font |
| `build.py` | makes the text fonts, with `target.py` (what Windows reports about a font), `source.py` (the outlines of a free font), `fit.py` (brings them to the sizes of the Windows font), and `features.py` (marks, joined letters, kerning), and `sizes.py` (line heights and widths at single sizes) |
| `dings.py` | makes the picture fonts: Wingdings 1 to 3, Webdings, the two icon fonts with `icons.py`, and the emoji for text; it fails if an icon that Microsoft documents has no picture |
| `emoji.py` | puts the color emoji into the font for Segoe UI Emoji, from the pictures of Microsoft's Fluent Emoji; couples, families, and handshakes are put together from single persons and hands; country flags are two letters, as on Windows |
| `check.py` | compares the finished fonts with Windows; the package isn't built if one differs |
| `table.py` | writes `fonts.txt`, from which NeoDesk gives Windows apps their fonts, and `data/os/fontconfig/60-neodesk-windows-fonts.conf` for Linux apps |
| `notices.py` | writes the list of the free fonts with their copyright and license |
| `common.py` | what the scripts share |
| `measured/` | what Windows 11 reported |
| `measure/` | the programs that asked it, one for each file in `measured/` (`emoji.html` adds the last column to what `emoji.c` writes, and `lines.py` works out from what `lines.c` writes how a font gets its line heights and widths) |
| `map/` | which picture belongs to which character, and the names and files of the fonts on Windows (`fontnames.txt` is from `measure/names.c`: full name, PostScript name, typographic family and style; the last two, DirectWrite's family and style, are only there for the styles that it doesn't recognize) |

## Changes

- **Another free font, or another Windows font:** change `styles.py`, run `table.py`, build the package. A new Windows font has to be measured first: run the programs in `measure/` on Windows with its name. A light or semibold style often has a family name of its own (`Sitka Text Semibold`), and Windows cuts a name after 31 characters when a program asks for it (`Segoe UI Variable Display Semib`).
- **Try one font:** put the sources from `PKGBUILD` into one folder, then

  ```
  FONT_SOURCES=<folder> FONT_OUT=out python build.py "Segoe UI"
  ```

  `build.py` needs `fonttools`, `pyclipper`, and the program `ttfautohint`.

## Licenses

Every finished font keeps the license of the fonts it is made from. `COPYRIGHTS.txt` in the package lists them, and the full texts are next to it. Selawik, Liberation, Source, and other names are reserved by their licenses, so changed fonts have names of their own (`NeoDesk …`). Only the DejaVu fonts, whose license allows it, are combined with fonts under another license. The emoji are pictures under the MIT License, and seven under the Apache License 2.0.
