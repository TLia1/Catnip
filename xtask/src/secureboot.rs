//! Secure Boot for the QEMU tests and `cargo xtask run --secureboot`
//! (DESIGN.md, Testing): a test key, an Authenticode signer, and an OVMF
//! variable store with that key enrolled as PK, KEK and db, so that the
//! firmware boots in user mode with Secure Boot on and trusts only what
//! the key signed.
//!
//! The key is made with the `openssl` command, which also makes the RSA
//! signature; the PKCS#7 `SignedData` around it is built here, as
//! `sbsign` builds it. The variables are written straight into a copy of
//! OVMF's blank variable store, in EDK2's authenticated variable format,
//! as `virt-fw-vars` does: no enrolment tool runs in the guest.
//!
//! The key is for tests only: it is made fresh in `target/`, never used
//! for anything but the QEMU firmware.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The test key: its private half (PEM) and its self-signed certificate
/// (DER).
pub struct TestKey {
    pub key: PathBuf,
    pub cert: Vec<u8>,
}

/// The test key in `dir`, made on first use.
pub fn test_key(dir: &Path) -> Result<TestKey> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let key = dir.join("test-key.pem");
    let cert = dir.join("test-cert.der");
    if !key.is_file() || !cert.is_file() {
        eprintln!("xtask: making a Secure Boot test key in {}", dir.display());
        let status = Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "3650"])
            .args(["-subj", "/CN=Catnip QEMU test key (not for real machines)/"])
            .arg("-keyout")
            .arg(&key)
            .arg("-out")
            .arg(&cert)
            .args(["-outform", "DER"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .context("running openssl (needed to make the Secure Boot test key)")?;
        if !status.success() {
            bail!("openssl req failed ({status})");
        }
    }
    let cert = std::fs::read(&cert).with_context(|| format!("reading {}", cert.display()))?;
    Ok(TestKey { key, cert })
}

// DER encoding, as much as Authenticode needs.

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len.to_be_bytes().into_iter().skip_while(|&b| b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

fn set(parts: &[&[u8]]) -> Vec<u8> {
    der(0x31, &parts.concat())
}

fn oid(arcs: &[u64]) -> Vec<u8> {
    let mut body = vec![(arcs[0] * 40 + arcs[1]) as u8];
    for &arc in &arcs[2..] {
        let mut groups = vec![(arc & 0x7f) as u8];
        let mut rest = arc >> 7;
        while rest > 0 {
            groups.push((rest & 0x7f) as u8 | 0x80);
            rest >>= 7;
        }
        groups.reverse();
        body.extend(groups);
    }
    der(0x06, &body)
}

const NULL: &[u8] = &[0x05, 0x00];
const VERSION_1: &[u8] = &[0x02, 0x01, 0x01];
const SHA256: &[u64] = &[2, 16, 840, 1, 101, 3, 4, 2, 1];
const RSA_ENCRYPTION: &[u64] = &[1, 2, 840, 113_549, 1, 1, 1];
const SIGNED_DATA: &[u64] = &[1, 2, 840, 113_549, 1, 7, 2];
const CONTENT_TYPE: &[u64] = &[1, 2, 840, 113_549, 1, 9, 3];
const MESSAGE_DIGEST: &[u64] = &[1, 2, 840, 113_549, 1, 9, 4];
const SPC_INDIRECT_DATA: &[u64] = &[1, 3, 6, 1, 4, 1, 311, 2, 1, 4];
const SPC_PE_IMAGE_DATA: &[u64] = &[1, 3, 6, 1, 4, 1, 311, 2, 1, 15];

/// One TLV at the start of `data`: (header length, content length).
fn tlv(data: &[u8]) -> Result<(usize, usize)> {
    let first = *data.get(1).context("truncated DER")?;
    let (header, len) = if first < 0x80 {
        (2, usize::from(first))
    } else {
        let n = usize::from(first & 0x7f);
        let bytes = data.get(2..2 + n).context("truncated DER length")?;
        (2 + n, bytes.iter().fold(0usize, |len, &b| len << 8 | usize::from(b)))
    };
    if data.len() < header + len {
        bail!("truncated DER value");
    }
    Ok((header, len))
}

/// The elements of a DER SEQUENCE's content, each with its header.
fn elements(content: &[u8]) -> Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let (header, len) = tlv(rest)?;
        out.push(&rest[..header + len]);
        rest = &rest[header + len..];
    }
    Ok(out)
}

