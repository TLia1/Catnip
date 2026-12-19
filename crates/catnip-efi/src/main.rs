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
//! It speaks the Boot Loader Interface ([`vars`]): it publishes what it is
//! and what it booted, takes the default from `LoaderEntryOneShot`,
//! `LoaderEntryDefault` or `@saved`, keeps command lines saved with Ctrl+S
//! and the `d` key's default in NVRAM, and with `boot.counting` renames a
//! boot-counted entry before booting it.
//!
//! Before `StartImage` it leaves the handoff frame that `display.handoff`
//! asks for, and says what it is in `CatnipHandoff`, so that a splash such
//! as Mlem can go on from it ([`handoff`]; the BGRT through [`acpi`]).
//!
//! Hardening (M8): a `.sbat` section for shim ([`sbat`]), kernels checked
//! through shim's protocol when shim started Catnip ([`shim`]), the
//! editor's lockdown and `secure_boot.policy`
//! ([`catnip_core::lockdown`]), and TPM measurements of the configuration
//! and of each command line handed over ([`tpm`]).
//!
//! On the host this crate compiles to a stub, so workspace-wide `cargo test`
//! and `cargo clippy` keep working. Build the real thing with
//! `cargo xtask build`.

#![cfg_attr(target_os = "uefi", no_std, no_main)]

#[cfg(target_os = "uefi")]
extern crate alloc;

