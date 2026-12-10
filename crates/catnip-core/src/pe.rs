//! The PE section table, enough to label a Unified Kernel Image without
//! running it (DESIGN.md, Unified Kernel Images): which sections it has, and
//! where in the file each one's data is.
//!
//! Only the headers are parsed, from the first [`HEADER_SIZE`] bytes of the
//! file; section data is then read by offset, so a 100 MiB UKI costs a few
//! small reads.

use alloc::string::String;
use alloc::vec::Vec;

/// How much of the file to read for the headers. Every PE image Catnip
/// cares about keeps its headers in the first page.
pub const HEADER_SIZE: usize = 4096;

/// `IMAGE_FILE_MACHINE_AMD64`.
pub const MACHINE_X64: u16 = 0x8664;
/// `IMAGE_FILE_MACHINE_ARM64`.
pub const MACHINE_AA64: u16 = 0xaa64;

/// The machine type of the architecture Catnip runs on.
#[must_use]
pub const fn native_machine() -> u16 {
    if cfg!(target_arch = "aarch64") { MACHINE_AA64 } else { MACHINE_X64 }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// Up to eight bytes, such as `.osrel`.
    pub name: String,
    /// Where its data starts in the file.
    pub offset: u32,
    /// How many bytes of data it holds.
    pub size: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub machine: u16,
    pub sections: Vec<Section>,
}

impl Image {
    #[must_use]
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }
}

/// Why a file is not a PE image Catnip can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotPe,
    /// The section table does not fit in the bytes read.
    Truncated,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::NotPe => "not a PE image",
            Self::Truncated => "its section table is not in the first 4 KiB",
        })
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// Parses the headers at the start of a PE file.
pub fn parse(header: &[u8]) -> Result<Image, Error> {
    if header.get(..2) != Some(b"MZ") {
        return Err(Error::NotPe);
    }
    let pe = u32_at(header, 0x3c).ok_or(Error::NotPe)? as usize;
    match header.get(pe..pe.saturating_add(4)) {
        Some(b"PE\0\0") => {}
        Some(_) => return Err(Error::NotPe),
        None => return Err(Error::Truncated),
    }
    let coff = pe + 4;
    let machine = u16_at(header, coff).ok_or(Error::Truncated)?;
    let count = usize::from(u16_at(header, coff + 2).ok_or(Error::Truncated)?);
    let optional_size = usize::from(u16_at(header, coff + 16).ok_or(Error::Truncated)?);
    let table = coff + 20 + optional_size;
    let mut sections = Vec::with_capacity(count.min(HEADER_SIZE / 40));
    for i in 0..count {
        let at = table + i * 40;
        let entry = header.get(at..at + 40).ok_or(Error::Truncated)?;
        let name_bytes = &entry[..8];
        let name_len = name_bytes.iter().position(|&b| b == 0).unwrap_or(8);
        let name = String::from_utf8_lossy(&name_bytes[..name_len]).into_owned();
        let virtual_size = u32_at(entry, 8).ok_or(Error::Truncated)?;
        let raw_size = u32_at(entry, 16).ok_or(Error::Truncated)?;
        let offset = u32_at(entry, 20).ok_or(Error::Truncated)?;
        // The raw size is rounded up to the file alignment; the virtual size
        // is the data's own, unless the linker left it at zero.
        let size = if virtual_size == 0 { raw_size } else { virtual_size.min(raw_size) };
        sections.push(Section { name, offset, size });
    }
    Ok(Image { machine, sections })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloc::vec;

    /// A minimal PE image: headers, then each section's data back to back.
    pub(crate) fn image(machine: u16, sections: &[(&str, &[u8])]) -> Vec<u8> {
        let pe = 0x80;
        let table = pe + 4 + 20 + 240;
        let mut data = vec![0u8; table + 40 * sections.len()];
        data[..2].copy_from_slice(b"MZ");
        data[0x3c..0x40].copy_from_slice(&(pe as u32).to_le_bytes());
        data[pe..pe + 4].copy_from_slice(b"PE\0\0");
        data[pe + 4..pe + 6].copy_from_slice(&machine.to_le_bytes());
        data[pe + 6..pe + 8].copy_from_slice(&(sections.len() as u16).to_le_bytes());
        data[pe + 20..pe + 22].copy_from_slice(&240u16.to_le_bytes());
        let mut offset = data.len().next_multiple_of(512);
        let mut body = Vec::new();
        for (i, (name, content)) in sections.iter().enumerate() {
            let at = table + 40 * i;
            data[at..at + name.len()].copy_from_slice(name.as_bytes());
            let raw = content.len().next_multiple_of(512) as u32;
            data[at + 8..at + 12].copy_from_slice(&(content.len() as u32).to_le_bytes());
            data[at + 16..at + 20].copy_from_slice(&raw.to_le_bytes());
            data[at + 20..at + 24].copy_from_slice(&(offset as u32).to_le_bytes());
            body.push((offset, *content));
            offset += raw as usize;
        }
        data.resize(offset, 0);
        for (at, content) in body {
            data[at..at + content.len()].copy_from_slice(content);
        }
        data
    }

    #[test]
    fn reads_sections() {
        let file = image(MACHINE_X64, &[(".osrel", b"ID=arch\n"), (".linux", b"kernel"), (".cmdline", b"quiet")]);
        let pe = parse(&file[..HEADER_SIZE.min(file.len())]).unwrap();
        assert_eq!(pe.machine, MACHINE_X64);
        let osrel = pe.section(".osrel").unwrap();
        assert_eq!(&file[osrel.offset as usize..][..osrel.size as usize], b"ID=arch\n");
        assert!(pe.section(".linux").is_some());
        assert!(pe.section(".uname").is_none());
    }

    #[test]
    fn rejects_other_files() {
        assert_eq!(parse(b""), Err(Error::NotPe));
        assert_eq!(parse(b"not a kernel"), Err(Error::NotPe));
        let mut file = image(MACHINE_X64, &[(".text", b"x")]);
        file[0x80] = b'X';
        assert_eq!(parse(&file), Err(Error::NotPe));
        let file = image(MACHINE_X64, &[(".text", b"x")]);
        assert_eq!(parse(&file[..0x90]), Err(Error::Truncated));
        let mut far = vec![0u8; 0x40];
        far[..2].copy_from_slice(b"MZ");
        far[0x3c..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse(&far), Err(Error::Truncated));
    }
}
