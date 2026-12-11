//! The graphical UI on the host: every screen of both bundled themes at
//! several sizes, what each kind of update sends to the display, icons,
//! arrow keys in a grid, the snapshot list, and themes with broken files.
//!
//! With `CATNIP_SCREENSHOTS=<dir>` set, the frames are also written there
//! as PNG files, to look at.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use catnip_core::config::Scale;
use catnip_core::diag::Problem;
use catnip_core::entry::{EfiPath, Entry, EntryKind, Origin, Tries, VolumeRef};
use catnip_core::key::Key;
use catnip_core::menu::{ErrorReport, Menu, Options, Redraw, Update};
use catnip_core::snapshot::{self, Snapshot};

use super::*;
use crate::compositor::Recorder;
use crate::files::{MemFiles, NoFiles};
use crate::theme::ColorSpec;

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

/// Snapper's numbering, newest first: a pre/post pair, then singles, the
/// oldest without a kernel.
fn snapshots() -> Vec<Snapshot> {
    let snap = |number: u64, kind, date: &str, title: &str| Snapshot {
        group: "root".into(),
        number,
        title: title.into(),
        date: date.into(),
        kind,
        pre: None,
        kernel_version: Some("6.12.4-arch1-1".into()),
        kernel: Some(EfiPath::from_bls("/EFI/catnip/store/9f2c-vmlinuz-linux")),
        initrds: vec![EfiPath::from_bls("/EFI/catnip/store/1ab3-initramfs-linux.img")],
        options: alloc::format!(
            "root=/dev/nvme0n1p2 rw rootflags=subvol=/@snapshots/{number}/snapshot catnip.overlay=1"
        ),
        readonly: true,
        unavailable: None,
    };
    let mut post = snap(143, snapshot::Kind::Post, "2026-12-08T21:16:40+01:00", "pacman -Syu");
    post.pre = Some(142);
    let mut out = vec![post, snap(142, snapshot::Kind::Pre, "2026-12-08T21:14:02+01:00", "pacman -Syu")];
    for n in (100..141).rev() {
        let date = alloc::format!("2026-11-{:02}T{:02}:00:00+01:00", 1 + (n - 100) / 2, n % 2 * 12);
        out.push(snap(n, snapshot::Kind::Single, &date, "timeline"));
    }
    let mut old = snap(99, snapshot::Kind::Single, "2026-10-30T09:00:00+01:00", "timeline");
    old.kernel = None;
    old.unavailable = Some("no initramfs was captured for 6.11.9-arch1-1".into());
    out.push(old);
    out
}

