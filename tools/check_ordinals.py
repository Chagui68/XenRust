"""Compares the ordinal comments in the kernel dispatch with Xenia's export tables.

Usage: python tools/check_ordinals.py <xenia src/xenia/kernel dir>
Prints every match arm whose comment names a different function than Xenia's table.
"""
import re
import sys
from pathlib import Path

xenia = Path(sys.argv[1])
crate = Path(__file__).resolve().parent.parent / "crates" / "kernel" / "src"


def table(inc):
    names = {}
    for m in re.finditer(r"XE_EXPORT\(\w+,\s*0x([0-9A-Fa-f]+),\s*(\w+)", inc.read_text()):
        names[int(m.group(1), 16)] = m.group(2)
    return names


for rs, inc in [("xboxkrnl.rs", "xboxkrnl/xboxkrnl_table.inc"), ("xam.rs", "xam/xam_table.inc")]:
    names = table(xenia / inc)
    src = (crate / rs).read_text().splitlines()
    bad = 0
    for i, line in enumerate(src):
        m = re.match(r"\s*\|?\s*((?:0x[0-9A-F]{4}\s*\|?\s*)+)=>(.*)", line)
        if not m:
            continue
        ords = [int(o, 16) for o in re.findall(r"0x([0-9A-F]{4})", m.group(1))]
        comment = m.group(2)
        if "//" not in comment and i + 1 < len(src):
            comment = src[i + 1]
        got = re.findall(r"//\s*([A-Z][A-Za-z0-9_]+)", comment)
        if len(ords) != 1:
            continue
        want = names.get(ords[0], "?")
        if got and got[0] != want:
            bad += 1
            print(f"{rs}:{i+1}: 0x{ords[0]:04X} comment {got[0]} but Xenia says {want}")
    print(f"{rs}: {bad} mismatches")
