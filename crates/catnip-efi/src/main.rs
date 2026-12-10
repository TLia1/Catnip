//! `catnipx64.efi`: the only crate that talks to the firmware.
//!
//! M1 boots things: a text menu of hard-coded entries (the Arch kernels on
//! the ESP, Windows Boot Manager, firmware setup, reboot, shutdown), a
//! countdown to the default, and the boot paths: Linux through its EFI stub
//! with a command line and LoadFile2 initrds, and chainloading any other EFI
//! application. A failed boot shows an error dialog and returns to the menu.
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
mod entries;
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
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    use catnip_core::menu::{self, Menu, Update};
    use log::{info, warn};
    use uefi::boot;
    use uefi::proto::loaded_image::LoadedImage;
    use uefi::runtime::{self, VariableVendor};
    use uefi::{Status, cstr16, system};

    use crate::input::{Event, Events, TICK};
    use crate::tui::Tui;
    use crate::{boot as boot_paths, clock, entries, logger, volume};

    /// How long the menu waits before booting the default entry. M2 makes
    /// it `boot.timeout` in `catnip.toml`.
    const TIMEOUT_MS: u64 = 5_000;

    #[uefi::entry]
    fn efi_main() -> Status {
        clock::init();
        logger::init();
        info!("Catnip {} starting", catnip_core::VERSION);
        // UEFI arms a 5-minute watchdog before starting us. Disable it while
        // we wait for the user; it is re-armed just before StartImage.
        boot_paths::disarm_watchdog();

        let image = own_image();
        info!("loaded from {}", image.path);
        if let Some(options) = &image.options {
            info!("load options: {options}");
        }
        info!(
            "firmware: {} rev {:#x}, UEFI {}",
            system::firmware_vendor(),
            system::firmware_revision(),
            system::uefi_revision()
        );
        info!("secure boot: {}", secure_boot_state());
        info!("serial log: {}", if logger::has_serial() { "on" } else { "no serial port found" });
        info!("clock: {} ticks/us", clock::ticks_per_us());

        let entries = entries::discover();
        let default = menu::default_entry(&entries);
        let mut menu = Menu::new(entries, default, Some(TIMEOUT_MS));
        let ids: Vec<&str> = menu.entries().iter().map(|e| e.id.as_str()).collect();
        let default_id = menu.default_entry().map_or("none", |e| e.id.as_str());
        logger::test_event(&format!("ready image={} entries={} default={default_id}", image.path, ids.join(",")));

        let mut tui = Tui::new();
        let mut events = Events::new();
        tui.draw(&mut menu, menu::Redraw { all: true, ..Default::default() });
        info!("menu drawn at {} us", clock::now_us());

        loop {
            let update = match events.wait() {
                Event::Key(key) => menu.on_key(key),
                Event::Tick => menu.on_tick(TICK.as_millis() as u64),
            };
            apply(&mut tui, &mut menu, update);
            let Some(index) = update.boot else { continue };

            let entry = menu.entries()[index].clone();
            info!("booting {} ({})", entry.id, entry.title);
            logger::test_event(&format!("boot id={}", entry.id));
            events.pause();
            let failure = boot_paths::boot(&entry);
            events.resume();
            warn!("booting {} failed: {} ({})", entry.id, failure.summary, failure.status);
            logger::test_event(&format!("boot-failed id={} status={}", entry.id, failure.status));
            let update = menu.boot_failed(failure.report(&entry));
            apply(&mut tui, &mut menu, update);
        }
    }

    fn apply(tui: &mut Tui, menu: &mut Menu, update: Update) {
        tui.draw(menu, update.redraw);
        if update.redraw.selection.is_some()
            && let Some(entry) = menu.selected_entry()
        {
            logger::test_event(&format!("select id={}", entry.id));
        }
    }

    /// Where Catnip was loaded from and what it was passed, for the log.
    struct OwnImage {
        path: String,
        options: Option<String>,
    }

    fn own_image() -> OwnImage {
        let Ok(image) = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()) else {
            return OwnImage { path: "?".into(), options: None };
        };
        let path = image.file_path().and_then(volume::file_path_text).unwrap_or_else(|| "?".into());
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