#[cfg(target_os = "uefi")]
mod acpi;
#[cfg(target_os = "uefi")]
mod boot;
#[cfg(target_os = "uefi")]
mod clock;
#[cfg(target_os = "uefi")]
mod gop;
#[cfg(target_os = "uefi")]
mod handoff;
#[cfg(target_os = "uefi")]
mod initrd;
#[cfg(target_os = "uefi")]
mod input;
#[cfg(target_os = "uefi")]
mod logger;
#[cfg(target_os = "uefi")]
mod panic;
#[cfg(target_os = "uefi")]
mod sbat;
#[cfg(target_os = "uefi")]
mod screen;
#[cfg(target_os = "uefi")]
mod shim;
#[cfg(target_os = "uefi")]
mod sync;
#[cfg(target_os = "uefi")]
mod theme_files;
#[cfg(target_os = "uefi")]
mod tpm;
#[cfg(target_os = "uefi")]
mod tui;
#[cfg(target_os = "uefi")]
mod vars;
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

    use catnip_core::bli::{self, EntryVars, TimeoutVar};
    use catnip_core::config::{self, DefaultEntry, Loaded};
    use catnip_core::diag::Problem;
    use catnip_core::discover::{self, Context};
    use catnip_core::editor::{self, Field};
    use catnip_core::entry::{EfiPath, Entry, EntryKind};
    use catnip_core::lockdown::{self, EditorAccess};
    use catnip_core::menu::{self, EditorEvent, Menu, PasswordEvent, Redraw, SnapshotEvent, Start, Update};
    use catnip_core::overrides::Overrides;
    use catnip_core::{measure, present};
    use log::{info, warn};
    use uefi::proto::loaded_image::LoadedImage;
    use uefi::runtime::{self, VariableVendor};
    use uefi::{Handle, Status, boot, cstr16, system};

    use crate::gop::Gop;
    use crate::handoff::Handoff;
    use crate::input::{self, Event, Events, TICK};
    use crate::shim::{self, Shim};
    use crate::tui::Tui;
    use crate::vars::{self, Ns};
    use crate::volume::{self, FileError};
    use crate::{boot as boot_paths, clock, logger, tpm};

    /// `catnipctl update` finds the version of an installed Catnip by this.
    /// `efi_main` touches it, or the linker would drop it.
    static VERSION_MARKER: &str = concat!("catnip-version:", env!("CARGO_PKG_VERSION"), "\0");

    /// Where M1 read the kernel command line from; `catnip.toml` replaced it.
    const OLD_CMDLINE: &str = "/EFI/catnip/cmdline";

    #[uefi::entry]
    fn efi_main() -> Status {
        clock::init();
        let init_us = clock::since_reset_us();
        core::hint::black_box(VERSION_MARKER);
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
        // Before Catnip sets a mode of its own: the firmware's logo is in this one.
        let firmware_mode = Gop::current_size();
        let secure_boot = secure_boot_state();
        info!("secure boot: {secure_boot}");
        info!("clock: {} ticks/us", clock::ticks_per_us());

        let esp = volume::esp();
        let (Loaded { config, mut problems, safe_mode }, config_text) = load_config(esp);
        logger::configure(config.debug.serial, config.debug.test_events);
        // DESIGN.md, TPM measurements: the configuration that decides
        // what boots goes into PCR 5, as read, before anything acts on it.
        tpm::init();
        if let Some(text) = &config_text {
            tpm::measure(
                measure::PCR_LOADER_CONFIG,
                text.as_bytes(),
                &measure::utf16z(EfiPath::from_bls(config::PATH).as_str()),
                "config",
            );
        }
        let shim = shim::detect();
        logger::test_event(&format!(
            "security secure-boot={secure_boot} policy={} shim={}",
            config.secure_boot.policy,
            match shim {
                Shim::None => "none",
                Shim::Loader => "loader",
                Shim::Lock => "lock",
            }
        ));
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
        let mut found = discover::discover(&volume::Volumes, &context);
        problems.extend(found.problems);
        let mut overrides = load_overrides(&mut found.entries);
        problems.extend(lockdown::apply_policy(
            &mut found.entries,
            config.secure_boot.policy,
            secure_boot == "enabled",
        ));
        publish(&image, &config, &found.entries, init_us);

        // The OS's say over this boot (DESIGN.md, Default entry resolution):
        // the one-shot variables are good for one boot, so they go now.
        let entry_vars = EntryVars {
            oneshot: vars::get_str(Ns::Loader, bli::LOADER_ENTRY_ONESHOT),
            default: vars::get_str(Ns::Loader, bli::LOADER_ENTRY_DEFAULT),
            last_booted: vars::get_str(Ns::Loader, bli::LOADER_ENTRY_LAST_BOOTED),
        };
        if entry_vars.oneshot.is_some() {
            vars::delete(Ns::Loader, bli::LOADER_ENTRY_ONESHOT);
        }
        let timeout_var = |name| vars::get_str(Ns::Loader, name).and_then(|text| TimeoutVar::parse(&text));
        let timeout_oneshot = timeout_var(bli::LOADER_CONFIG_TIMEOUT_ONESHOT);
        if timeout_oneshot.is_some() {
            vars::delete(Ns::Loader, bli::LOADER_CONFIG_TIMEOUT_ONESHOT);
        }
        let timing = bli::timing(&config.boot, timeout_var(bli::LOADER_CONFIG_TIMEOUT), timeout_oneshot);
        if let Some(from) = timing.from {
            info!("{from}: menu {:?}, timeout {:?}", timing.menu, timing.timeout);
        }
        let (chosen, source) = bli::choose_default(&found.entries, &config.boot.default, &entry_vars);
        if let Some(warning) = chosen.warning {
            let (file, pos) = if warning.starts_with("boot.default") {
                (config::FILE, config.boot.default_pos)
            } else {
                ("EFI variables", None)
            };
            problems.push(Problem::warning(file, pos, warning));
        }
        let source = match source {
            bli::Source::OneShot => "oneshot",
            bli::Source::EfiDefault => "efi",
            bli::Source::Config => "config",
        };
        for entry in &found.entries {
            info!("entry {}: {}", entry.id, entry.title);
        }
        for problem in &problems {
            warn!("{problem}");
            logger::test_event(&format!("problem {}", problem_event(problem)));
        }

        let start = menu::start(timing.menu, timing.timeout, timing.grace_ms, chosen.index.is_some());
        let state = if safe_mode {
            "safe-mode"
        } else if problems.is_empty() {
            "ok"
        } else {
            "problems"
        };
        let access = lockdown::editor_access(&config, secure_boot == "enabled");
        match &access {
            EditorAccess::Open => info!("editor: enabled"),
            EditorAccess::Password(_) => info!("editor: behind a password"),
            EditorAccess::Off(why) => info!("editor: off ({why})"),
        }
        logger::test_event(&format!(
            "editor-access {}",
            match &access {
                EditorAccess::Open => "open",
                EditorAccess::Password(_) => "password",
                EditorAccess::Off(_) => "off",
            }
        ));
        let options = menu::Options {
            default: chosen.index,
            timeout_ms: timing.timeout.as_ms(),
            bindings: config.keys.clone(),
            problems,
            safe_mode,
            editor: menu::EditorOptions {
                access,
                presets: config.editor.presets.clone(),
                secure_boot: secure_boot == "enabled",
            },
        };
        let mut menu = Menu::new(found.entries, options);
        let ids: Vec<&str> = menu.entries().iter().map(|e| e.id.as_str()).collect();
        let default_id = menu.default_entry().map_or("none", |e| e.id.as_str());
        // The load options go last: they may hold spaces.
        logger::test_event(&format!(
            "ready image={} config={state} entries={} default={default_id} default-from={source} options={}",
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
                            // What is typed at the password prompt is never
                            // logged, not even for the tests.
                            if *menu.view() == menu::View::Password {
                                logger::test_event("key (password field)");
                            } else {
                                logger::test_event(&format!("key {}", key.name()));
                            }
                            let at = clock::now_us();
                            (menu.on_key(key), Some(at))
                        }
                        Event::Tick => (menu.on_tick(TICK.as_millis() as u64), None),
                    };
                    apply(ui, &mut menu, update);
                    persist(&mut menu, update, &mut overrides);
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
            before_boot(&entry, &config);
            let menu_open = matches!(ui, Some(Ui::Graphics(..)));
            let mut handoff = Handoff::prepare(&config, esp, firmware_mode, menu_open);
            if let Some(ui) = &mut ui {
                ui.before_boot();
            }
            events.pause();
            let failure = boot_paths::boot(&entry, shim, &mut || handoff.show());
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

        /// The handoff frame goes over the menu: if the boot fails, the
        /// menu is drawn whole again.
        fn before_boot(&mut self) {
            if let Self::Graphics(gui, _) = self {
                gui.forget();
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
            vars::set_volatile_str(bli::LOADER_TIME_MENU_USEC, &format!("{}", clock::since_reset_us()));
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
        // Never the password itself, nor its length (DESIGN.md, Hygiene).
        match update.password {
            Some(PasswordEvent::Opened) => {
                info!("the editor of {id} asks for the password");
                logger::test_event(&format!("password-prompt id={id}"));
            }
            Some(PasswordEvent::Wrong { failures, wait_ms }) => {
                warn!("wrong editor password ({failures} so far): waiting {wait_ms} ms");
                logger::test_event(&format!("password-wrong failures={failures} wait={wait_ms}"));
            }
            Some(PasswordEvent::Unlocked) => {
                info!("editor unlocked");
                logger::test_event("password-ok");
            }
            Some(PasswordEvent::Cancelled) => logger::test_event("password-cancel"),
            None => {}
        }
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

    /// The saved command lines, put in place of their entries' own. Those
    /// whose entry is gone are dropped, and the variable rewritten.
    fn load_overrides(entries: &mut [Entry]) -> Overrides {
        let mut overrides =
            vars::get(Ns::Catnip, catnip_core::overrides::VAR).map(|data| Overrides::parse(&data)).unwrap_or_default();
        let gone = overrides.prune(entries);
        for id in &gone {
            warn!("dropping the saved command line of {id}: there is no such entry any more");
        }
        if !gone.is_empty() {
            store_overrides(&overrides);
        }
        overrides.apply(entries);
        for (id, line) in overrides.iter() {
            info!("saved command line for {id}: {line}");
            logger::test_event(&format!("override id={id} line={line}"));
        }
        overrides
    }

    fn store_overrides(overrides: &Overrides) {
        let data = overrides.to_bytes();
        if data.is_empty() {
            vars::delete(Ns::Catnip, catnip_core::overrides::VAR);
        } else {
            vars::set_persistent(Ns::Catnip, catnip_core::overrides::VAR, &data);
        }
    }

    /// Tells the OS who booted it and what there was to boot (DESIGN.md,
    /// Boot Loader Interface variables).
    fn publish(image: &OwnImage, config: &config::Config, entries: &[Entry], init_us: u64) {
        vars::set_volatile_str(bli::LOADER_INFO, &format!("Catnip {}", catnip_core::VERSION));
        let vendor = format!("{}", system::firmware_vendor());
        vars::set_volatile_str(bli::LOADER_FIRMWARE_INFO, &bli::firmware_info(&vendor, system::firmware_revision()));
        let uefi = system::uefi_revision();
        vars::set_volatile_str(bli::LOADER_FIRMWARE_TYPE, &bli::firmware_type(uefi.major(), uefi.minor()));
        let esp = volume::volumes().into_iter().find(|v| v.role == discover::Role::Esp).and_then(|v| v.partuuid);
        if let Some(partuuid) = esp {
            vars::set_volatile_str(bli::LOADER_DEVICE_PART_UUID, &format!("{partuuid}"));
        }
        if let Some(path) = &image.path {
            vars::set_volatile_str(bli::LOADER_IMAGE_IDENTIFIER, path.as_str());
        }
        vars::set_volatile_str(bli::LOADER_TIME_INIT_USEC, &format!("{init_us}"));
        let features = bli::feature::supported(config.boot.counting);
        vars::set_volatile(Ns::Loader, bli::LOADER_FEATURES, &features.to_le_bytes());
        vars::set_volatile(Ns::Loader, bli::LOADER_ENTRIES, &bli::encode_list(entries.iter().map(|e| e.id.as_str())));
        if vars::set_persistent(Ns::Catnip, bli::CATNIP_VERSION, &bli::encode_str(catnip_core::VERSION)) {
            info!("first start of Catnip {}", catnip_core::VERSION);
        }
    }

    /// Stores what a key asked to keep: the default (`d`), a saved
    /// command line (Ctrl+S).
    fn persist(menu: &mut Menu, update: Update, overrides: &mut Overrides) {
        if let Some(index) = update.set_default {
            let id = menu.entries()[index].id.clone();
            vars::set_persistent(Ns::Loader, bli::LOADER_ENTRY_DEFAULT, &bli::encode_str(id.as_str()));
            info!("{}: {id}", bli::LOADER_ENTRY_DEFAULT);
            logger::test_event(&format!("set-default id={id}"));
        }
        if let Some(change) = menu.take_override_change() {
            match change.apply_to(overrides) {
                Ok(_) => {
                    store_overrides(overrides);
                    match &change.cmdline {
                        Some(line) => info!("saved the command line of {}: {line}", change.id),
                        None => info!("forgot the saved command line of {}", change.id),
                    }
                    logger::test_event(&format!(
                        "override-saved id={} line={}",
                        change.id,
                        change.cmdline.as_deref().unwrap_or("(original)")
                    ));
                }
                Err(e) => warn!("not saved: {e}"),
            }
        }
    }

    /// What the variables and the boot-counting rename record of a boot,
    /// just before it.
    fn before_boot(entry: &Entry, config: &config::Config) {
        vars::set_volatile_str(bli::LOADER_ENTRY_SELECTED, entry.id.as_str());
        if config.boot.default == DefaultEntry::Saved
            && let Some(id) = bli::saved_id(entry)
            && vars::set_persistent(Ns::Loader, bli::LOADER_ENTRY_LAST_BOOTED, &bli::encode_str(id))
        {
            info!("{}: {id}", bli::LOADER_ENTRY_LAST_BOOTED);
        }
        if config.boot.counting
            && let Some((path, name)) = bli::counted_rename(entry)
        {
            count_boot(entry, &path, &name);
        }
    }

    /// Automatic Boot Assessment: one try fewer before booting
    /// (DESIGN.md, Boot counting). A failed rename is logged and the entry
    /// boots all the same.
    fn count_boot(entry: &Entry, path: &EfiPath, name: &str) {
        let vref = match &entry.kind {
            EntryKind::Linux { volume, .. } | EntryKind::Uki { volume, .. } | EntryKind::Efi { volume, .. } => {
                volume.clone()
            }
            _ => return,
        };
        let renamed = volume::resolve(&vref, path).and_then(|handle| volume::rename(handle, path, name));
        match renamed {
            Ok(()) => {
                let dir = &path.as_str()[..path.as_str().len() - path.file_name().len()];
                let new_path = format!("{dir}{name}");
                info!("boot counting: {path} is now {new_path}");
                vars::set_volatile_str(bli::LOADER_BOOT_COUNT_PATH, &new_path);
                logger::test_event(&format!("boot-count from={path} to={new_path}"));
            }
            Err(e) => warn!("boot counting: cannot rename {path} to {name}: {e}"),
        }
    }

    /// `catnip.toml` from the ESP, and its text to measure. Missing, it is
    /// the built-in defaults; unreadable or invalid, safe mode with a
    /// problem saying why.
    fn load_config(esp: Option<Handle>) -> (Loaded, Option<String>) {
        let path = EfiPath::from_bls(config::PATH);
        let Some(esp) = esp else {
            warn!("cannot find the volume Catnip was loaded from; using the built-in defaults");
            return (config::load(""), None);
        };
        match volume::read_text(esp, &path, config::MAX_SIZE) {
            Ok(text) => {
                info!("configuration: {path}");
                (config::load(&text), Some(text))
            }
            Err(FileError::Firmware(Status::NOT_FOUND)) => {
                info!("no {path}; using the built-in defaults");
                (config::load(""), None)
            }
            Err(e) => {
                let mut loaded = config::load("");
                loaded.safe_mode = true;
                loaded.problems.push(Problem::error(config::FILE, None, format!("cannot be read: {e}")));
                (loaded, None)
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
