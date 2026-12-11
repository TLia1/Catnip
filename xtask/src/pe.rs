//! Appending sections to a PE image, as `ukify` does to build a Unified
//! Kernel Image. The QEMU tests turn a copy of Catnip into a "UKI" this
//! way: the firmware still runs it (it is Catnip), and discovery reads the
//! added `.osrel`, `.uname` and `.cmdline` sections. Signing
//! ([`crate::secureboot`]) points the certificate table at a signature.

use anyhow::{Result, bail};

const SECTION_HEADER: usize = 40;
/// `IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ`.
const READ_ONLY_DATA: u32 = 0x4000_0040;
const PE32_PLUS: u16 = 0x20b;
/// The data directory index of the certificate table.
const SECURITY_DIRECTORY: usize = 4;

fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    match data.get(at..at + 2) {
        Some(b) => Ok(u16::from_le_bytes([b[0], b[1]])),
        None => bail!("truncated PE header"),
    }
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    match data.get(at..at + 4) {
        Some(b) => Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        None => bail!("truncated PE header"),
    }
}

fn put_u16(data: &mut [u8], at: usize, value: u16) {
    data[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn align(value: usize, to: usize) -> usize {
    value.div_ceil(to) * to
}

/// `image` with read-only data sections appended after its last one.
/// Fails if the image is signed (appending would break the signature) or
/// its headers have no room for the new section headers.
pub fn add_sections(image: &[u8], sections: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let pe = u32_at(image, 0x3c)? as usize;
    if image.get(pe..pe + 4) != Some(b"PE\0\0") {
        bail!("not a PE image");
    }
    let coff = pe + 4;
    let count = usize::from(u16_at(image, coff + 2)?);
    let optional = coff + 20;
    let optional_size = usize::from(u16_at(image, coff + 16)?);
    let directories = optional + if u16_at(image, optional)? == PE32_PLUS { 112 } else { 96 };
    if u32_at(image, directories + SECURITY_DIRECTORY * 8 + 4)? != 0 {
        bail!("the image is signed");
    }
    let section_align = u32_at(image, optional + 32)? as usize;
    let file_align = u32_at(image, optional + 36)? as usize;
    let headers_size = u32_at(image, optional + 60)? as usize;
    let table = optional + optional_size;
    let free = table + count * SECTION_HEADER;
    if free + sections.len() * SECTION_HEADER > headers_size {
        bail!("no room in the headers for {} more sections", sections.len());
    }

    let mut next_va = 0;
    for i in 0..count {
        let header = table + i * SECTION_HEADER;
        let size = u32_at(image, header + 8)? as usize;
        let va = u32_at(image, header + 12)? as usize;
        next_va = next_va.max(align(va + size, section_align));
    }

    let mut out = image.to_vec();
    for (i, (name, data)) in sections.iter().enumerate() {
        if name.len() > 8 {
            bail!("section name `{name}` is over 8 bytes");
        }
        let offset = align(out.len(), file_align);
        let raw_size = align(data.len(), file_align);
        out.resize(offset, 0);
        out.extend_from_slice(data);
        out.resize(offset + raw_size, 0);

        let header = free + i * SECTION_HEADER;
        out[header..header + SECTION_HEADER].fill(0);
        out[header..header + name.len()].copy_from_slice(name.as_bytes());
        put_u32(&mut out, header + 8, u32::try_from(data.len())?);
        put_u32(&mut out, header + 12, u32::try_from(next_va)?);
        put_u32(&mut out, header + 16, u32::try_from(raw_size)?);
        put_u32(&mut out, header + 20, u32::try_from(offset)?);
        put_u32(&mut out, header + 36, READ_ONLY_DATA);
        next_va += align(data.len().max(1), section_align);
    }
    put_u16(&mut out, coff + 2, u16::try_from(count + sections.len())?);
    put_u32(&mut out, optional + 56, u32::try_from(next_va)?);
    // The firmware ignores the checksum; a wrong one is worse than none.
    put_u32(&mut out, optional + 64, 0);
    Ok(out)
}

/// Points `image`'s certificate table (data directory 4) at `size` bytes
/// at file offset `offset`, as signing does.
pub fn set_certificate_table(image: &mut [u8], offset: u32, size: u32) -> Result<()> {
    let pe = u32_at(image, 0x3c)? as usize;
    if image.get(pe..pe + 4) != Some(b"PE\0\0") {
        bail!("not a PE image");
    }
    let optional = pe + 4 + 20;
    let directories = optional + if u16_at(image, optional)? == PE32_PLUS { 112 } else { 96 };
    let entry = directories + SECURITY_DIRECTORY * 8;
    u32_at(image, entry + 4)?;
    put_u32(image, entry, offset);
    put_u32(image, entry + 4, size);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal PE32+ image: headers, one `.text` section.
    fn minimal(machine: u16) -> Vec<u8> {
        let mut image = vec![0u8; 0x600];
        image[0..2].copy_from_slice(b"MZ");
        put_u32(&mut image, 0x3c, 0x40);
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        put_u16(&mut image, 0x44, machine);
        put_u16(&mut image, 0x46, 1);
        put_u16(&mut image, 0x54, 240);
        let optional = 0x58;
        put_u16(&mut image, optional, PE32_PLUS);
        put_u32(&mut image, optional + 32, 0x1000);
        put_u32(&mut image, optional + 36, 0x200);
        put_u32(&mut image, optional + 56, 0x2000);
        put_u32(&mut image, optional + 60, 0x400);
        let text = optional + 240;
        image[text..text + 5].copy_from_slice(b".text");
        put_u32(&mut image, text + 8, 0x10);
        put_u32(&mut image, text + 12, 0x1000);
        put_u32(&mut image, text + 16, 0x200);
        put_u32(&mut image, text + 20, 0x400);
        image
    }

    #[test]
    fn appended_sections_parse() {
        let image = minimal(0x8664);
        let uki = add_sections(&image, &[(".osrel", b"ID=test\n"), (".linux", b"kernel")]).unwrap();
        let parsed = catnip_core::pe::parse(&uki[..uki.len().min(catnip_core::pe::HEADER_SIZE)]).unwrap();
        assert_eq!(parsed.machine, 0x8664);
        let names: Vec<&str> = parsed.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, [".text", ".osrel", ".linux"]);
        let osrel = parsed.section(".osrel").unwrap();
        let start = osrel.offset as usize;
        assert_eq!(&uki[start..start + osrel.size as usize], b"ID=test\n");
        assert_eq!(u32_at(&uki, 0x58 + 56).unwrap(), 0x4000);
        assert_eq!(uki.len() % 0x200, 0);
    }

    #[test]
    fn refuses_what_it_cannot_extend() {
        let mut signed = minimal(0x8664);
        put_u32(&mut signed, 0x58 + 112 + SECURITY_DIRECTORY * 8 + 4, 0x100);
        assert!(add_sections(&signed, &[(".x", b"")]).unwrap_err().to_string().contains("signed"));
        let many: Vec<(&str, &[u8])> = vec![(".x", b""); 20];
        assert!(add_sections(&minimal(0x8664), &many).unwrap_err().to_string().contains("no room"));
        assert!(add_sections(b"MZ", &[]).is_err());
    }
}
