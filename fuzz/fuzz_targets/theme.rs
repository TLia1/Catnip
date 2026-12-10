//! A `theme.toml` from the ESP never makes Catnip panic: loaded with its
//! inheritance and checks, laid out on a small screen, drawn, and driven
//! with the arrows. Its widgets, templates and menus are all the
//! attacker's.
#![no_main]

use catnip_core::config::Scale;
use catnip_core::entry::{EfiPath, Entry, EntryKind, Origin, VolumeRef};
use catnip_core::key::Key;
use catnip_core::menu::{Menu, Options, Redraw};
use catnip_ui::compositor::Recorder;
use catnip_ui::{Gui, MemFiles, theme};
use libfuzzer_sys::fuzz_target;

fn entries() -> Vec<Entry> {
    let efi = |id: &str, title: &str| {
        let path = EfiPath::from_bls("/EFI/fuzz/fuzz.efi");
        Entry::new(id, title, EntryKind::Efi { volume: VolumeRef::Esp, path, args: None }, Origin::Config)
    };
    let mut linux = efi("linux", "Linux, with a title long enough to be cut short somewhere");
    linux.os_ids = vec!["arch".into()];
    vec![
        linux,
        efi("windows", "Windows"),
        efi("other", "Other"),
        Entry::new("reboot", "Reboot", EntryKind::Reboot, Origin::Builtin),
        Entry::new("shutdown", "Shut down", EntryKind::Shutdown, Origin::Builtin),
    ]
}

fuzz_target!(|data: &[u8]| {
    // The first byte picks the screen: from tiny to small.
    let Some((&size, text)) = data.split_first() else { return };
    let (w, h) = [(320, 200), (640, 480), (97, 61), (800, 600)][usize::from(size % 4)];
    let scale = if size & 4 == 0 { Scale::Auto } else { Scale::Factor(1.5) };
    let files = MemFiles::default().with("/EFI/catnip/themes/fuzz/theme.toml", text);
    let loaded = theme::load(Some("fuzz"), None, &files);
    let mut menu = Menu::new(entries(), Options { default: Some(0), timeout_ms: Some(3000), ..Options::default() });
    let Ok(mut gui) = Gui::new(w, h, &loaded.theme, scale, &files, menu.entries()) else { return };
    let mut screen = Recorder::new(w, h).unwrap();
    let all = Redraw { all: true, selection: None, countdown: false, editor: false };
    gui.draw(&mut menu, all, &mut screen);
    for key in [Key::Right, Key::Down, Key::Left, Key::Up, Key::End, Key::PageUp, Key::Char('p'), Key::Escape] {
        let update = menu.on_key(key);
        gui.draw(&mut menu, update.redraw, &mut screen);
    }
    let update = menu.on_tick(1500);
    gui.draw(&mut menu, update.redraw, &mut screen);
});
