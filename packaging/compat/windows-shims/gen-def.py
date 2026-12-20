#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Generate a forwarder-only ole32.def from a Wine builtin ole32.dll (pure stdlib, zero deps)."""

import pathlib
import struct
import sys

PE32_PLUS_MAGIC = 0x20B
PE32_PLUS_DD_OFFSET = 112
PE32_DD_OFFSET = 96
MIN_ARGS = 3


def read_cstr(buf: bytes, off: int) -> str:
    """Read an ASCII NUL-terminated string starting at byte offset `off`."""
    end = buf.find(b"\x00", off)
    if end < 0:
        end = len(buf)
    return buf[off:end].decode("ascii", errors="ignore")


def parse_pe_exports(path: pathlib.Path) -> list[tuple[str, str | None]]:
    """Parse named PE/PE32+ exports and forwarder targets from `path`."""
    data = path.read_bytes()
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe_off : pe_off + 4] != b"PE\x00\x00":
        msg = f"{path} is not a valid PE binary"
        raise ValueError(msg)
    num_sec = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    dd_off = opt_off + (PE32_PLUS_DD_OFFSET if magic == PE32_PLUS_MAGIC else PE32_DD_OFFSET)
    exp_rva, exp_sz = struct.unpack_from("<II", data, dd_off)

    sec_off = opt_off + opt_sz
    secs: list[tuple[int, int, int]] = []
    for i in range(num_sec):
        o = sec_off + i * 40
        vsize, vaddr, rsize, roff = struct.unpack_from("<IIII", data, o + 8)
        secs.append((vaddr, max(vsize, rsize), roff))

    def rva_to_off(rva: int) -> int:
        for va, sz, ro in secs:
            if va <= rva < va + sz:
                return ro + (rva - va)
        err = f"RVA 0x{rva:x} not in any section"
        raise ValueError(err)

    eo = rva_to_off(exp_rva)
    _, _, _, _, _, _num_funcs, num_names, funcs_rva, names_rva, ords_rva = struct.unpack_from("<IIIIIIIIII", data, eo)
    funcs_off = rva_to_off(funcs_rva)
    names_off = rva_to_off(names_rva)
    ords_off = rva_to_off(ords_rva)

    out: list[tuple[str, str | None]] = []
    for i in range(num_names):
        name_rva = struct.unpack_from("<I", data, names_off + i * 4)[0]
        ord_idx = struct.unpack_from("<H", data, ords_off + i * 2)[0]
        func_rva = struct.unpack_from("<I", data, funcs_off + ord_idx * 4)[0]
        name = read_cstr(data, rva_to_off(name_rva))
        fwd = read_cstr(data, rva_to_off(func_rva)) if exp_rva <= func_rva < exp_rva + exp_sz else None
        out.append((name, fwd))
    return out


def main() -> None:
    """Emit a module-definition `.def` forwarding ole32 exports to `ole32_wine`."""
    if len(sys.argv) < MIN_ARGS:
        usage = "usage: gen-def.py <ole32.dll> <out.def>"
        raise SystemExit(usage)
    src = pathlib.Path(sys.argv[1])
    out = pathlib.Path(sys.argv[2])
    override = {"CoRegisterActivationFilter", "DllGetActivationFactory"}
    lines = ["LIBRARY ole32.dll", "EXPORTS"]
    seen = set()
    for name, fwd in parse_pe_exports(src):
        if not name or name in seen:
            continue
        seen.add(name)
        if name in override:
            lines.append(f"  {name}")
        elif fwd:
            lines.append(f"  {name} = {fwd}")
        else:
            lines.append(f"  {name} = ole32_wine.{name}")
    lines.extend(f"  {name}" for name in sorted(override) if name not in seen)
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    sys.stdout.write(f"{len(lines) - 2} exports written to {out}\n")


if __name__ == "__main__":
    main()