fn entries() -> Vec<Entry> {
    let mut arch = linux("arch", "Arch Linux", "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw quiet");
    arch.subtitle = Some("6.12.10-arch1-1".into());
    arch.os_ids = vec!["arch".into()];
    arch.snapshots = snapshots();
    let mut fallback = linux("arch-fallback", "Arch Linux (fallback initramfs)", "root=/dev/nvme0n1p2 rw");
    fallback.parent = Some(catnip_core::entry::EntryId::new("arch"));
    fallback.os_ids = vec!["arch".into()];
    let mut uki = Entry::new(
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
    uki.os_ids = vec!["fedora".into()];
    let mut windows = Entry::new(
        "auto-windows",
        "Windows Boot Manager",
        EntryKind::Efi {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Microsoft/Boot/bootmgfw.efi"),
            args: None,
        },
        Origin::Auto,
    );
    windows.os_ids = vec!["windows".into()];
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

fn menu_with(entries: Vec<Entry>, problems: bool) -> Menu {
    let problems = if problems {
        vec![Problem::warning("catnip.toml", None, "unknown key `boot.timout`; did you mean `timeout`?")]
    } else {
        Vec::new()
    };
    Menu::new(
        entries,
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

fn menu(problems: bool) -> Menu {
    menu_with(entries(), problems)
}

const ALL: Redraw =
    Redraw { all: true, selection: None, countdown: false, editor: false, snapshots: false, password: false };

fn themes() -> [Theme; 2] {
    [Theme::builtin("default-list").unwrap(), Theme::builtin("default-grid").unwrap()]
}

fn gui(theme: &Theme, w: u32, h: u32, scale: Scale, menu: &Menu) -> Gui {
    Gui::new(w, h, theme, scale, &NoFiles, menu.entries()).unwrap()
}

/// Draws `update` and checks the display got exactly the frame.
fn step(gui: &mut Gui, menu: &mut Menu, screen: &mut Recorder, update: Update) -> i64 {
    screen.blits.clear();
    gui.draw(menu, update.redraw, screen);
    assert_eq!(screen.screen.pixels(), gui.frame().pixels(), "the display missed part of the frame");
    screen.blits.iter().map(Rect::area).sum()
}

fn first(gui: &mut Gui, menu: &mut Menu, screen: &mut Recorder) -> i64 {
    step(gui, menu, screen, Update { redraw: ALL, ..Update::default() })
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

/// A palette colour of `theme`, written as a literal there.
fn palette(theme: &Theme, name: &str) -> Color {
    match theme.palette(name) {
        Some(ColorSpec::Literal(c)) => *c,
        other => panic!("{name}: {other:?}"),
    }
}

/// Whether some pixel of `rect` is near `color`.
fn shows(canvas: &Canvas, rect: Rect, color: Color) -> bool {
    let r = rect.intersect(&canvas.bounds());
    (r.y..r.bottom()).any(|y| {
        (r.x..r.right()).any(|x| {
            let p = crate::color::unpremul(canvas.pixel(x, y));
            p.r.abs_diff(color.r) < 8 && p.g.abs_diff(color.g) < 8 && p.b.abs_diff(color.b) < 8
        })
    })
}

#[test]
fn every_screen_of_both_themes_at_every_size() {
    for theme in themes() {
        let id = theme.id.clone();
        for (w, h) in [(640, 480), (1280, 800), (1366, 768), (1920, 1080), (3840, 2160)] {
            let start = std::time::Instant::now();
            let mut menu = menu(true);
            let mut gui = gui(&theme, w, h, Scale::Auto, &menu);
            let mut screen = Recorder::new(w, h).unwrap();
            let full = i64::from(w) * i64::from(h);
            assert_eq!(first(&mut gui, &mut menu, &mut screen), full);
            std::eprintln!("{id} {w}x{h}: first frame in {:?} (debug build)", start.elapsed());
            save(&alloc::format!("{id}-menu-{w}x{h}"), gui.frame());

            // A tick that changes the seconds: only the countdown line.
            let update = menu.on_tick(1000);
            assert!(update.redraw.countdown);
            let area = step(&mut gui, &mut menu, &mut screen, update);
            assert!(area > 0 && area < full / 12, "{id} {w}x{h}: countdown redraw {area}");
            // Nothing changed: nothing sent.
            assert_eq!(step(&mut gui, &mut menu, &mut screen, Update::default()), 0);

            // An arrow: two items (or the menu, if it scrolled), the
            // details and the hints; the countdown stops.
            let update = menu.on_key(Key::Down);
            assert!(update.redraw.selection.is_some());
            let area = step(&mut gui, &mut menu, &mut screen, update);
            assert!(area < full / 2, "{id} {w}x{h}: selection redraw {area} of {full}");
            save(&alloc::format!("{id}-menu-{w}x{h}-down"), gui.frame());

            // To the end and back scrolls a list on small screens.
            for _ in 0..10 {
                let update = menu.on_key(Key::Down);
                step(&mut gui, &mut menu, &mut screen, update);
            }
            save(&alloc::format!("{id}-menu-{w}x{h}-end"), gui.frame());
            let update = menu.on_key(Key::Home);
            step(&mut gui, &mut menu, &mut screen, update);
            assert_eq!(menu.selected(), 0);

            // The editor: whole screen, then only the rows a key changes.
            let update = menu.on_key(Key::Char('e'));
            assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
            for c in " nomodset".chars() {
                let update = menu.on_key(Key::Char(c));
                let area = step(&mut gui, &mut menu, &mut screen, update);
                assert!(area < full / 3, "{id} {w}x{h}: editor redraw {area} of {full}");
            }
            save(&alloc::format!("{id}-editor-{w}x{h}"), gui.frame());
            for key in [Key::Tab, Key::Tab, Key::Escape, Key::Escape] {
                let update = menu.on_key(key);
                step(&mut gui, &mut menu, &mut screen, update);
            }
            assert_eq!(menu.view(), &View::Menu);

            // The snapshot list: whole screen, then only the rows a move
            // changes, or the list if it scrolled.
            let update = menu.on_key(Key::Char('s'));
            assert_eq!(menu.view(), &View::Snapshots);
            assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
            save(&alloc::format!("{id}-snapshots-{w}x{h}"), gui.frame());
            for (key, most) in [(Key::Right, full / 8), (Key::Down, full / 8), (Key::End, full), (Key::PageUp, full)] {
                let update = menu.on_key(key);
                assert!(update.redraw.snapshots, "{key:?}");
                let area = step(&mut gui, &mut menu, &mut screen, update);
                assert!(area > 0 && area < most, "{id} {w}x{h}: {key:?} redraws {area} of {full}");
            }
            save(&alloc::format!("{id}-snapshots-{w}x{h}-scrolled"), gui.frame());
            let update = menu.on_key(Key::Escape);
            assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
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
            for (key, name) in [(Key::Char('l'), "log"), (Key::Up, ""), (Key::Escape, ""), (Key::Char('p'), "problems")]
            {
                let update = menu.on_key(key);
                step(&mut gui, &mut menu, &mut screen, update);
                if !name.is_empty() {
                    save(&alloc::format!("{id}-{name}-{w}x{h}"), gui.frame());
                }
            }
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
            save(&alloc::format!("{id}-error-{w}x{h}"), gui.frame());
            let update = menu.on_key(Key::Char('x'));
            step(&mut gui, &mut menu, &mut screen, update);
            assert_eq!(menu.view(), &View::Menu);

            gui.clear(&mut screen);
            assert!(screen.screen.pixels().iter().all(|&p| p == Color::BLACK.premul()));
        }
    }
}

#[test]
fn the_password_card_redraws_only_its_field() {
    let hash = catnip_core::password::Hash::new(b"pw", b"saltsalt", 1000);
    for theme in themes() {
        let mut menu = Menu::new(
            vec![linux("arch", "Arch Linux", "root=/dev/sda2 rw")],
            Options {
                default: Some(0),
                editor: catnip_core::menu::EditorOptions {
                    access: catnip_core::lockdown::EditorAccess::Password(hash.clone()),
                    ..Default::default()
                },
                ..Options::default()
            },
        );
        let (w, h) = (1280, 800);
        let mut gui = gui(&theme, w, h, Scale::Factor(1.0), &menu);
        let mut screen = Recorder::new(w, h).unwrap();
        first(&mut gui, &mut menu, &mut screen);
        let full = i64::from(w) * i64::from(h);
        let update = menu.on_key(Key::Char('e'));
        assert_eq!(menu.view(), &View::Password);
        assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
        let accent = palette(&theme, "accent");
        assert!(shows(gui.frame(), gui.password.field, accent), "{}: the caret", theme.id);
        for c in "abc".chars() {
            let update = menu.on_key(Key::Char(c));
            let area = step(&mut gui, &mut menu, &mut screen, update);
            assert!(area > 0 && area < full / 10, "{}: a key redraws {area} pixels", theme.id);
        }
        save(&alloc::format!("{}-password", theme.id), gui.frame());
        let update = menu.on_key(Key::Enter);
        assert!(update.password.is_some());
        step(&mut gui, &mut menu, &mut screen, update);
        let error = palette(&theme, "error");
        assert!(shows(gui.frame(), gui.password.status, error), "{}: the wrong-password line", theme.id);
        save(&alloc::format!("{}-password-wrong", theme.id), gui.frame());
        // The wait ends: the status line changes on a tick.
        let update = menu.on_tick(1000);
        assert!(update.redraw.password);
        let area = step(&mut gui, &mut menu, &mut screen, update);
        assert!(area > 0 && area < full / 10);
        let update = menu.on_key(Key::Escape);
        assert_eq!(step(&mut gui, &mut menu, &mut screen, update), full);
        assert_eq!(menu.view(), &View::Menu);
    }
}

#[test]
fn an_empty_menu_says_so() {
    for theme in themes() {
        let mut menu = Menu::new(Vec::new(), Options::default());
        let mut gui = gui(&theme, 800, 600, Scale::Factor(1.0), &menu);
        let mut screen = Recorder::new(800, 600).unwrap();
        first(&mut gui, &mut menu, &mut screen);
        save(&alloc::format!("{}-menu-empty", theme.id), gui.frame());
        let warning = palette(&theme, "warning");
        assert!(shows(gui.frame(), gui.frame().bounds(), warning), "{}", theme.id);
    }
}

#[test]
fn small_and_odd_screens() {
    let menu0 = menu(true);
    assert_eq!(
        Gui::new(200, 100, &Theme::default_list(), Scale::Auto, &NoFiles, menu0.entries()).unwrap_err(),
        GuiError::TooSmall
    );
    for theme in themes() {
        for (w, h, scale) in [(320, 240, Scale::Auto), (800, 600, Scale::Factor(4.0)), (1024, 768, Scale::Factor(0.5))]
        {
            let mut menu = menu(true);
            let mut gui = gui(&theme, w, h, scale, &menu);
            let mut screen = Recorder::new(w, h).unwrap();
            first(&mut gui, &mut menu, &mut screen);
            for key in [Key::End, Key::Right, Key::Up, Key::Char('e'), Key::Char('x'), Key::Escape, Key::Escape] {
                let update = menu.on_key(key);
                step(&mut gui, &mut menu, &mut screen, update);
            }
            for (_, rect) in gui.widgets() {
                assert!(gui.frame().bounds().contains_rect(&rect) || rect.is_empty(), "{rect:?} off {w}x{h}");
            }
        }
    }
}

#[test]
fn the_logo_scales_with_the_display() {
    // 40 logical pixels at 1x, 1.5x and 2x.
    for (height, side) in [(600, 40), (1600, 60), (2000, 80)] {
        let mut menu = menu(false);
        let mut gui = gui(&Theme::default_list(), 800, height, Scale::Auto, &menu);
        let mut screen = Recorder::new(800, height).unwrap();
        first(&mut gui, &mut menu, &mut screen);
        let (_, logo) = gui.widgets().into_iter().find(|(kind, _)| *kind == "image").unwrap();
        assert_eq!((logo.w, logo.h), (side, side));
    }
}

/// A theme on the ESP, extending a bundled one.
fn esp_theme(toml: &str, files: MemFiles) -> (Theme, MemFiles) {
    let files = files.with("/EFI/catnip/themes/t/theme.toml", toml);
    let loaded = theme::load(Some("t"), None, &files);
    assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
    assert!(!loaded.fallback);
    (loaded.theme, files)
}

#[test]
fn a_broken_image_or_font_is_reported_and_replaced() {
    let (theme, files) = esp_theme(
        r#"
[theme]
extends = "default-list"
[fonts]
title = { file = "fonts/missing.ttf", size = 26 }
[background]
image = "bg.png"
[[widget]]
type = "image"
file = "logo.png"
anchor = "top-left"
[[widget]]
type = "menu"
"#,
        MemFiles::default().with("/EFI/catnip/themes/t/logo.png", "not an image"),
    );
    let mut menu = menu(false);
    let mut gui = Gui::new(800, 600, &theme, Scale::Auto, &files, menu.entries()).unwrap();
    let problems: Vec<String> = gui.take_problems().iter().map(|p| alloc::format!("{p}")).collect();
    assert_eq!(problems.len(), 3, "{problems:#?}");
    assert!(problems[0].starts_with("/EFI/catnip/themes/t/fonts/missing.ttf: cannot be used as a font (not found)"));
    assert!(problems[1].starts_with("/EFI/catnip/themes/t/bg.png: cannot be used as the background (not found)"));
    assert!(problems[2].starts_with("/EFI/catnip/themes/t/logo.png: cannot be used as an image"));
    assert!(gui.take_problems().is_empty(), "given once");
    // The image is left out; the menu and the added banner are there.
    let mut screen = Recorder::new(800, 600).unwrap();
    first(&mut gui, &mut menu, &mut screen);
    let kinds: Vec<&str> = gui.widgets().iter().map(|(k, _)| *k).collect();
    assert_eq!(kinds, ["menu", "message"]);
}

#[test]
fn icons_come_from_the_theme_then_the_shared_folder_then_built_in() {
    let png = crate::testdata::png(4, 4, &[255; 64]);
    let (theme, files) = esp_theme(
        "[theme]\nextends = \"default-grid\"\n",
        MemFiles::default()
            .with("/EFI/catnip/themes/t/icons/arch.png", png.clone())
            .with("/EFI/catnip/icons/fedora.png", png.clone())
            .with("/EFI/catnip/icons/arch.png", png),
    );
    let menu = menu(false);
    let gui = Gui::new(1280, 800, &theme, Scale::Auto, &files, menu.entries()).unwrap();
    let sources: Vec<Option<&str>> = (0..menu.entries().len()).map(|i| gui.scene.icons.source(i)).collect();
    assert_eq!(
        sources,
        [
            Some("/EFI/catnip/themes/t/icons/arch.png"),
            Some("/EFI/catnip/themes/t/icons/arch.png"),
            Some("/EFI/catnip/icons/fedora.png"),
            Some("@icons/windows"),
            Some("@icons/generic-linux"),
            Some("@icons/fw-setup"),
            Some("@icons/reboot"),
            Some("@icons/shutdown"),
        ]
    );
    // The default grid's parent's icons folder is searched too, after its own.
    assert_eq!(
        theme.icon_dirs,
        [
            "/EFI/catnip/themes/t/icons",
            "/EFI/catnip/themes/default-grid/icons",
            "/EFI/catnip/themes/default-list/icons"
        ]
    );
}

#[test]
fn arrows_move_through_the_grid_and_between_menus() {
    let theme = Theme::builtin("default-grid").unwrap();
    let mut menu = menu(false);
    let mut gui = gui(&theme, 1920, 1080, Scale::Auto, &menu);
    let mut screen = Recorder::new(1920, 1080).unwrap();
    first(&mut gui, &mut menu, &mut screen);
    assert!(menu.moves_sideways());
    let mut press = |key, menu: &mut Menu| {
        let update = menu.on_key(key);
        step(&mut gui, menu, &mut screen, update);
        menu.entries()[menu.selected()].id.as_str().to_string()
    };
    // Five systems fit in one row at 1080p; the tools are a row of their own.
    assert_eq!(press(Key::Right, &mut menu), "arch-fallback");
    assert_eq!(press(Key::Right, &mut menu), "fedora.efi");
    assert_eq!(press(Key::Left, &mut menu), "arch-fallback");
    // The tools are a narrow row, centred: the first is the nearest
    // under the second system.
    assert_eq!(press(Key::Down, &mut menu), "firmware", "into the tools, the nearest below");
    assert_eq!(press(Key::Right, &mut menu), "reboot");
    assert_eq!(press(Key::Down, &mut menu), "reboot", "nothing below");
    assert_eq!(press(Key::Up, &mut menu), "fedora.efi", "back up, the nearest above");
    assert_eq!(press(Key::Right, &mut menu), "auto-windows");
    assert_eq!(press(Key::End, &mut menu), "shutdown");
    assert_eq!(press(Key::Home, &mut menu), "arch");
    assert!(present::hints(&menu).starts_with("Arrows select"));
    save("default-grid-navigation", gui.frame());
}

#[test]
fn list_and_grid_are_one_line_apart() {
    let list = r#"
[theme]
extends = "default-list"

[[widget]]
type = "menu"
style = "list"
max_height = "100% - 40"
"#;
    let grid = list.replace(r#"style = "list""#, r#"style = "grid""#);
    assert_eq!(list.lines().zip(grid.lines()).filter(|(a, b)| a != b).count(), 1);
    let mut seen = Vec::new();
    for (name, toml) in [("list", String::from(list)), ("grid", grid)] {
        let (theme, files) = esp_theme(&toml, MemFiles::default());
        let mut menu = menu(false);
        let mut gui = Gui::new(1280, 800, &theme, Scale::Auto, &files, menu.entries()).unwrap();
        let mut screen = Recorder::new(1280, 800).unwrap();
        first(&mut gui, &mut menu, &mut screen);
        save(&alloc::format!("one-line-{name}"), gui.frame());
        let update = menu.on_key(Key::Right);
        step(&mut gui, &mut menu, &mut screen, update);
        seen.push((name, menu.selected(), menu.moves_sideways()));
    }
    assert_eq!(seen, [("list", 0, false), ("grid", 1, true)]);
}

/// The stack the UI may use, set up and drawn: firmware stacks are small
/// (OVMF's is 128 KiB, for every image in a chain of loaders) and have no
/// guard page, so going over corrupts memory instead of failing. Host
/// threads have a guard page: going over aborts this test.
const STACK_BUDGET: usize = 64 * 1024;

#[test]
fn the_ui_fits_in_a_small_stack() {
    extern crate std;
    let run = || {
        for theme in themes() {
            let loaded = crate::theme::load(Some(&theme.id), None, &NoFiles);
            let mut menu = menu(true);
            let mut gui = Gui::new(1024, 768, &loaded.theme, Scale::Auto, &NoFiles, menu.entries()).unwrap();
            let mut screen = Recorder::new(1024, 768).unwrap();
            first(&mut gui, &mut menu, &mut screen);
            for key in [Key::Down, Key::Right, Key::Char('e'), Key::Escape, Key::Char('l'), Key::Escape] {
                let update = menu.on_key(key);
                step(&mut gui, &mut menu, &mut screen, update);
            }
        }
    };
    std::thread::Builder::new()
        .name(alloc::format!("the UI in {} KiB of stack", STACK_BUDGET / 1024))
        .stack_size(STACK_BUDGET)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn live_widgets_redraw_only_when_what_they_show_changes() {
    use core::sync::atomic::{AtomicU8, Ordering};
    static MINUTE: AtomicU8 = AtomicU8::new(0);
    let (theme, files) = esp_theme(
        r#"
[theme]
extends = "default-list"
[[widget]]
type = "menu"
anchor = "left"
offset = [40, 0]
size = [500, "auto"]
[[widget]]
type = "label"
text = "{selected.title} · {selected.os}"
anchor = "top-right"
offset = [-20, 20]
[[widget]]
type = "clock"
format = "{time}"
anchor = "bottom-right"
offset = [-20, -20]
[[widget]]
type = "countdown"
anchor = "bottom-left"
offset = [20, -20]
size = [300, 8]
[widget.bar]
color = "$accent"
track = "$surface"
radius = 4
"#,
        MemFiles::default(),
    );
    let mut menu = menu(false);
    let mut gui = Gui::new(1280, 800, &theme, Scale::Auto, &files, menu.entries()).unwrap();
    gui.set_clock(|| Some(Time { year: 2026, month: 12, day: 10, hour: 9, minute: MINUTE.load(Ordering::Relaxed) }));
    let mut screen = Recorder::new(1280, 800).unwrap();
    first(&mut gui, &mut menu, &mut screen);
    save("live-widgets", gui.frame());
    let rect = |gui: &Gui, kind: &str| {
        gui.widgets().into_iter().filter(|(k, _)| *k == kind).map(|(_, r)| r).collect::<Vec<_>>()
    };
    let bar = rect(&gui, "countdown")[0];
    assert_eq!((bar.w, bar.h), (300, 8));
    assert!(shows(gui.frame(), bar, palette(&theme, "accent")));

    // 100 ms: the seconds stay, the bar shrinks by a pixel or more.
    let update = menu.on_tick(100);
    assert!(!update.redraw.countdown);
    screen.blits.clear();
    gui.draw(&mut menu, update.redraw, &mut screen);
    assert_eq!(screen.blits, [bar]);

    // The clock changes once a minute.
    assert_eq!(step(&mut gui, &mut menu, &mut screen, Update::default()), 0);
    MINUTE.store(1, Ordering::Relaxed);
    let clock = rect(&gui, "text")[1];
    step(&mut gui, &mut menu, &mut screen, Update::default());
    assert_eq!(screen.blits, [clock]);

    // A key stops the countdown: the bar goes; the label follows the selection.
    let update = menu.on_key(Key::Down);
    let area = step(&mut gui, &mut menu, &mut screen, update);
    assert!(area < 1280 * 800 / 4);
    let label = rect(&gui, "text")[0];
    assert!(screen.blits.iter().any(|b| b.contains_rect(&label)));
    assert!(!shows(gui.frame(), bar, palette(&theme, "accent")));
}

#[test]
fn backgrounds_gradients_and_panels() {
    let png = crate::testdata::png(2, 2, &[200, 0, 0, 255, 0, 200, 0, 255, 0, 0, 200, 255, 200, 200, 200, 255]);
    let (theme, files) = esp_theme(
        r##"
[theme]
extends = "default-list"
[background]
image = "bg.png"
fit = "stretch"
overlay = "#00000080"
[[widget]]
type = "rect"
anchor = "center"
size = ["50%", "50%"]
fill = { linear = ["$accent", "#ff000080"], angle = 45 }
border = { width = 2, color = "$border", radius = 24 }
[[widget]]
type = "menu"
style = "grid"
[widget.item.selected]
background = { linear = ["$surface", "$accent"], angle = 90 }
"##,
        MemFiles::default().with("/EFI/catnip/themes/t/bg.png", png),
    );
    let mut menu = menu(true);
    let mut gui = Gui::new(1024, 768, &theme, Scale::Auto, &files, menu.entries()).unwrap();
    assert!(gui.take_problems().is_empty());
    let mut screen = Recorder::new(1024, 768).unwrap();
    first(&mut gui, &mut menu, &mut screen);
    save("backgrounds", gui.frame());
    // The overlay halves the image: the top-left corner is a dark red.
    let corner = crate::color::unpremul(gui.frame().pixel(2, 2));
    assert!(corner.r > 80 && corner.r < 120 && corner.g < 20, "{corner:?}");
    for key in [Key::Right, Key::Down, Key::Up] {
        let update = menu.on_key(key);
        step(&mut gui, &mut menu, &mut screen, update);
    }
}

#[test]
fn details_fields() {
    let e = &entries()[0];
    let d = |fields: &[crate::theme::DetailField]| super::look::details_for_tests(e, fields);
    use crate::theme::DetailField::*;
    assert_eq!(d(&[Path, Cmdline]), "\\vmlinuz-linux root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw quiet");
    assert_eq!(d(&[Title, Version, Id]), "Arch Linux 6.12.10-arch1-1 arch");
    let tools = entries();
    assert_eq!(super::look::details_for_tests(&tools[6], &[Path, Cmdline]), "Restart the machine");
}

use alloc::string::ToString;
use catnip_core::present;

#[test]
fn a_theme_styles_the_snapshot_list() {
    let (theme, files) = esp_theme(
        r##"
[theme]
extends = "default-list"
[[widget]]
type = "menu"
[[widget]]
type = "snapshots"
style = "panel"
anchor = "right"
offset = [-20, 0]
size = [600, 300]
background = "#102030"
border = { width = 2, color = "#ff0000", radius = 0 }
padding = 10
date_format = "%d %b"
[widget.row.selected]
background = "#00ff00"
text = "#000000"
"##,
        MemFiles::default(),
    );
    let mut menu = menu(false);
    let mut gui = Gui::new(1280, 800, &theme, Scale::Factor(1.0), &files, menu.entries()).unwrap();
    let mut screen = Recorder::new(1280, 800).unwrap();
    first(&mut gui, &mut menu, &mut screen);
    let (x, y) = (1280 - 20 - 600, (800 - 300) / 2);
    let outside = [(5, 5), (x - 5, y + 150), (x + 300, y - 5), (1275, 795)];
    let before: Vec<u32> = outside.iter().map(|&(px, py)| gui.frame().pixel(px, py)).collect();
    let update = menu.on_key(Key::Char('s'));
    step(&mut gui, &mut menu, &mut screen, update);
    let frame = gui.frame();
    // A panel: the menu screen around it is not dimmed.
    let after: Vec<u32> = outside.iter().map(|&(px, py)| frame.pixel(px, py)).collect();
    assert_eq!(after, before);
    // At the right, 600x300, centred vertically; its border, its colour.
    assert_eq!(frame.pixel(x, y + 150), Color::hex(0xff0000).premul());
    assert_eq!(frame.pixel(x + 5, y + 5), Color::hex(0x102030).premul());
    // The chosen row in green, in the card.
    let green = Color::hex(0x00ff00).premul();
    let rows: Vec<i32> = (y..y + 300).filter(|&py| (x..x + 600).any(|px| frame.pixel(px, py) == green)).collect();
    assert!(!rows.is_empty() && rows.len() < 40, "{} rows of green", rows.len());
    assert!((x..x + 600).all(|px| (0..y).all(|py| frame.pixel(px, py) != green)));
}
