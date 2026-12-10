//! `catnipx64.efi`: the only crate that talks to the firmware.
//!
//! It reads `\EFI\catnip\catnip.toml` (built-in defaults and a banner if it
//! is missing or broken), discovers what there is to boot through
//! [`catnip_core::discover`], and shows the menu with its countdown, or,
//! with a hidden menu, boots the default unless a key is pressed in time.
//! On a GOP display the menu is drawn in the theme `display.theme` names,
//! from `\EFI\catnip\themes` or built in; without one, as text.
//! `e` opens the command-line editor on a Linux entry or a UKI; Enter there
//! boots the edited entry once. `s` or Tab opens the snapshots
//! `snapshots.toml` attaches to the selected entry; Enter boots one with
//! the kernel and initrds kept for it in the store. The boot paths: Linux
//! through its EFI stub with a command line and LoadFile2 initrds, UKIs and
//! any other EFI application by chainloading. A failed boot shows an error dialog and
//! returns to the menu.
//!
//! On the host this crate compiles to a stub, so workspace-wide `cargo test`
//! and `cargo clippy` keep working. Build the real thing with
//! `cargo xtask build`.

#![cfg_attr(target_os = "uefi", no_std, no_main)]

#[cfg(target_os = "uefi")]
extern crate alloc;

#[cfg(target_os = "uefi")]
mod boot;
#[cfg(target_os = "uefi")]
mod clock;
#[cfg(target_os = "uefi")]
mod gop;
#[cfg(target_os = "uefi")]
mod initrd;
#[cfg(target_os = "uefi")]
mod input;
#[cfg(target_os = "uefi")]
mod logger;
#[cfg(target_os = "uefi")]
mod panic;
#[cfg(target_os = "uefi")]
mod screen;
#[cfg(target_os = "uefi")]
mod sync;
#[cfg(target_os = "uefi")]
mod theme_files;
#[cfg(target_os = "uefi")]
mod tui;
#[cfg(target_os = "uefi")]
mod volume;

#[cfg(not(target_os = "uefi"))]
fn main() -> std::process::ExitCode {
    eprintln!("catnip-efi only runs under UEFI firmware; build it with `cargo xtask build`.");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "uefi")]
mod app {
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    use catnip_core::config::{self, EditorMode, Loaded};
    use catnip_core::diag::Problem;
    use catnip_core::discover::{self, Context};
    use catnip_core::editor::{self, Field};
    use catnip_core::entry::{EfiPath, Entry, EntryKind};
    use catnip_core::menu::{self, EditorEvent, Menu, Redraw, SnapshotEvent, Start, Update};
    use catnip_core::present;
    use log::{info, warn};
    use uefi::proto::loaded_image::LoadedImage;
    use uefi::runtime::{self, VariableVendor};
    use uefi::{Handle, Status, boot, cstr16, system};

    use crate::gop::Gop;
    use crate::input::{self, Event, Events, TICK};
    use crate::tui::Tui;
    use crate::volume::{self, FileError};
    use crate::{boot as boot_paths, clock, logger};

    /// Where M1 read the kernel command line from; `catnip.toml` replaced it.
    const OLD_CMDLINE: &str = "/EFI/catnip/cmdline";

