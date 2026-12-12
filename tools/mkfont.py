#!/usr/bin/env python3
"""Makes crates/phomemo-core/font/font24.bin from X11 bitmap fonts.

    tools/mkfont.py jiskan24.bdf 12x24.bdf 12x24rk.bdf OUT

- jiskan24.bdf (font-jis-misc): JIS X 0208, 24 x 24 dots.
- 12x24.bdf (font-sony-misc): ISO 8859-1, 12 x 24 dots.
- 12x24rk.bdf (font-sony-misc): JIS X 0201, of which the half-width katakana
  are taken.

The file (little-endian):

    "PHF1", height, half width, full width, 0
    u16 half entries, u16 half glyphs, u16 full entries, u16 full glyphs
    half entries, then full entries: (u16 code point, u16 glyph), sorted
    half glyphs: height rows of 2 bytes; full glyphs: height rows of 3 bytes

Several code points may share a glyph (the wave dash and the full-width
tilde, for one).
"""

import struct
import sys

HEIGHT = 24


def bdf(path, width):
    """{encoding: rows} with each glyph placed in a `width` x HEIGHT cell."""
    glyphs = {}
    ascent = descent = None
    enc = bbx = rows = None
    for line in open(path, encoding="latin-1"):
        w = line.split()
        if not w:
            continue
        if w[0] == "FONT_ASCENT":
            ascent = int(w[1])
        elif w[0] == "FONT_DESCENT":
            descent = int(w[1])
        elif w[0] == "ENCODING":
            enc = int(w[1])
        elif w[0] == "BBX":
            bbx = [int(x) for x in w[1:5]]
        elif w[0] == "BITMAP":
            rows = []
        elif w[0] == "ENDCHAR":
            bw, bh, bx, by = bbx
            cell = [0] * HEIGHT
            top = ascent - (by + bh)  # rows above the glyph's box
            for i, r in enumerate(rows):
                y = top + i
                if 0 <= y < HEIGHT:
                    bits = int(r, 16) >> (len(r) * 4 - bw)  # the box's columns
                    cell[y] = (bits << (width - bw - bx)) & ((1 << width) - 1)
            glyphs[enc] = cell
            rows = None
        elif rows is not None:
            rows.append(w[0])
    assert ascent + descent == HEIGHT, (path, ascent, descent)
    return glyphs


# Code points that other encodings of JIS X 0208 (CP932) use for a character.
ALIASES = {
    0xFF5E: 0x301C,  # full-width tilde: wave dash
    0x2225: 0x2016,  # parallel to: double vertical line
    0xFF0D: 0x2212,  # full-width hyphen-minus: minus sign
    0xFFE0: 0x00A2,  # full-width cent sign
    0xFFE1: 0x00A3,  # full-width pound sign
    0xFFE2: 0x00AC,  # full-width not sign
    0x2015: 0x2014,  # horizontal bar: em dash
    0xFFE5: 0x00A5,  # full-width yen sign (when the font has it as U+00A5)
}


def main():
    kanji, latin, kana, out = sys.argv[1:5]
    full, half = {}, {}
    for enc, cell in bdf(kanji, 24).items():
        try:
            ch = bytes([(enc >> 8) | 0x80, (enc & 0xFF) | 0x80]).decode("euc_jp")
        except UnicodeDecodeError:
            continue
        if len(ch) == 1 and ord(ch) < 0x10000:
            full[ord(ch)] = cell
    for enc, cell in bdf(latin, 12).items():
        if 0x20 <= enc <= 0x7E or 0xA0 <= enc <= 0xFF:
            half[enc] = cell
    for enc, cell in bdf(kana, 12).items():
        if 0xA1 <= enc <= 0xDF:
            half[0xFF61 + enc - 0xA1] = cell
    # A character of ISO 8859-1 is printed half-width even where JIS X 0208
    # has it too (the multiplication sign, the degree sign).
    for cp in list(full):
        if cp in half:
            del full[cp]

    def table(glyphs):
        entries, cells, index = [], [], {}
        for cp in sorted(glyphs):
            index[cp] = len(cells)
            cells.append(glyphs[cp])
        for cp, to in ALIASES.items():
            if cp not in glyphs and to in glyphs:
                index[cp] = index[to]
        return sorted(index.items()), cells

    he, hc = table(half)
    fe, fc = table({cp: c for cp, c in full.items()})
    # An alias may point into the other table: give full-width aliases of
    # half-width characters up (they are rare and have no full-width shape).
    data = bytearray(b"PHF1" + bytes([HEIGHT, 12, 24, 0]))
    data += struct.pack("<HHHH", len(he), len(hc), len(fe), len(fc))
    for cp, g in he + fe:
        data += struct.pack("<HH", cp, g)
    for cell in hc:
        for r in cell:
            data += struct.pack(">H", r << 4)
    for cell in fc:
        for r in cell:
            data += r.to_bytes(3, "big")
    open(out, "wb").write(data)
    print(f"{out}: {len(he)} half-width, {len(fe)} full-width code points, {len(data)} bytes")


if __name__ == "__main__":
    main()
