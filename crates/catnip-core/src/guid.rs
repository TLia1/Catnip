//! GUIDs as written in text: `PARTUUID=…` in `catnip.toml`, partition
//! identifiers read from the firmware.

use core::fmt;

/// A GUID in the order it is written, `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`,
/// one byte per two hex digits. (This is not the mixed-endian layout UEFI
/// stores in memory; the firmware layer converts through the text form.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Guid([u8; 16]);

impl Guid {
    /// Parses the 36-character form, in either case.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 36 {
            return None;
        }
        let mut out = [0u8; 16];
        let mut digits = bytes.iter().enumerate().filter_map(|(i, &b)| match i {
            8 | 13 | 18 | 23 => (b != b'-').then_some(None),
            _ => Some(hex(b)),
        });
        for byte in &mut out {
            let high = digits.next()??;
            let low = digits.next()??;
            *byte = (high << 4) | low;
        }
        // A misplaced dash leaves a `None` in the stream.
        digits.next().is_none().then_some(Self(out))
    }

    /// From the bytes in written order, as [`Guid::bytes`] gives them.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn bytes(&self) -> [u8; 16] {
        self.0
    }

    /// The first eight hex digits, for short suffixes in entry ids.
    #[must_use]
    pub fn short(&self) -> [u8; 8] {
        let mut out = [0u8; 8];
        for (i, byte) in self.0[..4].iter().enumerate() {
            out[2 * i] = HEX[usize::from(byte >> 4)];
            out[2 * i + 1] = HEX[usize::from(byte & 0xf)];
        }
        out
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Lower case, the form `/dev/disk/by-partuuid` uses.
impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Partition type of an Extended Boot Loader partition (XBOOTLDR).
pub const XBOOTLDR_TYPE: &str = "bc13c2ff-59e6-4262-a352-b275fd6f7172";
/// Partition type of an EFI System Partition.
pub const ESP_TYPE: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn round_trips() {
        let text = "ca7c0de0-0000-4000-8000-000000000e5b";
        let guid = Guid::parse(text).unwrap();
        assert_eq!(guid.to_string(), text);
        assert_eq!(Guid::parse("CA7C0DE0-0000-4000-8000-000000000E5B"), Some(guid));
        assert_eq!(&guid.short(), b"ca7c0de0");
        assert_eq!(guid.bytes()[0], 0xca);
        assert_eq!(guid.bytes()[15], 0x5b);
    }

    #[test]
    fn rejects_malformed() {
        for bad in [
            "",
            "ca7c0de0-0000-4000-8000-000000000e5",
            "ca7c0de0-0000-4000-8000-000000000e5bb",
            "ca7c0de0x0000-4000-8000-000000000e5b",
            "ca7c0de00-000-4000-8000-000000000e5b",
            "ga7c0de0-0000-4000-8000-000000000e5b",
            "ca7c0de0-0000-4000-8000-000000000é5",
        ] {
            assert_eq!(Guid::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn constants_parse() {
        assert!(Guid::parse(XBOOTLDR_TYPE).is_some());
        assert!(Guid::parse(ESP_TYPE).is_some());
    }
}