    #[uefi::entry]
    fn efi_main() -> Status {
        clock::init();
        logger::init();
        info!("Catnip {} starting", catnip_core::VERSION);
        // UEFI arms a 5-minute watchdog before starting us. Disable it while
        // we wait for the user; it is re-armed just before StartImage.
        boot_paths::disarm_watchdog();

        let image = own_image();
        info!("loaded from {}", image.path.as_ref().map_or("?", EfiPath::as_str));
        if let Some(options) = &image.options {
            info!("load options: {options}");
        }
        info!(
            "firmware: {} rev {:#x}, UEFI {}",
            system::firmware_vendor(),
            system::firmware_revision(),
            system::uefi_revision()
        );
        let secure_boot = secure_boot_state();
        info!("secure boot: {secure_boot}");
        info!("clock: {} ticks/us", clock::ticks_per_us());

        let esp = volume::esp();
        let Loaded { config, mut problems, safe_mode } = load_config(esp);
        logger::configure(config.debug.serial, config.debug.test_events);
        info!(
            "serial log: {}",
            match (logger::has_serial(), config.debug.serial) {
                (false, _) => "no serial port found",
                (true, true) => "on",
                (true, false) => "off (debug.serial)",
            }
        );
        if safe_mode {
            warn!("safe mode: {} has errors, so the built-in defaults are in use", config::FILE);
        }
        problems.extend(old_cmdline_file(esp));

        let context = Context {
            config: &config,
            firmware_setup: boot_paths::firmware_setup_supported(),
            own_path: image.path.as_ref(),
        };
        let found = discover::discover(&volume::Volumes, &context);
        problems.extend(found.problems);
        let chosen = discover::choose_default(&found.entries, &config.boot.default, None);
        if let Some(warning) = chosen.warning {
            problems.push(Problem::warning(config::FILE, config.boot.default_pos, warning));
        }
        for entry in &found.entries {
            info!("entry {}: {}", entry.id, entry.title);
        }
        for problem in &problems {
            warn!("{problem}");
            logger::test_event(&format!("problem {}", problem_event(problem)));
        }

        let start =
            menu::start(config.boot.menu, config.boot.timeout, config.boot.hidden_grace_ms, chosen.index.is_some());
        let state = if safe_mode {
            "safe-mode"
        } else if problems.is_empty() {
            "ok"
        } else {
            "problems"
        };
        let options = menu::Options {
            default: chosen.index,
            timeout_ms: config.boot.timeout.as_ms(),
            bindings: config.keys.clone(),
            problems,
            safe_mode,
            editor: menu::EditorOptions {
                enabled: config.editor.mode == EditorMode::Enabled,
                presets: config.editor.presets.clone(),
                secure_boot: secure_boot == "enabled",
            },
        };
        let mut menu = Menu::new(found.entries, options);
        let ids: Vec<&str> = menu.entries().iter().map(|e| e.id.as_str()).collect();
        let default_id = menu.default_entry().map_or("none", |e| e.id.as_str());
        // The load options go last: they may hold spaces.
        logger::test_event(&format!(
            "ready image={} config={state} entries={} default={default_id} options={}",
            image.path.as_ref().map_or("?", EfiPath::as_str),
            ids.join(","),
            image.options.as_deref().unwrap_or_default()
        ));

        // A hidden menu, or a timeout of zero, boots the default without
        // drawing anything unless a key comes during the grace period.
        let mut pending = match start {
            Start::Menu => None,
            Start::Grace { ms } => {
                if input::key_within(ms) {
                    info!("key pressed within {ms} ms: showing the menu");
                    menu.stop_countdown();
                    None
                } else {
                    chosen.index
                }
            }
        };
        let mut events = Events::new();
        let mut ui = None;
        let setup = Setup { config: &config, esp, secure_boot };
        loop {
            let index = match pending.take() {
                Some(index) => index,
                None => {
                    let ui = shown(&mut ui, &mut menu, &setup);
                    let (update, key_at) = match events.wait() {
                        Event::Key(key) => {
                            logger::test_event(&format!("key {}", key.name()));
                            let at = clock::now_us();
                            (menu.on_key(key), Some(at))
                        }
                        Event::Tick => (menu.on_tick(TICK.as_millis() as u64), None),
                    };
                    apply(ui, &mut menu, update);
                    // Key press to updated frame, for the tests.
                    if let Some(at) = key_at {
                        logger::test_event(&format!("frame us={}", clock::now_us() - at));
                    }
                    let Some(index) = update.boot else { continue };
                    index
                }
            };

            let menu::Boot { entry, edited } = menu.boot_entry(index);
            if edited {
                info!("booting {} ({}), edited: {}", entry.id, entry.title, summary(&entry));
            } else {
                info!("booting {} ({})", entry.id, entry.title);
            }
            logger::test_event(&format!("boot id={}{}", entry.id, if edited { " edited" } else { "" }));
            if let Some(ui) = &mut ui {
                ui.before_boot();
            }
            events.pause();
            let failure = boot_paths::boot(&entry);
            events.resume();
            warn!("booting {} failed: {} ({})", entry.id, failure.summary, failure.status);
            logger::test_event(&format!("boot-failed id={} status={}", entry.id, failure.status));
            let update = menu.boot_failed(failure.report(&entry));
            if let Some(Ui::Graphics(_, gop)) = &ui
                && gop.mode_changed()
            {
                info!("the GOP mode changed while {} ran: setting the display up again", entry.id);
                ui = None;
            }
            let shown = shown(&mut ui, &mut menu, &setup);
            apply(shown, &mut menu, update);
        }
    }

    /// What the menu is drawn with.
    enum Ui {
        Graphics(Box<catnip_ui::Gui>, Gop),
        Text(Tui),
    }

