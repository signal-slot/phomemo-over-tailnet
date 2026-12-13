# The font

`font24.bin` is made by `phomemo mkfont` (`crates/phomemo-cli`) from three bitmap fonts of the X
Window System, taken unchanged from the X.Org releases `font-jis-misc-1.0.4`
and `font-sony-misc-1.0.4` (https://www.x.org/releases/individual/font/):

- `jiskan24.bdf`: JIS X 0208, 24 x 24 dots, "from JIS X 9052-1983, by
  permission to use" (`COPYING.jis`).
- `12x24.bdf` and `12x24rk.bdf`: ISO 8859-1 and the half-width katakana,
  12 x 24 dots, Copyright 1987, 1988 Sony Corp. (`COPYING.sony`).

The glyphs are not under this repository's MIT licence: the two notices in
this directory apply to them.
