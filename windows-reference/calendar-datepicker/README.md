# Calendar and date picker, measured on Windows 11

Each `.c` file is a small test program and the `_win.txt` file next to it is its output on Windows 11, build 26300.

Build: `x86_64-w64-mingw32-gcc -O1 -w -o x.exe x.c -lgdi32 -luser32 -lcomctl32 -luxtheme`

| Programs | Call | Compare |
|---|---|---|
| `mc*` except `mcs` (calendar: keys, mouse, selection, notifications, grid information, layout, hit test) | `x.exe v6.manifest h > x_nd.txt` | `tokdiff.py x` prints only the lines that differ, `mchcmp.py` for `mch` |
| `dp*` (date picker: keys, typing, popup, focus, formats, sizes) | `x.exe v6.manifest x h > x_nd.txt` | `dpcmp.py x` |
| `mcs` (pictures of all states) | `mcs.exe v6.manifest mcs_nd s` | raw pictures in `mcs_nd.bin`, sizes and offsets in `mcs_nd.txt` |

The letter `h` runs the program on its own hidden desktop, so nothing appears on the screen. The programs use the current date for "today", so compare two runs from the same day.
