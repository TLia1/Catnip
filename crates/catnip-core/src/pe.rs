//! The PE section table, enough to label a Unified Kernel Image without
//! running it (DESIGN.md, Unified Kernel Images): which sections it has, and
//! where in the file each one's data is.
//!
//! Only the headers are parsed, from the first [`HEADER_SIZE`] bytes of the
//! file; section data is then read by offset, so a 100 MiB UKI costs a few
//! small reads.
//!
//! [`authenticode_hash`] is the digest a Secure Boot signature covers: the
//! whole image but its checksum, its certificate table entry and the
//! certificates themselves. `catnipctl` tells a signed copy of Catnip from
//! another build with it, and `cargo xtask` signs test images with it.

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

/// Where the parts of a PE image that Authenticode treats specially are.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    /// The optional header's `CheckSum` field.
    checksum: usize,
    /// The certificate table's data directory entry (offset, size).
    cert_entry: usize,
    headers_size: usize,
    /// Each section's data in the file (offset, size), in file order.
    sections: Vec<(usize, usize)>,
    /// The certificate table itself: offset and size, if the image is signed.
    certificates: Option<(usize, usize)>,
}

/// The data directory index of the certificate table.
const SECURITY_DIRECTORY: usize = 4;

fn layout(image: &[u8]) -> Result<Layout, Error> {
    if image.get(..2) != Some(b"MZ") {
        return Err(Error::NotPe);
    }
    let pe = u32_at(image, 0x3c).ok_or(Error::NotPe)? as usize;
    if image.get(pe..pe.saturating_add(4)) != Some(b"PE\0\0") {
        return Err(Error::NotPe);
    }
    let coff = pe + 4;
    let count = usize::from(u16_at(image, coff + 2).ok_or(Error::Truncated)?);
    let optional_size = usize::from(u16_at(image, coff + 16).ok_or(Error::Truncated)?);
    let optional = coff + 20;
    let (directories, count_at) = match u16_at(image, optional).ok_or(Error::Truncated)? {
        0x20b => (optional + 112, optional + 108),
        0x10b => (optional + 96, optional + 92),
        _ => return Err(Error::NotPe),
    };
    let directory_count = u32_at(image, count_at).ok_or(Error::Truncated)? as usize;
    if directory_count <= SECURITY_DIRECTORY {
        return Err(Error::NotPe);
    }
    let cert_entry = directories + SECURITY_DIRECTORY * 8;
    let headers_size = u32_at(image, optional + 60).ok_or(Error::Truncated)? as usize;
    let table = optional + optional_size;
    if cert_entry + 8 > headers_size || table + count * 40 > headers_size || headers_size > image.len() {
        return Err(Error::Truncated);
    }
    let mut sections = Vec::with_capacity(count);
    for i in 0..count {
        let at = table + i * 40;
        let size = u32_at(image, at + 16).ok_or(Error::Truncated)? as usize;
        let offset = u32_at(image, at + 20).ok_or(Error::Truncated)? as usize;
        if size > 0 {
            if offset.checked_add(size).is_none_or(|end| end > image.len()) {
                return Err(Error::Truncated);
            }
            sections.push((offset, size));
        }
    }
    sections.sort_unstable();
    let cert_offset = u32_at(image, cert_entry).ok_or(Error::Truncated)? as usize;
    let cert_size = u32_at(image, cert_entry + 4).ok_or(Error::Truncated)? as usize;
    let certificates = match cert_size {
        0 => None,
        size if cert_offset.checked_add(size).is_some_and(|end| end <= image.len()) => Some((cert_offset, size)),
        _ => return Err(Error::Truncated),
    };
    Ok(Layout { checksum: optional + 64, cert_entry, headers_size, sections, certificates })
}

