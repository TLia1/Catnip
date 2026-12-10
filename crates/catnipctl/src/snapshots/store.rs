//! The kernel store on the ESP, `/EFI/catnip/store/`: kernels and
//! initramfs images named `<sha256>-<name>`, so snapshots that share a
//! kernel share one copy, and `captured.toml`, which says which images an
//! entry booted with each kernel version it had.
//!
//! The initramfs of a snapshot is not inside it (it is built into `/boot`),
//! so it must be captured while that kernel is installed: before snapper
//! takes a snapshot, before and after a kernel update, and on every sync.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use catnip_core::snapshot;
use catnip_core::toml::{self, Kind, Value};

use crate::sha256;

/// The capture index's file name, in the store.
pub const CAPTURED: &str = "captured.toml";
const CAPTURED_HEADER: &str =
    "# Written by catnipctl: the kernel and initramfs images each entry booted, by kernel version.";

/// What an entry booted while it had one kernel version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub entry: String,
    pub kernel_version: String,
    /// When it was last captured.
    pub date: String,
    /// File names in the store.
    pub kernel: String,
    pub initrds: Vec<String>,
}

impl Capture {
    pub fn files(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.kernel.as_str()).chain(self.initrds.iter().map(String::as_str))
    }
}

#[derive(Debug)]
pub struct Store {
    /// `/EFI/catnip/store` on the mounted ESP.
    pub dir: PathBuf,
}

impl Store {
    /// The path the bootloader opens a stored file by.
    #[must_use]
    pub fn efi_path(name: &str) -> String {
        format!("{}/{name}", snapshot::STORE)
    }

    /// The file name of an [`Self::efi_path`], if it is in the store.
    #[must_use]
    pub fn name_of(efi_path: &str) -> Option<&str> {
        let rest = efi_path.replace('\\', "/");
        let prefix = format!("{}/", snapshot::STORE);
        let start = rest.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()).then_some(prefix.len())?;
        let name = efi_path.get(start..)?;
        (!name.is_empty() && !name.contains(['/', '\\'])).then_some(name)
    }

    /// Copies `source` in, unless it is there already; returns its name.
    pub fn put(&self, source: &Path) -> io::Result<String> {
        let base = source.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        let hash = sha256::file(source)?;
        let name = format!("{hash}-{base}");
        let target = self.dir.join(&name);
        let size = fs::metadata(source)?.len();
        if fs::metadata(&target).is_ok_and(|m| m.len() == size) {
            return Ok(name);
        }
        let tmp = self.dir.join(format!("{name}.tmp"));
        let copied = (|| {
            fs::copy(source, &tmp)?;
            File::open(&tmp)?.sync_all()?;
            fs::rename(&tmp, &target)
        })();
        if let Err(e) = copied {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(name)
    }

    #[must_use]
    pub fn size(&self, name: &str) -> u64 {
        fs::metadata(self.dir.join(name)).map_or(0, |m| m.len())
    }

    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.dir.join(name).is_file()
    }

    /// The capture index; empty if there is none or it cannot be read.
    #[must_use]
    pub fn captures(&self) -> Vec<Capture> {
        fs::read_to_string(self.dir.join(CAPTURED)).map(|t| parse_captures(&t)).unwrap_or_default()
    }

    pub fn write_captures(&self, captures: &[Capture]) -> io::Result<()> {
        write_atomic(&self.dir.join(CAPTURED), write_captures(captures).as_bytes())
    }

    /// Deletes every stored file not in `keep`, and leftovers of copies cut
    /// short. Returns how many files and bytes went.
    pub fn collect(&self, keep: &BTreeSet<String>) -> io::Result<(usize, u64)> {
        let mut gone = (0, 0);
        for entry in fs::read_dir(&self.dir)?.flatten() {
            let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
            let ours =
                is_stored_name(&name) || (name.ends_with(".tmp") && is_stored_name(name.trim_end_matches(".tmp")));
            if !ours || keep.contains(&name) {
                continue;
            }
            let size = entry.metadata().map_or(0, |m| m.len());
            fs::remove_file(entry.path())?;
            gone.0 += 1;
            gone.1 += size;
        }
        Ok(gone)
    }

    /// The files in the store and their total size.
    #[must_use]
    pub fn usage(&self) -> (usize, u64) {
        let Ok(dir) = fs::read_dir(&self.dir) else { return (0, 0) };
        dir.flatten()
            .filter(|e| e.file_name().to_str().is_some_and(is_stored_name))
            .fold((0, 0), |(n, size), e| (n + 1, size + e.metadata().map_or(0, |m| m.len())))
    }
}

