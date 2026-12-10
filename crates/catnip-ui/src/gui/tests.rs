//! The graphical UI on the host: every screen at several sizes, and what
//! each kind of update sends to the display.
//!
//! With `CATNIP_SCREENSHOTS=<dir>` set, the frames are also written there
//! as PNG files, to look at.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use catnip_core::config::Scale;
use catnip_core::diag::Problem;
use catnip_core::entry::{EfiPath, Entry, EntryKind, Origin, Tries, VolumeRef};
use catnip_core::menu::{ErrorReport, Key, Menu, Options, Redraw, Update};

use super::*;
use crate::compositor::Recorder;

fn linux(id: &str, title: &str, cmdline: &str) -> Entry {
    let kind = EntryKind::Linux {
        volume: VolumeRef::Esp,
        kernel: EfiPath::from_bls("/vmlinuz-linux"),
        initrds: vec![EfiPath::from_bls("/initramfs-linux.img")],
        cmdline: cmdline.into(),
        legacy_initrd: false,
    };
    Entry::new(id, title, kind, Origin::Config)
}

fn entries() -> Vec<Entry> {
    let mut arch = linux("arch", "Arch Linux", "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw quiet");
    arch.subtitle = Some("6.12.10-arch1-1".into());
    let mut fallback = linux("arch-fallback", "Arch Linux (fallback initramfs)", "root=/dev/nvme0n1p2 rw");
    fallback.parent = Some(catnip_core::entry::EntryId::new("arch"));
    let uki = Entry::new(
        "fedora.efi",
        "Fedora Linux 41 (Workstation Edition)",
        EntryKind::Uki {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Linux/fedora.efi"),
            cmdline: None,
            embedded_cmdline: Some("rhgb quiet".into()),
        },
        Origin::Uki,
    );
    let windows = Entry::new(
        "auto-windows",
        "Windows Boot Manager",
        EntryKind::Efi {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Microsoft/Boot/bootmgfw.efi"),
            args: None,
        },
        Origin::Auto,
    );
    let mut bad = linux("old", "Arch Linux 6.11 (old kernel, this title is long enough to be cut short)", "quiet");
    bad.tries = Some(Tries { left: 0, done: 3 });
    let tool = |id: &str, title: &str, kind| Entry::new(id, title, kind, Origin::Builtin);
    vec![
        arch,
        fallback,
        uki,
        windows,
        bad,
        tool("firmware", "Firmware setup", EntryKind::FirmwareSetup),
        tool("reboot", "Reboot", EntryKind::Reboot),
        tool("shutdown", "Shut down", EntryKind::Shutdown),
    ]
}

fn menu(problems: bool) -> Menu {
    let problems = if problems {
        vec![Problem::warning("catnip.toml", None, "unknown key `boot.timout`; did you mean `timeout`?")]
    } else {
        Vec::new()
    };
    Menu::new(
        entries(),
        Options {
            default: Some(0),
            timeout_ms: Some(5000),
            problems,
            editor: catnip_core::menu::EditorOptions {
                presets: vec!["nomodeset".into(), "systemd.unit=rescue.target".into()],
                ..Default::default()
            },
            ..Options::default()
        },
    )
}

const ALL: Redraw = Redraw { all: true, selection: None, countdown: false, editor: false };

/// Draws `update` and checks the display got exactly the frame.
fn step(gui: &mut Gui, menu: &mut Menu, screen: &mut Recorder, update: Update) -> i64 {
    screen.blits.clear();
    gui.draw(menu, update.redraw, screen);
    assert_eq!(screen.screen.pixels(), gui.frame().pixels(), "the display missed part of the frame");
    screen.blits.iter().map(Rect::area).sum()
}

