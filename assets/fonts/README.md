# Embedded fonts

The fonts built into `catnipx64.efi` for the default theme (`catnip-ui`'s
`assets.rs`). They are made by `cargo xtask fonts` from fonts installed on
the build machine, and checked in so that a build needs neither the fonts
nor the tool.

| File | Made from | Used for |
| --- | --- | --- |
| `Inter-Regular.subset.ttf` | Inter 4.001, Regular (`Inter.ttc` face 0) | text |
| `Inter-SemiBold.subset.ttf` | Inter 4.001, SemiBold (`Inter.ttc` face 12) | titles, the selected entry |
| `NotoSansMono-Regular.subset.ttf` | Noto Sans Mono 2.014, Regular | details, the editor, the log |
| `fallback-10x20.psf` | the Noto Sans Mono subset, rasterised to a 10x20 cell | any text, if a TrueType font cannot be loaded |

Each TrueType font is cut down to the characters a boot menu shows: ASCII,
Latin-1 and Latin Extended-A, dashes, quotes and other punctuation, arrows,
box drawing, triangles, check marks and U+FFFD. Glyphs are renumbered,
hinting is dropped, and GPOS pair kerning becomes a `kern` table, the only
kerning `fontdue` reads. Loading the full fonts would cost about 50 ms of
the 300 ms first-frame budget.

To remake them (on Arch, from the `inter-font` and `noto-fonts` packages):

```sh
cargo xtask fonts
cargo xtask fonts --sans path/to/Inter.ttc --mono path/to/NotoSansMono-Regular.ttf
```

## Licences

Both fonts are under the SIL Open Font License 1.1, which allows them to be
embedded in and distributed with Catnip (GPL-3.0-or-later). The subsets and
the bitmap font are modified versions under the same licence. Neither font
declares a Reserved Font Name, and each subset keeps its font's `name` table
with the copyright and licence notices.

- Inter: Copyright 2016 The Inter Project Authors (https://github.com/rsms/inter).
  [LICENSE-Inter.txt](LICENSE-Inter.txt)
- Noto Sans Mono: Copyright 2022 The Noto Project Authors
  (https://github.com/notofonts/latin-greek-cyrillic).
  [LICENSE-NotoSansMono.txt](LICENSE-NotoSansMono.txt)

`../logo.png`, the cat in the header, is Catnip's own, rendered from
`../logo.svg` (the command is in that file), and under Catnip's licence.