/// The Authenticode SHA-256 digest of a whole PE image: what a Secure Boot
/// signature signs, and the same for a signed image and its unsigned self.
pub fn authenticode_hash(image: &[u8]) -> Result<[u8; 32], Error> {
    let layout = layout(image)?;
    let mut hash = crate::sha256::Sha256::default();
    hash.update(&image[..layout.checksum]);
    hash.update(&image[layout.checksum + 4..layout.cert_entry]);
    hash.update(&image[layout.cert_entry + 8..layout.headers_size]);
    let mut hashed = layout.headers_size;
    for &(offset, size) in &layout.sections {
        hash.update(&image[offset..offset + size]);
        hashed += size;
    }
    // Whatever follows the sections, up to the certificates.
    let end = image.len() - layout.certificates.map_or(0, |(_, size)| size);
    if end > hashed {
        hash.update(&image[hashed..end]);
    }
    Ok(hash.finish())
}

/// The certificate table of a signed image (offset and size in the file),
/// or `None` if it carries no signature.
pub fn certificate_table(image: &[u8]) -> Result<Option<(usize, usize)>, Error> {
    Ok(layout(image)?.certificates)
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
        let optional = pe + 24;
        data[optional..optional + 2].copy_from_slice(&0x20bu16.to_le_bytes());
        data[optional + 108..optional + 112].copy_from_slice(&16u32.to_le_bytes());
        let headers = data.len().next_multiple_of(512);
        data[optional + 60..optional + 64].copy_from_slice(&(headers as u32).to_le_bytes());
        let mut offset = headers;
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

    /// `image` signed the way `sbsign` leaves it: a certificate table
    /// appended at an 8-byte boundary, its directory entry and the
    /// checksum filled in.
    pub(crate) fn signed(image: &[u8], certificate: &[u8]) -> Vec<u8> {
        let mut out = image.to_vec();
        out.resize(out.len().next_multiple_of(8), 0);
        let at = out.len();
        out.extend_from_slice(certificate);
        let entry = 0x80 + 24 + 112 + SECURITY_DIRECTORY * 8;
        out[entry..entry + 4].copy_from_slice(&(at as u32).to_le_bytes());
        out[entry + 4..entry + 8].copy_from_slice(&(certificate.len() as u32).to_le_bytes());
        out[0x80 + 24 + 64..0x80 + 24 + 68].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        out
    }

    #[test]
    fn authenticode_ignores_the_signature() {
        let file = image(MACHINE_X64, &[(".text", b"code"), (".sbat", b"sbat,1\n")]);
        let digest = authenticode_hash(&file).unwrap();
        let signed_file = signed(&file, b"a signature");
        assert_eq!(authenticode_hash(&signed_file).unwrap(), digest);
        assert_eq!(certificate_table(&file).unwrap(), None);
        assert_eq!(certificate_table(&signed_file).unwrap(), Some((file.len(), 11)));
        // Any other byte counts.
        let mut changed = file.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        assert_ne!(authenticode_hash(&changed).unwrap(), digest);
        let mut header = file.clone();
        header[0x80 + 8] ^= 1;
        assert_ne!(authenticode_hash(&header).unwrap(), digest);
    }

    #[test]
    fn authenticode_known_layout() {
        // By hand: the headers minus the checksum and the certificate
        // entry, then each section's raw data in file order.
        let file = image(MACHINE_X64, &[(".b", b"second"), (".a", b"first")]);
        let (checksum, entry) = (0x80 + 24 + 64, 0x80 + 24 + 112 + 32);
        let mut expected = crate::sha256::Sha256::default();
        expected.update(&file[..checksum]);
        expected.update(&file[checksum + 4..entry]);
        expected.update(&file[entry + 8..512]);
        expected.update(&file[512..]);
        assert_eq!(authenticode_hash(&file).unwrap(), expected.finish());
        assert_eq!(authenticode_hash(b"MZ"), Err(Error::NotPe));
        let mut bad = file.clone();
        let entry_size = entry + 4;
        bad[entry_size..entry_size + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(authenticode_hash(&bad), Err(Error::Truncated));
    }
}