fn save(name: &str, canvas: &Canvas) {
    let Some(dir) = std::env::var_os("CATNIP_SCREENSHOTS") else { return };
    let rgba: Vec<u8> = canvas
        .pixels()
        .iter()
        .flat_map(|&p| {
            let c = crate::color::unpremul(p | 0xFF00_0000);
            [c.r, c.g, c.b, 255]
        })
        .collect();
    let path = std::path::Path::new(&dir).join(alloc::format!("{name}.png"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, crate::testdata::png(canvas.width(), canvas.height(), &rgba)).unwrap();
}

#[test]
fn every_screen_at_every_size() {
    for (w, h) in [(640, 480), (1280, 800), (1366, 768), (1920, 1080), (3840, 2160)] {
        let start = std::time::Instant::now();
        let mut gui = Gui::new(w, h, Theme::default_list(), Scale::Auto).unwrap();
        let mut menu = menu(true);
        let mut screen = Recorder::new(w, h).unwrap();
        let full = i64::from(w) * i64::from(h);
        assert_eq!(step(&mut gui, &mut menu, &mut screen, Update { redraw: ALL, ..Update::default() }), full);
        std::eprintln!("{w}x{h}: first frame in {:?} (debug build)", start.elapsed());
        save(&alloc::format!("menu-{w}x{h}"), gui.frame());

        // A tick that changes the seconds: only the countdown line.
        let update = menu.on_tick(1000);
        assert!(update.redraw.countdown);
        let area = step(&mut gui, &mut menu, &mut screen, update);
        assert!(area > 0 && area < full / 20, "{w}x{h}: countdown redraw {area}");

        // Down: two rows, the details and the hints; the countdown stops.
        let update = menu.on_key(Key::Down);
        let area = step(&mut gui, &mut menu, &mut screen, update);
        assert!(area < full / 3, "{w}x{h}: selection redraw {area} of {full}");
        save(&alloc::format!("menu-{w}x{h}-down"), gui.frame());

        // To the end and back scrolls the list on small screens.
        for _ in 0..10 {
            let update = menu.on_key(Key::Down);
            step(&mut gui, &mut menu, &mut screen, update);
        }
        save(&alloc::format!("menu-{w}x{h}-end"), gui.frame());
        let update = menu.on_key(Key::Home);
        step(&mut gui, &mut menu, &mut screen, update);

        // The editor: whole screen, then only the rows a key changes.
        let update = menu.on_key(Key::Char('e'));
        assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
        for c in " nomodset".chars() {
            let update = menu.on_key(Key::Char(c));
            let area = step(&mut gui, &mut menu, &mut screen, update);
            assert!(area < full / 3, "{w}x{h}: editor redraw {area} of {full}");
        }
        save(&alloc::format!("editor-{w}x{h}"), gui.frame());
        let update = menu.on_key(Key::Tab);
        step(&mut gui, &mut menu, &mut screen, update);
        let update = menu.on_key(Key::Tab);
        step(&mut gui, &mut menu, &mut screen, update);
        save(&alloc::format!("editor-{w}x{h}-chips"), gui.frame());
        for key in [Key::Escape, Key::Escape] {
            let update = menu.on_key(key);
            step(&mut gui, &mut menu, &mut screen, update);
        }
        assert_eq!(menu.view(), &View::Menu);

        // The log and the problems.
        gui.set_log(|| {
            (0..200)
                .map(|i| {
                    (
                        if i % 7 == 0 { log::Level::Warn } else { log::Level::Info },
                        alloc::format!("[    0.{i:06}] line {i} of the log"),
                    )
                })
                .collect()
        });
        let update = menu.on_key(Key::Char('l'));
        step(&mut gui, &mut menu, &mut screen, update);
        save(&alloc::format!("log-{w}x{h}"), gui.frame());
        let update = menu.on_key(Key::Up);
        step(&mut gui, &mut menu, &mut screen, update);
        let update = menu.on_key(Key::Escape);
        step(&mut gui, &mut menu, &mut screen, update);
        let update = menu.on_key(Key::Char('p'));
        step(&mut gui, &mut menu, &mut screen, update);
        save(&alloc::format!("problems-{w}x{h}"), gui.frame());
        let update = menu.on_key(Key::Escape);
        step(&mut gui, &mut menu, &mut screen, update);

        // A boot that failed.
        let update = menu.boot_failed(ErrorReport {
            title: "Cannot boot Arch Linux".into(),
            lines: vec![
                "LoadImage failed: LOAD_ERROR".into(),
                "\\vmlinuz-linux is not an EFI application. Is it a kernel built with CONFIG_EFI_STUB?".into(),
            ],
        });
        assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
        save(&alloc::format!("error-{w}x{h}"), gui.frame());
        let update = menu.on_key(Key::Char('x'));
        step(&mut gui, &mut menu, &mut screen, update);
        assert_eq!(menu.view(), &View::Menu);

        gui.clear(&mut screen);
        assert!(screen.screen.pixels().iter().all(|&p| p == Color::BLACK.premul()));
    }
}

#[test]
fn empty_menu_and_no_banner() {
    let mut gui = Gui::new(800, 600, Theme::default_list(), Scale::Factor(1.0)).unwrap();
    let mut menu = Menu::new(Vec::new(), Options::default());
    let mut screen = Recorder::new(800, 600).unwrap();
    step(&mut gui, &mut menu, &mut screen, Update { redraw: ALL, ..Update::default() });
    save("menu-empty", gui.frame());
    // Text was drawn: there are pixels in the warning colour's red channel range.
    let warning = Theme::default_list().palette.warning;
    assert!(
        gui.frame().pixels().iter().any(|&p| crate::color::unpremul(p).r.abs_diff(warning.r) < 8
            && crate::color::unpremul(p).g.abs_diff(warning.g) < 8)
    );
}

#[test]
fn small_and_odd_screens() {
    assert_eq!(Gui::new(200, 100, Theme::default_list(), Scale::Auto).unwrap_err(), GuiError::TooSmall);
    for (w, h, scale) in [(320, 240, Scale::Auto), (800, 600, Scale::Factor(4.0)), (1024, 768, Scale::Factor(0.5))] {
        let mut gui = Gui::new(w, h, Theme::default_list(), scale).unwrap();
        let mut menu = menu(true);
        let mut screen = Recorder::new(w, h).unwrap();
        step(&mut gui, &mut menu, &mut screen, Update { redraw: ALL, ..Update::default() });
        for key in [Key::End, Key::Char('e'), Key::Char('x'), Key::Escape, Key::Escape, Key::Char('l')] {
            let update = menu.on_key(key);
            step(&mut gui, &mut menu, &mut screen, update);
        }
    }
}

#[test]
fn the_default_logo_loads() {
    // 40 logical pixels at 1x, 1.5x and 2x: the header's size.
    for (height, side) in [(600, 40), (1600, 60), (2000, 80)] {
        let gui = Gui::new(800, height, Theme::default_list(), Scale::Auto).unwrap();
        let logo = gui.logo.as_ref().expect("the built-in logo decodes");
        assert_eq!((logo.width(), logo.height()), (side, side));
    }
}

#[test]
fn a_broken_logo_is_left_out() {
    let mut theme = Theme::default_list();
    theme.logo = Some(b"not an image");
    let gui = Gui::new(800, 600, theme, Scale::Auto).unwrap();
    assert!(gui.logo.is_none());
    let _ = String::new().to_string();
}