fn content(value: &[u8]) -> Result<&[u8]> {
    let (header, len) = tlv(value)?;
    Ok(&value[header..header + len])
}

/// A certificate's issuer and serial number, as `IssuerAndSerialNumber`
/// wants them.
fn issuer_and_serial(cert: &[u8]) -> Result<Vec<u8>> {
    let cert_fields = elements(content(cert)?)?;
    let tbs = elements(content(cert_fields.first().context("empty certificate")?)?)?;
    // [0] version, serialNumber, signature, issuer, …
    let skip = usize::from(tbs.first().is_some_and(|v| v[0] == 0xa0));
    let serial = tbs.get(skip).context("no serial number")?;
    let issuer = tbs.get(skip + 2).context("no issuer")?;
    Ok(seq(&[issuer, serial]))
}

/// `image`, Authenticode-signed with `key`: a `WIN_CERTIFICATE` holding a
/// PKCS#7 `SignedData` over the image's SHA-256 Authenticode hash,
/// appended, and the certificate table pointed at it.
pub fn sign(image: &[u8], key: &TestKey, work: &Path) -> Result<Vec<u8>> {
    if catnip_core::pe::certificate_table(image).map_err(|e| anyhow::anyhow!("{e}"))?.is_some() {
        bail!("the image is signed already");
    }
    let mut out = image.to_vec();
    // The certificate table starts 8-aligned; the padding is hashed.
    out.resize(out.len().next_multiple_of(8), 0);
    let digest = catnip_core::pe::authenticode_hash(&out).map_err(|e| anyhow::anyhow!("{e}"))?;

    let sha256 = seq(&[&oid(SHA256), NULL]);
    let obsolete: Vec<u8> = "<<<Obsolete>>>".encode_utf16().flat_map(u16::to_be_bytes).collect();
    // SpcPeImageData: no flags, and a file link that says nothing.
    let pe_image_data = seq(&[&[0x03, 0x01, 0x00], &der(0xa0, &der(0xa2, &der(0x80, &obsolete)))]);
    let indirect = seq(&[&seq(&[&oid(SPC_PE_IMAGE_DATA), &pe_image_data]), &seq(&[&sha256, &der(0x04, &digest)])]);
    // PKCS#7 signs the content's octets, without its tag and length.
    let message_digest = catnip_core::sha256::digest(content(&indirect)?);
    let attributes = [
        seq(&[&oid(CONTENT_TYPE), &set(&[&oid(SPC_INDIRECT_DATA)])]),
        seq(&[&oid(MESSAGE_DIGEST), &set(&[&der(0x04, &message_digest)])]),
    ]
    .concat();
    let signature = rsa_sign(&set(&[&attributes]), key, work)?;
    let signer_info = seq(&[
        VERSION_1,
        &issuer_and_serial(&key.cert)?,
        &sha256,
        &der(0xa0, &attributes),
        &seq(&[&oid(RSA_ENCRYPTION), NULL]),
        &der(0x04, &signature),
    ]);
    let signed_data = seq(&[
        VERSION_1,
        &set(&[&sha256]),
        &seq(&[&oid(SPC_INDIRECT_DATA), &der(0xa0, &indirect)]),
        &der(0xa0, &key.cert),
        &set(&[&signer_info]),
    ]);
    let pkcs7 = seq(&[&oid(SIGNED_DATA), &der(0xa0, &signed_data)]);

    let offset = out.len();
    let length = (8 + pkcs7.len()).next_multiple_of(8);
    out.extend_from_slice(&u32::try_from(length)?.to_le_bytes());
    out.extend_from_slice(&0x0200u16.to_le_bytes()); // WIN_CERT_REVISION_2_0
    out.extend_from_slice(&0x0002u16.to_le_bytes()); // WIN_CERT_TYPE_PKCS_SIGNED_DATA
    out.extend_from_slice(&pkcs7);
    out.resize(offset + length, 0);
    crate::pe::set_certificate_table(&mut out, u32::try_from(offset)?, u32::try_from(length)?)?;
    Ok(out)
}

/// An RSA PKCS#1 v1.5 signature of SHA-256(`data`), by `openssl dgst`.
fn rsa_sign(data: &[u8], key: &TestKey, work: &Path) -> Result<Vec<u8>> {
    std::fs::create_dir_all(work)?;
    let input = work.join("to-sign.der");
    let output = work.join("signature.bin");
    std::fs::write(&input, data)?;
    let status = Command::new("openssl")
        .args(["dgst", "-sha256", "-sign"])
        .arg(&key.key)
        .arg("-out")
        .arg(&output)
        .arg(&input)
        .status()
        .context("running openssl dgst")?;
    if !status.success() {
        bail!("openssl dgst -sign failed ({status})");
    }
    std::fs::read(&output).context("reading the signature")
}