    impl Ui {
        fn draw(&mut self, menu: &mut Menu, redraw: Redraw) {
            match self {
                Self::Graphics(gui, gop) => gui.draw(menu, redraw, gop),
                Self::Text(tui) => tui.draw(menu, redraw),
            }
        }

        /// Leaves a black screen to whatever boots next.
        fn before_boot(&mut self) {
            if let Self::Graphics(gui, gop) = self {
                gui.clear(gop);
            }
        }
    }

    /// What setting the UI up needs.
    struct Setup<'a> {
        config: &'a config::Config,
        esp: Option<Handle>,
        secure_boot: &'static str,
    }

    /// The UI, set up and drawn whole the first time it is needed: graphics
    /// if the firmware has a GOP and the screen buffers fit, else text.
    fn shown<'a>(ui: &'a mut Option<Ui>, menu: &mut Menu, setup: &Setup<'_>) -> &'a mut Ui {
        ui.get_or_insert_with(|| {
            // Only the editor needs these; a menu that boots without
            // showing itself never looks.
            let partitions = volume::partuuids();
            info!("{} GPT partitions visible", partitions.len());
            menu.set_partitions(partitions);
            let mut ui = graphics(setup, menu).unwrap_or_else(|| {
                logger::test_event("display text");
                Ui::Text(Tui::new())
            });
            ui.draw(menu, Redraw { all: true, ..Redraw::default() });
            let at = clock::now_us();
            info!("menu drawn at {at} us");
            logger::test_event(&format!("frame first us={at}"));
            ui
        })
    }

    /// The graphical UI in the configured theme. The theme's problems, and
    /// those with the files it names, join the menu's.
    fn graphics(setup: &Setup<'_>, menu: &mut Menu) -> Option<Ui> {
        let display = &setup.config.display;
        let gop = Gop::open(display.resolution)?;
        let (width, height) = gop.size();
        // The text console must not draw over the canvas: hide its cursor
        // now, and write nothing to it while graphics are up.
        crate::screen::with(|out| out.enable_cursor(false));
        let start = clock::now_us();
        let files = crate::theme_files::EspFiles(setup.esp);
        let loaded = catnip_ui::theme::load(display.theme.as_deref(), setup.config.theme_overrides.as_ref(), &files);
        info!("theme {} (\"{}\") read in {} us", loaded.theme.id, loaded.theme.name, clock::now_us() - start);
        match catnip_ui::Gui::new(width, height, &loaded.theme, display.scale, &files, menu.entries()) {
            Ok(mut gui) => {
                gui.set_log(logger::lines);
                gui.set_env(catnip_ui::Env {
                    firmware_vendor: format!("{}", system::firmware_vendor()),
                    secure_boot: setup.secure_boot.into(),
                });
                gui.set_clock(crate::theme_files::now);
                let mut problems = loaded.problems;
                problems.extend(gui.take_problems());
                for problem in &problems {
                    warn!("{problem}");
                    logger::test_event(&format!("problem {}", problem_event(problem)));
                }
                logger::test_event(&format!(
                    "theme id={} fallback={} problems={}",
                    loaded.theme.id,
                    if loaded.fallback { "yes" } else { "no" },
                    problems.len()
                ));
                menu.add_problems(problems);
                info!("graphics ready in {} us", clock::now_us() - start);
                logger::test_event(&format!("display graphics {width}x{height}"));
                Some(Ui::Graphics(Box::new(gui), gop))
            }
            Err(e) => {
                warn!("graphics unavailable ({e}): text mode");
                None
            }
        }
    }

    fn apply(ui: &mut Ui, menu: &mut Menu, update: Update) {
        ui.draw(menu, update.redraw);
        if update.redraw.selection.is_some()
            && let Some(entry) = menu.selected_entry()
        {
            logger::test_event(&format!("select id={}", entry.id));
        }
        let id = menu.selected_entry().map_or("?", |e| e.id.as_str());
        match update.editor {
            Some(EditorEvent::Opened) => {
                if let Some(editor) = menu.editor() {
                    let line = editor.line(Field::Cmdline).text();
                    info!("editing {id}: {line}");
                    logger::test_event(&format!("editor id={id} line={line}"));
                    warnings_event(editor);
                }
            }
            Some(EditorEvent::Edited) => {
                if let Some(editor) = menu.editor() {
                    warnings_event(editor);
                }
            }
            Some(EditorEvent::Cancelled) => {
                info!("edit of {id} discarded");
                logger::test_event(&format!("editor-cancel id={id}"));
            }
            None => {}
        }
        match update.snapshots {
            Some(SnapshotEvent::Opened) => {
                if let Some(list) = menu.snapshot_list() {
                    info!("snapshots of {id}: {} in {} rows", list.parent.snapshots.len(), list.rows.len());
                    logger::test_event(&format!("snapshots id={id} rows={}", list.rows.len()));
                }
                snapshot_event(menu);
            }
            Some(SnapshotEvent::Moved) => snapshot_event(menu),
            Some(SnapshotEvent::Closed) => logger::test_event("snapshots-closed"),
            None => {}
        }
    }

    /// `snapshot id=snap-root-142 bootable=yes`, for the tests.
    fn snapshot_event(menu: &Menu) {
        let Some(list) = menu.snapshot_list() else { return };
        let snapshot = list.snapshot();
        info!("snapshot {}", present::describe_snapshot(snapshot));
        logger::test_event(&format!(
            "snapshot id={} bootable={} readonly={}",
            snapshot.id(),
            if snapshot.bootable() { "yes" } else { "no" },
            if snapshot.readonly { "yes" } else { "no" }
        ));
    }

    /// `editor-warnings 1: …`, after each change, for the tests.
    fn warnings_event(editor: &editor::Editor) {
        logger::test_event(&format!("editor-warnings {}", editor::describe(editor.warnings())));
    }

    /// What an edited entry boots, for the log.
    fn summary(entry: &Entry) -> String {
        match &entry.kind {
            EntryKind::Linux { kernel, initrds, cmdline, .. } => {
                let initrds: Vec<&str> = initrds.iter().map(EfiPath::as_str).collect();
                format!("kernel {kernel}, initrds [{}], command line `{cmdline}`", initrds.join(" "))
            }
            EntryKind::Uki { cmdline, .. } => format!("command line `{}`", cmdline.as_deref().unwrap_or_default()),
            _ => String::new(),
        }
    }

    /// `catnip.toml` from the ESP. Missing, it is the built-in defaults;
    /// unreadable or invalid, safe mode with a problem saying why.
    fn load_config(esp: Option<Handle>) -> Loaded {
        let path = EfiPath::from_bls(config::PATH);
        let Some(esp) = esp else {
            warn!("cannot find the volume Catnip was loaded from; using the built-in defaults");
            return config::load("");
        };
        match volume::read_text(esp, &path, config::MAX_SIZE) {
            Ok(text) => {
                info!("configuration: {path}");
                config::load(&text)
            }
            Err(FileError::Firmware(Status::NOT_FOUND)) => {
                info!("no {path}; using the built-in defaults");
                config::load("")
            }
            Err(e) => {
                let mut loaded = config::load("");
                loaded.safe_mode = true;
                loaded.problems.push(Problem::error(config::FILE, None, format!("cannot be read: {e}")));
                loaded
            }
        }
    }

    /// A warning for M1's command-line file, which nothing reads any more.
    fn old_cmdline_file(esp: Option<Handle>) -> Option<Problem> {
        let path = EfiPath::from_bls(OLD_CMDLINE);
        esp.filter(|&esp| volume::exists(esp, &path)).map(|_| {
            Problem::warning(
                OLD_CMDLINE,
                None,
                "is no longer read: put the kernel command line in catnip.toml, as `options` of an [[entry]]",
            )
        })
    }

    /// `warning catnip.toml:3:9 unknown key …`, one token per field, for tests.
    fn problem_event(problem: &Problem) -> String {
        let severity = match problem.severity {
            catnip_core::diag::Severity::Error => "error",
            catnip_core::diag::Severity::Warning => "warning",
        };
        format!("{severity} {problem}")
    }

    /// Where Catnip was loaded from and what it was passed.
    struct OwnImage {
        path: Option<EfiPath>,
        options: Option<String>,
    }

    fn own_image() -> OwnImage {
        let Ok(image) = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()) else {
            return OwnImage { path: None, options: None };
        };
        let path = image.file_path().and_then(volume::file_path_text).map(|text| EfiPath::from_bls(&text));
        let options = image.load_options_as_cstr16().ok().map(|s| format!("{s}")).filter(|s| !s.trim().is_empty());
        OwnImage { path, options }
    }

    fn secure_boot_state() -> &'static str {
        let mut buf = [0u8; 1];
        match runtime::get_variable(cstr16!("SecureBoot"), &VariableVendor::GLOBAL_VARIABLE, &mut buf) {
            Ok(([1], _)) => "enabled",
            Ok(_) => "disabled",
            Err(e) if e.status() == Status::NOT_FOUND => "unsupported",
            Err(_) => "unknown",
        }
    }
}
