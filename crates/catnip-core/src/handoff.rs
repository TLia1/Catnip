//! What Catnip leaves on the screen for the OS, and the `CatnipHandoff`
//! variable that says what it is (DESIGN.md, Handoff).
//!
//! The handoff frame is one colour and at most one picture, unscaled, so
//! that a splash such as Mlem can draw the same frame again, pixel for
//! pixel, when it starts. The variable is Catnip's half of that contract;
//! its layout is fixed: version 1, 72 bytes, little-endian.
//!
//! The ACPI parts are here too: finding the BGRT through the XSDT, and
//! where the firmware's logo goes on the screen Catnip leaves.

use alloc::vec::Vec;

/// The variable, under [`crate::bli::CATNIP_GUID`], volatile.
pub const VAR: &str = "CatnipHandoff";
pub const VERSION: u32 = 1;
pub const SIZE: usize = 72;

const DREW: u32 = 1;
const PICTURE: u32 = 2;

/// `display.handoff`: what Catnip's last frame is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Black, with the firmware's logo where the firmware put it, or
    /// centred if the mode has changed.
    #[default]
    Firmware,
    /// The theme's handoff colour.
    Color,
    /// The theme's handoff colour and its handoff picture.
    Image,
    /// The screen cleared to black.
    Black,
}

impl Mode {
    pub const NAMES: &[(&str, Mode)] =
        &[("firmware", Mode::Firmware), ("color", Mode::Color), ("image", Mode::Image), ("black", Mode::Black)];

    #[must_use]
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, mode)| *mode == self).map_or("firmware", |(name, _)| name)
    }
}

/// Where a picture came from, as the variable numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    FirmwareLogo = 1,
    Theme = 2,
}

/// A rectangle in pixels of the mode Catnip left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// `size` in the middle of `screen`, if it fits.
    #[must_use]
    pub fn centred((width, height): (u32, u32), (screen_w, screen_h): (u32, u32)) -> Option<Self> {
        (width <= screen_w && height <= screen_h).then(|| Self {
            x: (screen_w - width) / 2,
            y: (screen_h - height) / 2,
            width,
            height,
        })
    }

    /// Whether it lies inside a screen of `size`.
    #[must_use]
    pub fn inside(&self, (screen_w, screen_h): (u32, u32)) -> bool {
        self.width > 0
            && self.height > 0
            && self.x.checked_add(self.width).is_some_and(|right| right <= screen_w)
            && self.y.checked_add(self.height).is_some_and(|bottom| bottom <= screen_h)
    }
}

/// A picture of the handoff frame: where it came from, where it is, and
/// the SHA-256 of its file (of the BGRT's image for the firmware's logo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub source: Source,
    pub rect: Rect,
    pub sha256: [u8; 32],
}

/// What the variable says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Catnip drew this frame; otherwise it left the firmware's picture alone.
    pub drew: bool,
    /// The mode Catnip left.
    pub mode: (u32, u32),
    /// `0x00RRGGBB`.
    pub colour: u32,
    pub picture: Option<Placed>,
}

impl Frame {
    #[must_use]
    pub fn to_bytes(&self) -> [u8; SIZE] {
        let mut out = [0; SIZE];
        let flags = if self.drew { DREW } else { 0 } | if self.picture.is_some() { PICTURE } else { 0 };
        let (source, rect, sha) = match &self.picture {
            Some(placed) => (placed.source as u32, placed.rect, placed.sha256),
            None => (0, Rect::default(), [0; 32]),
        };
        let words = [
            VERSION,
            flags,
            self.mode.0,
            self.mode.1,
            self.colour & 0xFF_FFFF,
            source,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
        ];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *chunk = word.to_le_bytes();
        }
        out[40..].copy_from_slice(&sha);
        out
    }

    /// The variable read back, if it is one this Catnip writes.
    #[must_use]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != SIZE {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        if word(0) != VERSION || word(4) & !(DREW | PICTURE) != 0 || word(16) > 0xFF_FFFF {
            return None;
        }
        let mode = (word(8), word(12));
        let picture = if word(4) & PICTURE != 0 {
            let source = match word(20) {
                1 => Source::FirmwareLogo,
                2 => Source::Theme,
                _ => return None,
            };
            let rect = Rect { x: word(24), y: word(28), width: word(32), height: word(36) };
            if !rect.inside(mode) {
                return None;
            }
            let mut sha256 = [0; 32];
            sha256.copy_from_slice(&bytes[40..]);
            Some(Placed { source, rect, sha256 })
        } else {
            None
        };
        Some(Self { drew: word(4) & DREW != 0, mode, colour: word(16), picture })
    }
}

