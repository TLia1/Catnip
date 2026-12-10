//! `cargo xtask fonts`: the fonts embedded in Catnip, made from fonts
//! installed on this machine.
//!
//! fontdue parses every glyph a font's `cmap` reaches when it loads the
//! font, which for a full font costs about 50 ms of the 300 ms first-frame
//! budget (docs/evaluations/no-std-image-and-font-crates.md). So each
//! TrueType font is cut down to the characters a boot menu shows (Latin,
//! punctuation, arrows, box drawing), with its glyphs renumbered, hinting
//! dropped, and its GPOS pair kerning folded into a `kern` table, the only
//! kerning fontdue reads. A PSF2 bitmap font, rasterised from the mono
//! font, is the fallback when a TrueType font cannot be used.
//!
//! The output goes to `assets/fonts/`, next to the fonts' licences, which
//! are kept there by hand; see `assets/fonts/README.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ttf_parser::gpos::{PairAdjustment, PositioningSubtable};
use ttf_parser::{GlyphId, Tag};

use crate::FontsArgs;

/// The characters kept: what entry titles, paths, command lines, the log
/// and the hints need, with room for accented titles.
const RANGES: &[(u32, u32)] = &[
    (0x20, 0x7E),     // ASCII
    (0xA0, 0x17F),    // Latin-1 Supplement, Latin Extended-A
    (0x2010, 0x2027), // dashes, quotes, bullet, ellipsis
    (0x2030, 0x203A),
    (0x20AC, 0x20AC), // euro
    (0x2122, 0x2122), // trade mark
    (0x2190, 0x2195), // arrows
    (0x21B5, 0x21B5), // return
    (0x2500, 0x257F), // box drawing
    (0x25B2, 0x25C0), // triangles
    (0x2713, 0x2715), // check, cross
    (0xFFFD, 0xFFFD), // replacement character
];

/// The bitmap font's cell, and its baseline from the top.
const CELL: (u32, u32) = (10, 20);
const BASELINE: i32 = 16;

pub fn run(args: &FontsArgs) -> Result<()> {
    let out = crate::root().join("assets/fonts");
    std::fs::create_dir_all(&out)?;
    let chars = wanted();
    for (input, index, name) in [
        (&args.sans, args.sans_index, "Inter-Regular.subset.ttf"),
        (&args.sans, args.bold_index, "Inter-SemiBold.subset.ttf"),
        (&args.mono, 0, "NotoSansMono-Regular.subset.ttf"),
    ] {
        let data = std::fs::read(input).with_context(|| format!("reading {}", input.display()))?;
        let subset = subset(&data, index, &chars).with_context(|| format!("subsetting {}", input.display()))?;
        write(&out.join(name), &subset.bytes)?;
        eprintln!(
            "xtask: {name}: {} glyphs, {} characters, {} kerning pairs, {} KiB (from {} KiB)",
            subset.glyphs,
            subset.chars,
            subset.kern_pairs,
            subset.bytes.len() / 1024,
            data.len() / 1024
        );
    }
    let mono = std::fs::read(out.join("NotoSansMono-Regular.subset.ttf"))?;
    let psf = bitmap_font(&mono, &chars)?;
    write(&out.join("fallback-10x20.psf"), &psf)?;
    eprintln!("xtask: fallback-10x20.psf: {} KiB", psf.len() / 1024);
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
}

fn wanted() -> Vec<char> {
    RANGES.iter().flat_map(|&(a, b)| a..=b).filter_map(char::from_u32).collect()
}

pub fn default_sans() -> PathBuf {
    PathBuf::from("/usr/share/fonts/inter/Inter.ttc")
}

pub fn default_mono() -> PathBuf {
    PathBuf::from("/usr/share/fonts/noto/NotoSansMono-Regular.ttf")
}

struct Subset {
    bytes: Vec<u8>,
    glyphs: usize,
    chars: usize,
    kern_pairs: usize,
}