// EDK2's variable store.

/// A GUID as UEFI lays it out: the first three fields little-endian.
fn guid(text: &str) -> [u8; 16] {
    let hex: Vec<u8> = text
        .split('-')
        .flat_map(|part| {
            part.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        })
        .collect();
    let mut out = [0u8; 16];
    out.copy_from_slice(&hex);
    out[..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    out
}

const GLOBAL_VARIABLE: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const IMAGE_SECURITY_DATABASE: &str = "d719b2cb-3d3a-4596-a3bc-dad00e67656f";
const SECURE_BOOT_ENABLE_DISABLE: &str = "f0a30bc7-af08-4556-99c4-001009c93a44";
const AUTHENTICATED_VARIABLE_STORE: &str = "aaf32c78-947b-439a-a180-2e144ec37792";
const CERT_X509: &str = "a5c059a1-94e4-4aa7-87b5-ab155c2bf072";
/// Who owns the test key's entries in the signature lists.
const OWNER: &str = "ca7c0de0-0000-4000-8000-00000000c0de";

/// NV | BS | RT | TIME_BASED_AUTHENTICATED_WRITE_ACCESS.
const AUTHENTICATED: u32 = 0x27;
/// NV | BS.
const NV_BS: u32 = 0x03;
const START_ID: u16 = 0x55aa;
const VAR_ADDED: u8 = 0x3f;
/// `AUTHENTICATED_VARIABLE_HEADER`'s size.
const HEADER: usize = 60;

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// An `EFI_SIGNATURE_LIST` with one X.509 certificate.
fn signature_list(cert: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&guid(CERT_X509));
    out.extend_from_slice(&u32::try_from(28 + 16 + cert.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&u32::try_from(16 + cert.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&guid(OWNER));
    out.extend_from_slice(cert);
    out
}

/// One variable, header, name and data, padded to 4 bytes with the
/// store's erased value.
fn variable(name: &str, vendor: &str, attributes: u32, data: &[u8]) -> Vec<u8> {
    let name = utf16z(name);
    let mut out = Vec::new();
    out.extend_from_slice(&START_ID.to_le_bytes());
    out.push(VAR_ADDED);
    out.push(0);
    out.extend_from_slice(&attributes.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes()); // MonotonicCount
    // TimeStamp: 2026-01-01 00:00:00, so that later writes have to be newer.
    let mut time = [0u8; 16];
    time[..2].copy_from_slice(&2026u16.to_le_bytes());
    time[2] = 1;
    time[3] = 1;
    out.extend_from_slice(&time);
    out.extend_from_slice(&0u32.to_le_bytes()); // PubKeyIndex
    out.extend_from_slice(&u32::try_from(name.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&guid(vendor));
    debug_assert_eq!(out.len(), HEADER);
    out.extend(name);
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0xff);
    out
}

/// `store` (an OVMF variable store) with `cert` enrolled as PK, KEK and
/// db, and Secure Boot enabled.
pub fn enroll(store: &[u8], cert: &[u8]) -> Result<Vec<u8>> {
    if store.get(40..44) != Some(b"_FVH") {
        bail!("not an OVMF variable store (no firmware volume header)");
    }
    let start = usize::from(u16::from_le_bytes([store[48], store[49]]));
    if store.get(start..start + 16) != Some(&guid(AUTHENTICATED_VARIABLE_STORE)[..]) {
        bail!("the variable store is not EDK2's authenticated format");
    }
    let size = u32::from_le_bytes(store[start + 16..start + 20].try_into()?) as usize;
    let end = start + size;
    // Past the variables already there.
    let mut at = start + 28;
    while store.get(at..at + 2) == Some(&START_ID.to_le_bytes()[..]) {
        let name_size = u32::from_le_bytes(store[at + 36..at + 40].try_into()?) as usize;
        let data_size = u32::from_le_bytes(store[at + 40..at + 44].try_into()?) as usize;
        if store[at + 2] == VAR_ADDED && store.get(at + HEADER..at + HEADER + name_size) == Some(&utf16z("PK")[..]) {
            bail!("the variable store has a PK already: start from a blank one");
        }
        at = (at + HEADER + name_size + data_size).next_multiple_of(4);
    }
    let list = signature_list(cert);
    let new = [
        variable("PK", GLOBAL_VARIABLE, AUTHENTICATED, &list),
        variable("KEK", GLOBAL_VARIABLE, AUTHENTICATED, &list),
        variable("db", IMAGE_SECURITY_DATABASE, AUTHENTICATED, &list),
        variable("SecureBootEnable", SECURE_BOOT_ENABLE_DISABLE, NV_BS, &[1]),
    ]
    .concat();
    if at + new.len() > end {
        bail!("no room in the variable store");
    }
    if store[at..at + new.len()].iter().any(|&b| b != 0xff) {
        bail!("the variable store's free space is not erased");
    }
    let mut out = store.to_vec();
    out[at..at + new.len()].copy_from_slice(&new);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oids() {
        assert_eq!(oid(SHA256), [0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01]);
        assert_eq!(oid(SPC_INDIRECT_DATA), [0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x01, 0x04]);
        assert_eq!(oid(SIGNED_DATA), [0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02]);
    }

    #[test]
    fn lengths() {
        assert_eq!(der(0x04, &[0; 3])[..2], [0x04, 3]);
        assert_eq!(der(0x04, &[0; 200])[..3], [0x04, 0x81, 200]);
        assert_eq!(der(0x04, &[0; 300])[..4], [0x04, 0x82, 0x01, 0x2c]);
        let value = der(0x30, &[0; 300]);
        assert_eq!(tlv(&value).unwrap(), (4, 300));
        assert_eq!(content(&value).unwrap().len(), 300);
        assert!(tlv(&value[..100]).is_err());
    }

    #[test]
    fn guids() {
        assert_eq!(
            guid(GLOBAL_VARIABLE),
            [0x61, 0xdf, 0xe4, 0x8b, 0xca, 0x93, 0xd2, 0x11, 0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]
        );
    }

    #[test]
    fn issuer_and_serial_of_a_certificate() {
        // A certificate's skeleton: version, serial, algorithm, issuer.
        let issuer = seq(&[&set(&[&seq(&[&oid(&[2, 5, 4, 3]), &der(0x0c, b"x")])])]);
        let tbs = seq(&[&der(0xa0, VERSION_1), &[0x02, 0x01, 0x2a], &seq(&[&oid(SHA256)]), &issuer]);
        let cert = seq(&[&tbs, &seq(&[&oid(SHA256)]), &der(0x03, &[0])]);
        assert_eq!(issuer_and_serial(&cert).unwrap(), seq(&[&issuer, &[0x02, 0x01, 0x2a]]));
    }

    /// A blank store laid out like OVMF's: firmware volume header, store
    /// header, erased space.
    fn blank_store() -> Vec<u8> {
        let mut store = vec![0xffu8; 0x2000];
        store[..0x48].fill(0);
        store[40..44].copy_from_slice(b"_FVH");
        store[48..50].copy_from_slice(&0x48u16.to_le_bytes());
        store[0x48..0x58].copy_from_slice(&guid(AUTHENTICATED_VARIABLE_STORE));
        store[0x58..0x5c].copy_from_slice(&0x1000u32.to_le_bytes());
        store[0x5c] = 0x5a;
        store[0x5d] = 0xfe;
        store[0x5e..0x64].fill(0);
        store
    }

    #[test]
    fn enrolment_appends_the_variables() {
        let cert = b"a certificate";
        let store = enroll(&blank_store(), cert).unwrap();
        let pk = &store[0x64..];
        assert_eq!(&pk[..4], &[0xaa, 0x55, VAR_ADDED, 0]);
        assert_eq!(u32::from_le_bytes(pk[4..8].try_into().unwrap()), AUTHENTICATED);
        assert_eq!(u32::from_le_bytes(pk[36..40].try_into().unwrap()), 6, "\"PK\" and a NUL in UTF-16");
        let data_size = u32::from_le_bytes(pk[40..44].try_into().unwrap()) as usize;
        assert_eq!(data_size, 28 + 16 + cert.len());
        let data = &pk[HEADER + 6..HEADER + 6 + data_size];
        assert_eq!(&data[..16], &guid(CERT_X509));
        assert!(data.ends_with(cert));
        // The next variable starts 4-aligned.
        let next = (0x64 + HEADER + 6 + data_size).next_multiple_of(4);
        assert_eq!(&store[next..next + 2], &[0xaa, 0x55]);
        assert!(enroll(&store, cert).unwrap_err().to_string().contains("PK already"));
        assert!(enroll(&[0; 100], cert).is_err());
    }
}
