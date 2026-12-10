# no_std image and font crates for UEFI (M0 evaluation)

*2026-12-10, Rust 1.100.1, uefi 0.42.0, OVMF (edk2 x64) under QEMU/KVM*

DESIGN.md lists "missing `no_std` crates (PNG, fonts)" as a risk to evaluate in M0. All four candidates build, link and produce correct output in a real UEFI binary, so the risk is retired. Two findings shape M4.

## Method

A throwaway `no_std` UEFI binary (outside the workspace) embedded Liberation Sans Regular (410 KB TTF, ~2,600 glyphs) and a 64×48 RGBA PNG. Built for `x86_64-unknown-uefi` with the release profile from DESIGN.md (`opt-level = "s"`, LTO, `panic = "abort"`), booted with OVMF, and printed its results on serial.

## Results

| Crate | Features | Builds for UEFI | Result under OVMF |
| --- | --- | --- | --- |
| `fontdue` 0.9.5 | `default-features = false, features = ["hashbrown"]` | Yes | Parse 54 ms; 95 ASCII glyphs at 24 px in 1.9 ms; glyph shapes correct |
| `minipng` 1.0.0 | default (no deps, no alloc) | Yes | Decodes into a caller buffer; pixels identical to zune-png |
| `zune-png` 0.5.2 | `default-features = false` | Yes, with a future-incompatibility warning | Decoded in 0.2 ms; correct pixels |
| `qoi` 0.4.1 | `default-features = false, features = ["alloc"]` | Yes | Encode/decode round trip exact |

The four crates and the `uefi` logger added about 200 KiB of code to the binary, well within the 2 MiB budget.

## Findings

1. **`x86_64-unknown-uefi` is a soft-float target.** It disables SSE in the base ABI, so all `f32` maths in the rasterizer is emulated in software. Rasterizing is still fast enough (1.9 ms for a full ASCII set). Crates with SSE/AVX code paths are a problem, though: zune-png's `#[target_feature(enable = "avx2" / "ssse3")]` functions trigger rustc's future-incompatibility lint ([rust-lang/rust#117938](https://github.com/rust-lang/rust/issues/117938)), which will become a hard error. Leave `fontdue`'s `simd` feature off.
2. **fontdue parses every glyph up front.** Loading a full 410 KB font costs 54 ms of the 300 ms first-frame budget. Bundled themes should ship fonts subset to the scripts they need, and M4 should measure the cost again with a subset. If that is still too slow, try a lazily parsing rasterizer (`ab_glyph`) at that point.

## Recommendation for M4

- PNG: **`minipng`**. It has no dependencies, never allocates (Catnip owns the buffer, so out-of-memory handling stays in Catnip), and no target-feature code. Keep `zune-png` out until its SIMD paths can be turned off.
- Fonts: **`fontdue`** with `default-features = false, features = ["hashbrown"]`, plus the embedded bitmap fallback font from DESIGN.md.
- QOI: **`qoi`** with `alloc`, as the cheap fallback format the risk table names.
- Every one of these parses untrusted files from the ESP: add each to the fuzzing targets when it is adopted.
