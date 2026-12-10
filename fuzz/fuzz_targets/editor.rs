//! Any key sequence keeps the editor's cursors in bounds, its warnings in
//! step with its line, and boots something `apply` can build.
//!
//! Input: the starting command line, a NUL, then one key per byte.
#![no_main]

use catnip_core::cmdline::{self, Context};
use catnip_core::editor::{self, Editor, Field, Outcome};
use catnip_core::entry::{EfiPath, Entry, EntryKind, Origin, VolumeRef};
use catnip_core::guid::Guid;
use catnip_core::key::Key;
use libfuzzer_sys::fuzz_target;

const SPECIAL: &[Key] = &[
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Right,
    Key::Home,
    Key::End,
    Key::PageUp,
    Key::PageDown,
    Key::Delete,
    Key::CtrlLeft,
    Key::CtrlRight,
    Key::Function(2),
    Key::Function(10),
    Key::Other,
    Key::Enter,
    Key::Escape,
];

fn key(byte: u8) -> Key {
    match byte {
        0x80..=0x8f => SPECIAL[usize::from(byte - 0x80)],
        // Control codes become Tab, Backspace, Esc and Ctrl+letter.
        _ => Key::from_char(char::from(byte)),
    }
}

fuzz_target!(|data: &[u8]| {
    let (start, keys) = match data.iter().position(|&b| b == 0) {
        Some(at) => (&data[..at], &data[at + 1..]),
        None => (data, &[][..]),
    };
    let start = String::from_utf8_lossy(start);
    // An odd first key byte picks a UKI instead of a kernel.
    let kind = if keys.first().is_some_and(|b| b & 1 == 1) {
        EntryKind::Uki {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Linux/arch.efi"),
            cmdline: None,
            embedded_cmdline: Some(start.to_string()),
        }
    } else {
        EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/vmlinuz-linux"),
            initrds: vec![EfiPath::from_bls("/initramfs-linux.img")],
            cmdline: start.to_string(),
            legacy_initrd: false,
        }
    };
    let entry = Entry::new("arch", "Arch Linux", kind, Origin::Config);
    let presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"].map(String::from);
    let partitions = vec![Guid::parse("ca7c0de0-0000-4000-8000-00000000f00d").unwrap()];
    let mut e = Editor::open(0, &entry, &presets, Some(partitions.clone())).unwrap();
    e.allow_saving(Some("quiet".into()));
    e.set_width(usize::from(keys.get(1).copied().unwrap_or(76)).max(1));
    for &byte in keys {
        let outcome = e.handle(key(byte));
        for field in [Field::Kernel, Field::Initrds, Field::Cmdline] {
            let line = e.line(field);
            assert!(line.cursor() <= line.chars().len());
            assert!(line.chars().len() <= editor::MAX_LEN);
        }
        assert!(e.chip() < e.presets().len().max(1));
        match outcome {
            Outcome::Stay { .. } => {}
            Outcome::Boot | Outcome::Save => {
                let booted = e.apply(&entry);
                assert_eq!(booted.id, entry.id);
                if !e.is_modified() {
                    assert_eq!(booted.kind, entry.kind);
                }
            }
            Outcome::Cancel => return,
        }
    }
    // Checked once, at the end: the check is the slow part.
    let cx = Context { partitions: Some(&partitions) };
    assert_eq!(e.warnings(), cmdline::check(e.line(Field::Cmdline).chars(), &cx));
});