/// The BGRT, the ACPI table that says where the firmware put its logo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bgrt {
    /// Status bit 0: the logo is on screen now.
    pub displayed: bool,
    /// Status bits 1–2: the logo is turned (by 90° steps).
    pub turned: bool,
    /// 0: a BMP.
    pub image_type: u8,
    /// Where the BMP file is in memory.
    pub address: u64,
    pub x: u32,
    pub y: u32,
}

impl Bgrt {
    pub const SIGNATURE: &[u8; 4] = b"BGRT";
    const LENGTH: usize = 56;

    /// The table's bytes, header included.
    #[must_use]
    pub fn parse(table: &[u8]) -> Option<Self> {
        if table.len() < Self::LENGTH || &table[..4] != Self::SIGNATURE || table_length(table)? < Self::LENGTH {
            return None;
        }
        let status = table[38];
        Some(Self {
            displayed: status & 1 != 0,
            turned: status & 0b110 != 0,
            image_type: table[39],
            address: u64::from_le_bytes(table[40..48].try_into().ok()?),
            x: u32::from_le_bytes(table[48..52].try_into().ok()?),
            y: u32::from_le_bytes(table[52..56].try_into().ok()?),
        })
    }

    /// Where the logo goes on the screen Catnip leaves: at its offsets if
    /// it is still there, in the same mode, and fits; centred otherwise
    /// (Catnip changed the mode, or drew its menu over it, or the table
    /// says it is not on screen). `None` if it does not fit at all.
    #[must_use]
    pub fn place(&self, logo: (u32, u32), firmware_mode: Option<(u32, u32)>, mode: (u32, u32)) -> Option<Rect> {
        let at = Rect { x: self.x, y: self.y, width: logo.0, height: logo.1 };
        if self.displayed && !self.turned && firmware_mode == Some(mode) && at.inside(mode) {
            return Some(at);
        }
        Rect::centred(logo, mode)
    }
}

/// An ACPI table's length, from its header.
#[must_use]
pub fn table_length(header: &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(header.get(4..8)?.try_into().ok()?) as usize)
}

/// The XSDT's address, from an ACPI 2.0 RSDP (36 bytes).
#[must_use]
pub fn xsdt_address(rsdp: &[u8]) -> Option<u64> {
    if rsdp.len() < 36 || &rsdp[..8] != b"RSD PTR " || rsdp[15] < 2 {
        return None;
    }
    let address = u64::from_le_bytes(rsdp[24..32].try_into().ok()?);
    (address != 0).then_some(address)
}

/// The addresses of the tables an XSDT lists.
#[must_use]
pub fn xsdt_tables(xsdt: &[u8]) -> Vec<u64> {
    if xsdt.len() < 36 || &xsdt[..4] != b"XSDT" {
        return Vec::new();
    }
    let end = table_length(xsdt).unwrap_or(0).min(xsdt.len());
    xsdt.get(36..end)
        .unwrap_or_default()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|entry| u64::from_le_bytes(*entry))
        .filter(|&address| address != 0)
        .collect()
}