/// `<64 hex digits>-<name>`.
fn is_stored_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 65 && b[64] == b'-' && b[..64].iter().all(|c| c.is_ascii_hexdigit()) && !name.ends_with(".tmp")
}

/// Writes `path` whole or not at all: a temporary file, flushed, renamed over.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let written = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

pub fn parse_captures(text: &str) -> Vec<Capture> {
    let Ok(root) = toml::parse(text) else { return Vec::new() };
    let Some(Value { kind: Kind::Array(list), .. }) = root.get("capture") else { return Vec::new() };
    let mut out = Vec::new();
    for item in &list.items {
        let Kind::Table(t) = &item.kind else { continue };
        let string = |key: &str| match t.get(key) {
            Some(Value { kind: Kind::String(s), .. }) => Some(s.clone()),
            _ => None,
        };
        let initrds = match t.get("initrd") {
            Some(Value { kind: Kind::Array(a), .. }) => a
                .items
                .iter()
                .filter_map(|v| match &v.kind {
                    Kind::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let (Some(entry), Some(kernel_version), Some(kernel)) =
            (string("entry"), string("kernel_version"), string("kernel"))
        else {
            continue;
        };
        out.push(Capture { entry, kernel_version, date: string("date").unwrap_or_default(), kernel, initrds });
    }
    out
}

pub fn write_captures(captures: &[Capture]) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut out = format!("{CAPTURED_HEADER}\n");
    for c in captures {
        out.push_str(&format!(
            "\n[[capture]]\nentry = {}\nkernel_version = {}\ndate = {}\nkernel = {}\ninitrd = [{}]\n",
            q(&c.entry),
            q(&c.kernel_version),
            q(&c.date),
            q(&c.kernel),
            c.initrds.iter().map(|i| q(i)).collect::<Vec<_>>().join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_paths() {
        let name = format!("{}-vmlinuz-linux", "ab".repeat(32));
        assert!(is_stored_name(&name));
        assert!(!is_stored_name("captured.toml"));
        assert!(!is_stored_name(&format!("{}-", "ab".repeat(32))));
        let path = Store::efi_path(&name);
        assert_eq!(path, format!("/EFI/catnip/store/{name}"));
        assert_eq!(Store::name_of(&path), Some(name.as_str()));
        assert_eq!(Store::name_of(&path.replace('/', "\\")), Some(name.as_str()));
        assert_eq!(Store::name_of("/vmlinuz-linux"), None);
        assert_eq!(Store::name_of("/EFI/catnip/store/a/b"), None);
    }

    #[test]
    fn captures_round_trip() {
        let captures = vec![
            Capture {
                entry: "arch".into(),
                kernel_version: "6.12.4-arch1-1".into(),
                date: "2026-12-08T21:14:00+01:00".into(),
                kernel: "k".into(),
                initrds: vec!["u".into(), "i".into()],
            },
            Capture {
                entry: "a\"b".into(),
                kernel_version: "1".into(),
                date: String::new(),
                kernel: "k2".into(),
                initrds: Vec::new(),
            },
        ];
        assert_eq!(parse_captures(&write_captures(&captures)), captures);
        assert_eq!(parse_captures("not toml ["), []);
    }

    #[test]
    fn stores_once_and_collects() {
        let dir = std::env::temp_dir().join(format!("catnipctl-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("store")).unwrap();
        let store = Store { dir: dir.join("store") };
        let source = dir.join("vmlinuz-linux");
        fs::write(&source, "kernel").unwrap();
        let name = store.put(&source).unwrap();
        assert_eq!(
            name,
            format!(
                "{}-vmlinuz-linux",
                sha256::hex(&{
                    let mut h = sha256::Sha256::default();
                    h.update(b"kernel");
                    h.finish()
                })
            )
        );
        assert_eq!(store.put(&source).unwrap(), name);
        fs::write(&source, "another kernel").unwrap();
        let other = store.put(&source).unwrap();
        assert_ne!(other, name);
        fs::write(store.dir.join(format!("{other}.tmp")), "cut short").unwrap();
        fs::write(store.dir.join(CAPTURED), "kept").unwrap();
        assert_eq!(store.usage().0, 2);
        let keep: BTreeSet<String> = [name.clone()].into();
        assert_eq!(store.collect(&keep).unwrap().0, 2);
        assert!(store.has(&name) && !store.has(&other) && store.has(CAPTURED));
        fs::remove_dir_all(&dir).unwrap();
    }
}
