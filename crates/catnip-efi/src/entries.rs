//! M1's hard-coded entries.
//!
//! Until M2 brings `catnip.toml`, BLS entries and real discovery, Catnip
//! knows a fixed list: the Arch Linux kernels at the ESP root (where Arch
//! puts them when the ESP is mounted at `/boot`), Windows Boot Manager, and
//! the built-in actions. An entry is listed only when its files exist. The
//! Linux command line comes from `\EFI\catnip\cmdline` (see
//! [`catnip_core::cmdline`]).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::cmdline;
use catnip_core::entry::{EfiPath, Entry, EntryKind, VolumeRef};
use log::{info, warn};
use uefi::Handle;

use crate::{boot, volume};

/// Arch's kernel packages: `(package, title)`. Each installs
/// `/vmlinuz-<package>`, `/initramfs-<package>.img` and a fallback image.
const ARCH_KERNELS: &[(&str, &str)] = &[
    ("linux", "Arch Linux"),
    ("linux-lts", "Arch Linux LTS"),
    ("linux-zen", "Arch Linux Zen"),
    ("linux-hardened", "Arch Linux Hardened"),
];

/// Microcode images, loaded before the initramfs when present.
const MICROCODE: &[&str] = &["/intel-ucode.img", "/amd-ucode.img"];

const WINDOWS: &str = "/EFI/Microsoft/Boot/bootmgfw.efi";

/// The command-line file is a few hundred bytes; anything far bigger is a mistake.
const MAX_CMDLINE_FILE: usize = 16 * 1024;

/// The entries to show, operating systems first, then the built-in tools.
pub fn discover() -> Vec<Entry> {
    let mut entries = Vec::new();
    match volume::esp() {
        Some(esp) => arch_entries(esp, &mut entries),
        None => warn!("cannot find the volume Catnip was loaded from; skipping Linux entries"),
    }

    let windows = EfiPath::from_bls(WINDOWS);
    if volume::resolve(&VolumeRef::Auto, &windows).is_ok() {
        entries.push(Entry {
            id: "auto-windows".into(),
            title: "Windows Boot Manager".into(),
            kind: EntryKind::Efi { volume: VolumeRef::Auto, path: windows, args: None },
        });
    }

    if boot::firmware_setup_supported() {
        entries.push(tool("fw-setup", "Firmware setup", EntryKind::FirmwareSetup));
    }
    entries.push(tool("reboot", "Reboot", EntryKind::Reboot));
    entries.push(tool("shutdown", "Shut down", EntryKind::Shutdown));

    for entry in &entries {
        info!("entry {}: {}", entry.id, entry.title);
    }
    entries
}

fn arch_entries(esp: Handle, entries: &mut Vec<Entry>) {
    let microcode: Vec<EfiPath> =
        MICROCODE.iter().map(|path| EfiPath::from_bls(path)).filter(|path| volume::exists(esp, path)).collect();
    let cmdline = read_cmdline(esp);

    for (package, title) in ARCH_KERNELS {
        let kernel = EfiPath::from_bls(&format!("/vmlinuz-{package}"));
        if !volume::exists(esp, &kernel) {
            continue;
        }
        let images = [
            (String::from(*package), String::from(*title), format!("/initramfs-{package}.img")),
            (
                format!("{package}-fallback"),
                format!("{title} (fallback initramfs)"),
                format!("/initramfs-{package}-fallback.img"),
            ),
        ];
        for (id, title, initramfs) in images {
            let initramfs = EfiPath::from_bls(&initramfs);
            if !volume::exists(esp, &initramfs) {
                info!("{kernel} has no {initramfs}; skipping \"{title}\"");
                continue;
            }
            let mut initrds = microcode.clone();
            initrds.push(initramfs);
            let kind =
                EntryKind::Linux { volume: VolumeRef::Esp, kernel: kernel.clone(), initrds, cmdline: cmdline.clone() };
            entries.push(Entry { id: id.as_str().into(), title, kind });
        }
    }
}

fn read_cmdline(esp: Handle) -> String {
    let path = EfiPath::from_bls(cmdline::PATH);
    match volume::read_text(esp, &path, MAX_CMDLINE_FILE) {
        Ok(text) => {
            let cmdline = cmdline::parse(&text);
            info!("kernel command line from {path}: {cmdline}");
            cmdline
        }
        Err(e) => {
            warn!("no kernel command line: {path}: {e}");
            String::new()
        }
    }
}

fn tool(id: &str, title: &str, kind: EntryKind) -> Entry {
    Entry { id: id.into(), title: title.into(), kind }
}
