# Patched dependencies

Copies of crates with fixes Catnip needs before they are released upstream,
used in place of the crates.io release through `[patch.crates-io]` in
`Cargo.toml` and `fuzz/Cargo.toml`. Each keeps its own licence, style and
lints (they are outside the workspace). Every change is marked with a
`Catnip:` comment. When a release carries the fix, delete the copy and the
`[patch]` entries.

## minipng 1.0.0

From crates.io (https://github.com/pommicket/minipng), 0BSD. Only
`Cargo.toml` (trimmed to the library), `README.md` and `src/lib.rs` are
kept.

- **Over-subscribed Huffman codes.** A new `HuffmanTable::check_code_lengths`
  refuses code lengths that do not fit (Kraft sum over 1) with
  `Error::BadHuffmanDict`, before each table is built. (Not a `Result` from
  `from_code_lengths`: unoptimised builds then copy the 3 KB table through
  each `?`, which overflowed the firmware stack of a chainloaded Catnip in
  the QEMU menu test.) Before, such a code was not prefix-free:
  `assign` met a leaf where it expected a tree node, which is a
  `debug_assert!` in debug builds and an out-of-bounds index, so a panic, in
  release builds; the code numbers could also overflow `u16`. minipng aims
  for no panics. Found by Catnip's `image` fuzz target; the PNG is in
  `fuzz/seeds/image/huffman-oversubscribed.png`.
- **Too many code lengths.** `read_dynamic_huffman_dictionary` now refuses
  a block declaring more than 286 literal/length or 30 distance codes, as
  zlib does. The 5-bit counts can say 288 and 32, and the 318-entry
  `code_lengths` array was then indexed out of bounds: a panic. Found by the
  same fuzz target; the PNG is in `fuzz/seeds/image/too-many-codes.png`.

Even so, unoptimised minipng needs about 77 KiB of stack to decode a PNG,
which a chain of five debug Catnips in QEMU could not spare: the workspace
builds it optimised in the dev profile too (`Cargo.toml`), which brings it
to about 28 KiB.

## Not patched: fontdue 0.9.5

fontdue is used as released. The two faults the `font` fuzz target found
are kept away from it by `crates/catnip-ui/src/font.rs` instead, before it
sees the font or the glyph: a full name that is not valid UTF-16 (fontdue
decodes it unchecked: a panic, or an invalid `char` without overflow
checks), and glyphs far larger than their size (its rasteriser indexes its
buffer unchecked with `f32` arithmetic, which loses precision past 2^24
cells and wrote out of bounds). Both are worth reporting upstream; the
fonts are in `fuzz/seeds/font/`.
