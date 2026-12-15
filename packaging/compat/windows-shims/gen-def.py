#!/usr/bin/env python3
"""Generate a forwarder-only ole32.def from a Wine builtin ole32.dll (pure stdlib, zero deps)."""
import pathlib
import struct
import sys


def read_cstr(buf: bytes, off: int) -> str:
    end = buf.find(b"\x00", off)
    if end < 0:
        end = len(buf)
    return buf[off:end].decode("ascii", errors="ignore")


def parse_pe_exports(path: pathlib.Path) -> list[tuple[str, str | None]]:
    data = path.read_bytes()
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    assert data[pe_off : pe_off + 4] == b"PE\x00\x00"
    num_sec = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    dd_off = opt_off + (112 if magic == 0x20B else 96)
    exp_rva, exp_sz = struct.unpack_from("<II", data, dd_off)

    sec_off = opt_off + opt_sz
    secs = []
    for i in range(num_sec):
        o = sec_off + i * 40
        vsize, vaddr, rsize, roff = struct.unpack_from("<IIII", data, o + 8)
        secs.append((vaddr, max(vsize, rsize), roff))

    def rva_to_off(rva: int) -> int:
        for va, sz, ro in secs:
            if va <= rva < va + sz:
                return ro + (rva - va)
        raise ValueError(f"RVA 0x{rva:x} not in any section")

    eo = rva_to_off(exp_rva)
    _, _, _, _, _, num_funcs, num_names, funcs_rva, names_rva, ords_rva = struct.unpack_from("<IIIIIIIIII", data, eo)
    funcs_off = rva_to_off(funcs_rva)
    names_off = rva_to_off(names_rva)
    ords_off = rva_to_off(ords_rva)

    out: list[tuple[str, str | None]] = []
    for i in range(num_names):
        name_rva = struct.unpack_from("<I", data, names_off + i * 4)[0]
        ord_idx = struct.unpack_from("<H", data, ords_off + i * 2)[0]
        func_rva = struct.unpack_from("<I", data, funcs_off + ord_idx * 4)[0]
        name = read_cstr(data, rva_to_off(name_rva))
        fwd = None
        if exp_rva <= func_rva < exp_rva + exp_sz:
            fwd = read_cstr(data, rva_to_off(func_rva))
        out.append((name, fwd))
    return out


def main() -> None:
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
    for name in sorted(override):
        if name not in seen:
            lines.append(f"  {name}")
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{len(lines) - 2} exports written to {out}")


if __name__ == "__main__":
    main()