/// The tables of one face of a font file (or of a collection).
fn tables(data: &[u8], index: u32) -> Result<BTreeMap<[u8; 4], &[u8]>> {
    let be32 = |at: usize| -> Result<u32> {
        Ok(u32::from_be_bytes(data.get(at..at + 4).context("truncated font")?.try_into()?))
    };
    let mut start = 0usize;
    if data.starts_with(b"ttcf") {
        let count = be32(8)?;
        if index >= count {
            bail!("the collection has {count} faces; there is no face {index}");
        }
        start = be32(12 + 4 * index as usize)? as usize;
    } else if index != 0 {
        bail!("not a font collection, so only face 0 exists");
    }
    let count = u16::from_be_bytes(data.get(start + 4..start + 6).context("truncated font")?.try_into()?) as usize;
    let mut out = BTreeMap::new();
    for i in 0..count {
        let rec = start + 12 + 16 * i;
        let tag: [u8; 4] = data.get(rec..rec + 4).context("truncated font")?.try_into()?;
        let offset = be32(rec + 8)? as usize;
        let len = be32(rec + 12)? as usize;
        out.insert(tag, data.get(offset..offset + len).context("table outside the file")?);
    }
    Ok(out)
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

fn subset(data: &[u8], index: u32, chars: &[char]) -> Result<Subset> {
    let face = ttf_parser::Face::parse(data, index).context("parsing the font")?;
    let t = tables(data, index)?;
    let table =
        |tag: &[u8; 4]| t.get(tag).copied().with_context(|| format!("no `{}` table", String::from_utf8_lossy(tag)));
    let (head, hhea, maxp, hmtx, loca, glyf) =
        (table(b"head")?, table(b"hhea")?, table(b"maxp")?, table(b"hmtx")?, table(b"loca")?, table(b"glyf")?);
    let long_loca = be16(head, 50) == 1;
    let old_count = be16(maxp, 4) as usize;
    let glyph_data = |gid: u16| -> &[u8] {
        let (a, b) = if long_loca {
            let at = gid as usize * 4;
            (
                u32::from_be_bytes(loca[at..at + 4].try_into().unwrap()) as usize,
                u32::from_be_bytes(loca[at + 4..at + 8].try_into().unwrap()) as usize,
            )
        } else {
            let at = gid as usize * 2;
            (be16(loca, at) as usize * 2, be16(loca, at + 2) as usize * 2)
        };
        &glyf[a.min(glyf.len())..b.min(glyf.len())]
    };

    // The characters the font has, and every glyph they need.
    let mut mapped = BTreeMap::new();
    for &c in chars {
        if let Some(gid) = face.glyph_index(c).filter(|g| g.0 != 0) {
            mapped.insert(c, gid.0);
        }
    }
    let mut keep: BTreeSet<u16> = [0].into_iter().chain(mapped.values().copied()).collect();
    let mut todo: Vec<u16> = keep.iter().copied().collect();
    while let Some(gid) = todo.pop() {
        for component in components(glyph_data(gid)) {
            if (component as usize) < old_count && keep.insert(component) {
                todo.push(component);
            }
        }
    }
    let order: Vec<u16> = keep.iter().copied().collect();
    let new_id: BTreeMap<u16, u16> = order.iter().enumerate().map(|(i, &g)| (g, i as u16)).collect();

    // glyf and loca (long offsets), with instructions removed.
    let mut new_glyf = Vec::new();
    let mut new_loca = Vec::new();
    for &gid in &order {
        new_loca.extend((new_glyf.len() as u32).to_be_bytes());
        new_glyf.extend(rewrite_glyph(glyph_data(gid), &new_id));
        while new_glyf.len() % 4 != 0 {
            new_glyf.push(0);
        }
    }
    new_loca.extend((new_glyf.len() as u32).to_be_bytes());

    // hmtx: a full metric for every glyph.
    let metrics = be16(hhea, 34) as usize;
    let mut new_hmtx = Vec::new();
    for &gid in &order {
        let g = gid as usize;
        let advance = be16(hmtx, 4 * g.min(metrics - 1));
        let lsb = if g < metrics { be16(hmtx, 4 * g + 2) } else { be16(hmtx, 4 * metrics + 2 * (g - metrics)) };
        new_hmtx.extend(advance.to_be_bytes());
        new_hmtx.extend(lsb.to_be_bytes());
    }

    let n = order.len() as u16;
    let mut new_head = head.to_vec();
    put16(&mut new_head, 50, 1);
    new_head[8..12].fill(0);
    let mut new_hhea = hhea.to_vec();
    put16(&mut new_hhea, 34, n);
    let mut new_maxp = maxp.to_vec();
    put16(&mut new_maxp, 4, n);
    if new_maxp.len() >= 32 {
        // No hinting any more: no instructions, no storage, no functions.
        for at in [14, 16, 18, 20, 22, 24, 26] {
            put16(&mut new_maxp, at, if at == 14 { 1 } else { 0 });
        }
    }
    let mut post = table(b"post")?.get(..32).context("short `post` table")?.to_vec();
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

    let cmap_pairs: Vec<(u32, u16)> = mapped.iter().map(|(&c, g)| (c as u32, new_id[g])).collect();
    let kern_pairs = kerning(&face, &mapped, &new_id);

    let mut out_tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    out_tables.insert(*b"head", new_head);
    out_tables.insert(*b"hhea", new_hhea);
    out_tables.insert(*b"maxp", new_maxp);
    out_tables.insert(*b"hmtx", new_hmtx);
    out_tables.insert(*b"loca", new_loca);
    out_tables.insert(*b"glyf", new_glyf);
    out_tables.insert(*b"post", post);
    out_tables.insert(*b"cmap", cmap(&cmap_pairs));
    if !kern_pairs.is_empty() {
        out_tables.insert(*b"kern", kern(&kern_pairs));
    }
    for tag in [b"OS/2", b"name"] {
        if let Some(data) = t.get(tag) {
            out_tables.insert(*tag, data.to_vec());
        }
    }
    Ok(Subset { bytes: sfnt(out_tables), glyphs: order.len(), chars: mapped.len(), kern_pairs: kern_pairs.len() })
}

/// The glyph ids a composite glyph refers to.
fn components(glyph: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    if glyph.len() < 10 || (be16(glyph, 0) as i16) >= 0 {
        return out;
    }
    let mut at = 10;
    loop {
        if at + 4 > glyph.len() {
            break;
        }
        let flags = be16(glyph, at);
        out.push(be16(glyph, at + 2));
        at += 4 + component_tail(flags);
        if flags & 0x20 == 0 {
            break;
        }
    }
    out
}

/// Bytes after a component's flags and glyph index: its arguments and transform.
fn component_tail(flags: u16) -> usize {
    let args = if flags & 0x0001 != 0 { 4 } else { 2 };
    let transform = if flags & 0x0008 != 0 {
        2
    } else if flags & 0x0040 != 0 {
        4
    } else if flags & 0x0080 != 0 {
        8
    } else {
        0
    };
    args + transform
}

/// A glyph with its instructions removed and, if composite, its components renumbered.
fn rewrite_glyph(glyph: &[u8], new_id: &BTreeMap<u16, u16>) -> Vec<u8> {
    if glyph.len() < 10 {
        return Vec::new();
    }
    let contours = be16(glyph, 0) as i16;
    if contours >= 0 {
        let ends = 10 + 2 * contours as usize;
        if ends + 2 > glyph.len() {
            return Vec::new();
        }
        let instructions = be16(glyph, ends) as usize;
        let mut out = glyph[..ends].to_vec();
        out.extend([0, 0]);
        out.extend_from_slice(glyph.get(ends + 2 + instructions..).unwrap_or_default());
        return out;
    }
    let mut out = glyph[..10].to_vec();
    let mut at = 10;
    loop {
        if at + 4 > glyph.len() {
            break;
        }
        let flags = be16(glyph, at) & !0x0100; // WE_HAVE_INSTRUCTIONS
        let gid = be16(glyph, at + 2);
        let tail = component_tail(flags);
        out.extend(flags.to_be_bytes());
        out.extend(new_id.get(&gid).copied().unwrap_or(0).to_be_bytes());
        out.extend_from_slice(glyph.get(at + 4..at + 4 + tail).unwrap_or_default());
        at += 4 + tail;
        if flags & 0x20 == 0 {
            break;
        }
    }
    out
}

/// Horizontal kerning between every two kept characters, from the lookups
/// of the font's GPOS `kern` feature, in new glyph ids.
fn kerning(
    face: &ttf_parser::Face<'_>,
    mapped: &BTreeMap<char, u16>,
    new_id: &BTreeMap<u16, u16>,
) -> Vec<(u16, u16, i16)> {
    let Some(gpos) = face.tables().gpos else { return Vec::new() };
    let mut lookups = BTreeSet::new();
    for feature in gpos.features {
        if feature.tag == Tag::from_bytes(b"kern") {
            lookups.extend(feature.lookup_indices);
        }
    }
    let glyphs: BTreeSet<u16> = mapped.values().copied().collect();
    let mut pairs = Vec::new();
    for &left in &glyphs {
        for &right in &glyphs {
            let mut total = 0i32;
            for &index in &lookups {
                let Some(lookup) = gpos.lookups.get(index) else { continue };
                for subtable in lookup.subtables.into_iter::<PositioningSubtable>() {
                    let PositioningSubtable::Pair(pair) = subtable else { continue };
                    if let Some(x) = pair_advance(&pair, GlyphId(left), GlyphId(right)) {
                        total += i32::from(x);
                        break;
                    }
                }
            }
            if total != 0 {
                pairs.push((new_id[&left], new_id[&right], total.clamp(-32768, 32767) as i16));
            }
        }
    }
    pairs.sort_unstable();
    pairs
}

/// The first glyph's advance adjustment, if this subtable covers the pair.
fn pair_advance(pair: &PairAdjustment<'_>, left: GlyphId, right: GlyphId) -> Option<i16> {
    match pair {
        PairAdjustment::Format1 { coverage, sets } => {
            let set = sets.get(coverage.get(left)?)?;
            set.get(right).map(|(first, _)| first.x_advance)
        }
        PairAdjustment::Format2 { coverage, classes, matrix } => {
            if !coverage.contains(left) {
                return None;
            }
            matrix.get((classes.0.get(left), classes.1.get(right))).map(|(first, _)| first.x_advance)
        }
    }
}

/// A `cmap` with one format 4 subtable, for Unicode (0, 3) and Windows (3, 1).
fn cmap(pairs: &[(u32, u16)]) -> Vec<u8> {
    // Segments of consecutive code points; each maps through glyphIdArray.
    let mut segments: Vec<(u16, u16)> = Vec::new();
    for &(c, _) in pairs {
        let c = c as u16;
        match segments.last_mut() {
            Some((_, end)) if *end + 1 == c => *end = c,
            _ => segments.push((c, c)),
        }
    }
    segments.push((0xFFFF, 0xFFFF));
    let seg_count = segments.len();
    let glyph_ids: Vec<u16> = pairs.iter().map(|&(_, g)| g).collect();
    let mut sub = Vec::new();
    let length = 16 + 8 * seg_count + 2 * glyph_ids.len();
    let search = 2 * (1 << (seg_count.ilog2()));
    for v in [
        4,
        length as u16,
        0,
        (2 * seg_count) as u16,
        search as u16,
        seg_count.ilog2() as u16,
        (2 * seg_count - search) as u16,
    ] {
        sub.extend(v.to_be_bytes());
    }
    for &(_, end) in &segments {
        sub.extend(end.to_be_bytes());
    }
    sub.extend([0, 0]);
    for &(start, _) in &segments {
        sub.extend(start.to_be_bytes());
    }
    for i in 0..seg_count {
        // The last segment maps 0xFFFF to glyph 0 with a delta of 1.
        sub.extend((if i + 1 == seg_count { 1u16 } else { 0 }).to_be_bytes());
    }
    let mut first_glyph = 0usize;
    for (i, &(start, end)) in segments.iter().enumerate() {
        if i + 1 == seg_count {
            sub.extend([0, 0]);
            continue;
        }
        // From this idRangeOffset entry to glyphIdArray[first_glyph].
        let offset = 2 * (seg_count - i) + 2 * first_glyph;
        sub.extend((offset as u16).to_be_bytes());
        first_glyph += usize::from(end - start) + 1;
    }
    for g in glyph_ids {
        sub.extend(g.to_be_bytes());
    }
    let mut out = Vec::new();
    for v in [0u16, 2] {
        out.extend(v.to_be_bytes());
    }
    for (platform, encoding) in [(0u16, 3u16), (3, 1)] {
        out.extend(platform.to_be_bytes());
        out.extend(encoding.to_be_bytes());
        out.extend(20u32.to_be_bytes());
    }
    out.extend(sub);
    out
}

/// An Apple-style `kern` table (version 1: 32-bit lengths, so any number of
/// pairs fits), one horizontal format 0 subtable.
fn kern(pairs: &[(u16, u16, i16)]) -> Vec<u8> {
    let n = pairs.len().min(usize::from(u16::MAX));
    let mut out = Vec::new();
    out.extend(0x0001_0000u32.to_be_bytes());
    out.extend(1u32.to_be_bytes());
    out.extend(((8 + 8 + 6 * n) as u32).to_be_bytes());
    out.extend(0u16.to_be_bytes()); // coverage: horizontal, format 0
    out.extend(0u16.to_be_bytes()); // tuple index
    let entry = 1usize << n.max(1).ilog2();
    for v in [n, 6 * entry, entry.ilog2() as usize, 6 * (n - entry.min(n))] {
        out.extend((v as u16).to_be_bytes());
    }
    for &(l, r, v) in &pairs[..n] {
        out.extend(l.to_be_bytes());
        out.extend(r.to_be_bytes());
        out.extend(v.to_be_bytes());
    }
    out
}

/// A font file from its tables, with checksums and `head.checkSumAdjustment`.
fn sfnt(tables: BTreeMap<[u8; 4], Vec<u8>>) -> Vec<u8> {
    let n = tables.len();
    let entry = 1usize << n.ilog2();
    let mut out = Vec::new();
    out.extend(0x0001_0000u32.to_be_bytes());
    for v in [n, 16 * entry, entry.ilog2() as usize, 16 * n - 16 * entry] {
        out.extend((v as u16).to_be_bytes());
    }
    let mut offset = 12 + 16 * n;
    let mut body = Vec::new();
    let mut head_at = None;
    for (tag, data) in &tables {
        out.extend(tag);
        out.extend(checksum(data).to_be_bytes());
        out.extend((offset as u32).to_be_bytes());
        out.extend((data.len() as u32).to_be_bytes());
        if tag == b"head" {
            head_at = Some(offset);
        }
        body.extend(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        offset = 12 + 16 * n + body.len();
    }
    out.extend(body);
    if let Some(at) = head_at {
        let adjust = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        out[at + 8..at + 12].copy_from_slice(&adjust.to_be_bytes());
    }
    out
}

fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// A PSF2 font rasterised from `ttf`: one glyph per character it has, in a
/// [`CELL`] grid, glyph 0 being an empty box for missing characters.
fn bitmap_font(ttf: &[u8], chars: &[char]) -> Result<Vec<u8>> {
    let font = fontdue::Font::from_bytes(ttf, fontdue::FontSettings::default())
        .map_err(|e| anyhow::anyhow!("loading the mono font: {e}"))?;
    let (w, h) = CELL;
    let row_bytes = w.div_ceil(8) as usize;
    let glyph_bytes = row_bytes * h as usize;
    // The size at which an advance is one cell wide.
    let advance = font.metrics('0', 100.0).advance_width / 100.0;
    let px = w as f32 / advance;

    let mut glyphs: Vec<Vec<u8>> = Vec::new();
    let mut table: Vec<Vec<char>> = Vec::new();
    // Glyph 0: a box, for characters the font does not have.
    let mut boxed = vec![0u8; glyph_bytes];
    for y in 4..BASELINE as usize {
        for x in 1..w as usize - 1 {
            if y == 4 || y == BASELINE as usize - 1 || x == 1 || x == w as usize - 2 {
                boxed[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    glyphs.push(boxed);
    table.push(vec!['\u{FFFD}']);
    for &c in chars {
        if !font.has_glyph(c) || c == '\u{FFFD}' {
            continue;
        }
        let (m, cov) = font.rasterize(c, px);
        let mut bits = vec![0u8; glyph_bytes];
        for gy in 0..m.height {
            for gx in 0..m.width {
                if cov[gy * m.width + gx] < 112 {
                    continue;
                }
                let x = m.xmin + gx as i32;
                let y = BASELINE - m.ymin - m.height as i32 + gy as i32;
                if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                    bits[y as usize * row_bytes + x as usize / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        glyphs.push(bits);
        table.push(vec![c]);
    }
    let mut out = Vec::new();
    for v in [0x864A_B572u32, 0, 32, 1, glyphs.len() as u32, glyph_bytes as u32, h, w] {
        out.extend(v.to_le_bytes());
    }
    for g in &glyphs {
        out.extend(g);
    }
    for cs in &table {
        for c in cs {
            out.extend(c.to_string().as_bytes());
        }
        out.push(0xFF);
    }
    Ok(out)
}
