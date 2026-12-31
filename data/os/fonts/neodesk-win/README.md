# Fonts for Windows apps

Free fonts with the character widths and line heights that Windows 11 reports, so dialogs and text have the same size as on Windows.

| Windows asks for | Font here | Made from | License |
|---|---|---|---|
| Segoe UI | NeoDesk UI | Selawik | OFL |
| Segoe UI Semibold | NeoDesk UI Semibold | Selawik Semibold | OFL |
| Segoe UI Light | NeoDesk UI Light | Selawik Light | OFL |
| Segoe UI Semilight | NeoDesk UI Semilight | Selawik Semilight | OFL |
| Microsoft Sans Serif, MS Shell Dlg | NeoDesk Dialog | Liberation Sans | OFL |
| Arial | NeoDesk Sans | Liberation Sans | OFL |
| Times New Roman | NeoDesk Serif | Liberation Serif | OFL |
| Courier New | NeoDesk Mono | Liberation Mono | OFL |
| Consolas | NeoDesk Code | Inconsolata Semi Expanded | OFL |
| Lucida Console | NeoDesk Console | DejaVu Sans Mono | Bitstream Vera license |
| Arial Black | NeoDesk Black | Archivo Black | OFL |
| Arial Narrow | NeoDesk Narrow | Liberation Sans Narrow 1.07.6 | GPL 2 with font exception |
| Georgia | NeoDesk Book | Gelasio | OFL |
| Comic Sans MS | NeoDesk Comic | Comic Relief | OFL |
| emoji in one color | NeoDesk Emoji | Noto Emoji Regular | OFL |

Most Windows apps draw text with GDI, which cannot use color fonts. NeoDesk Emoji is the normal weight of the variable font [Noto Emoji](https://github.com/google/fonts/tree/main/ofl/notoemoji) (`fonttools varLib.instancer NotoEmoji.ttf wght=400`) with another name, nothing else is changed. It is in the folder `wine`, which only the package `wine-neodesk` installs: Linux apps have color emoji, and there this font would take the place of other symbols.

What was changed in each of the other fonts:
- `VDMX` table with the line height for every size from 1 to 255 px, as measured on Windows 11 with `GetTextMetrics()`
- ascent, descent and line gap as on Windows
- widths of single characters that differed, up to 6% of the font size
- a new name. Selawik and Liberation are reserved names under the OFL, so changed versions need their own.

No outline, hint or table was copied from a Windows font. The input is only what Windows reports: `build/fw_win.txt` (widths and line heights), `build/dm_win.txt` (design metrics) and `build/aw_win.txt` (widths of all characters), made with the three small C programs next to them. `build/mk.py` makes the fonts from the originals (needs fonttools).

Licenses are in `licenses/`. Keep them with the fonts. Liberation Sans Narrow 1.07.6 has another license than the newer Liberation fonts (GPL 2 with font exception).