/// The size of a BMP file from its header, to know how much of memory the
/// BGRT's image is.
#[must_use]
pub fn bmp_file_size(header: &[u8]) -> Option<usize> {
    if header.get(..2)? != b"BM" {
        return None;
    }
    Some(u32::from_le_bytes(header.get(2..6)?.try_into().ok()?) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            drew: true,
            mode: (1280, 800),
            colour: 0x1e1e2e,
            picture: Some(Placed {
                source: Source::Theme,
                rect: Rect { x: 540, y: 300, width: 200, height: 200 },
                sha256: [7; 32],
            }),
        }
    }

    #[test]
    fn the_variable_round_trips() {
        let bytes = frame().to_bytes();
        assert_eq!(&bytes[..8], &[1, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(&bytes[16..20], &[0x2e, 0x1e, 0x1e, 0]);
        assert_eq!(Frame::parse(&bytes), Some(frame()));
        let black = Frame { drew: true, mode: (800, 600), colour: 0, picture: None };
        assert_eq!(Frame::parse(&black.to_bytes()), Some(black));
        assert_eq!(&black.to_bytes()[4..8], &[1, 0, 0, 0]);
        // Too short, another version, a rectangle outside the mode.
        assert_eq!(Frame::parse(&bytes[..71]), None);
        let mut other = bytes;
        other[0] = 2;
        assert_eq!(Frame::parse(&other), None);
        let mut outside = frame();
        if let Some(placed) = &mut outside.picture {
            placed.rect.x = 1100;
        }
        assert_eq!(Frame::parse(&outside.to_bytes()), None);
    }

    fn bgrt(status: u8, x: u32, y: u32) -> Vec<u8> {
        let mut table = Vec::new();
        table.extend(b"BGRT");
        table.extend(56u32.to_le_bytes());
        table.extend([0; 28]);
        table.extend(1u16.to_le_bytes());
        table.extend([status, 0]);
        table.extend(0x7e00_0000u64.to_le_bytes());
        table.extend(x.to_le_bytes());
        table.extend(y.to_le_bytes());
        table
    }

    #[test]
    fn the_firmware_logo_stays_where_it_is_or_goes_in_the_middle() {
        let table = Bgrt::parse(&bgrt(1, 100, 50)).unwrap();
        assert_eq!((table.address, table.x, table.y, table.displayed), (0x7e00_0000, 100, 50, true));
        let mode = (1280, 800);
        let at = Rect { x: 100, y: 50, width: 200, height: 100 };
        let centred = Rect { x: 540, y: 350, width: 200, height: 100 };
        assert_eq!(table.place((200, 100), Some(mode), mode), Some(at));
        // Catnip changed the mode.
        assert_eq!(table.place((200, 100), Some((1024, 768)), mode), Some(centred));
        // The table says it is not on screen (the laptop's: status 0, offsets 0, 0).
        let laptop = Bgrt::parse(&bgrt(0, 0, 0)).unwrap();
        assert_eq!(laptop.place((200, 100), Some(mode), mode), Some(centred));
        assert_eq!(table.place((2000, 100), Some(mode), mode), None);
        assert_eq!(Bgrt::parse(&bgrt(1, 0, 0)[..55]), None);
    }

    #[test]
    fn acpi_tables() {
        let mut rsdp = Vec::new();
        rsdp.extend(b"RSD PTR ");
        rsdp.extend([0; 7]);
        rsdp.push(2);
        rsdp.extend([0; 8]);
        rsdp.extend(0x1234u64.to_le_bytes());
        rsdp.extend([0; 4]);
        assert_eq!(xsdt_address(&rsdp), Some(0x1234));
        rsdp[15] = 0;
        assert_eq!(xsdt_address(&rsdp), None);
        let mut xsdt = Vec::new();
        xsdt.extend(b"XSDT");
        xsdt.extend(52u32.to_le_bytes());
        xsdt.extend([0; 28]);
        xsdt.extend(0x1000u64.to_le_bytes());
        xsdt.extend(0x2000u64.to_le_bytes());
        // Past the table's length: not an entry.
        xsdt.extend(0x3000u64.to_le_bytes());
        assert_eq!(xsdt_tables(&xsdt), [0x1000, 0x2000]);
        assert_eq!(bmp_file_size(b"BM\x36\x00\x01\x00"), Some(0x10036));
        assert_eq!(bmp_file_size(b"PNG"), None);
    }
}
