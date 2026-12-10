//! `catnipctl status`: where Catnip is installed, what the firmware and
//! the Boot Loader Interface variables say about the last boot, and the
//! menu the next boot will show.

use std::fs;

use catnip_core::bli;

use crate::boot_menu::{self, BootMenu, Where};
use crate::check;
use crate::efivars::{Efivars, GLOBAL_GUID};
use crate::install::{self, EFI_NAME, ESP_DIR};

pub const USAGE: &str = "\
usage: catnipctl status [--esp DIR] [--xbootldr DIR]

Shows the ESP and the Catnip installed on it, Secure Boot, the Boot Loader
Interface variables from the last boot, saved command lines, and the menu
the next boot will show.
";

pub fn parse(args: &[String]) -> Result<Where, String> {
    let mut at = Where::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !at.take(arg, &mut args)? {
            return Err(format!("unknown argument `{arg}`"));
        }
    }
    Ok(at)
}

pub fn run(at: &Where) -> Result<(), String> {
    let vars = Efivars::system();
    let menu = BootMenu::load(at, &vars)?;
    println!("ESP: {}", menu.esp_root.display());
    let binary = menu.esp_root.join(ESP_DIR).join(EFI_NAME);
    match fs::read(&binary) {
        Ok(data) => println!(
            "Installed: Catnip {} ({})",
            install::version_of(&data).unwrap_or_else(|| "?".into()),
            binary.display()
        ),
        Err(_) => println!("Installed: no {} (catnipctl install)", binary.display()),
    }
    if let Ok(data) = fs::read(std::path::Path::new(install::PACKAGED_DIR).join(EFI_NAME)) {
        println!("Packaged:  Catnip {}", install::version_of(&data).unwrap_or_else(|| "?".into()));
    }

    if !vars.available() {
        println!("\nNo EFI variables: this system did not boot through UEFI.");
    } else {
        let secure_boot = match vars.get("SecureBoot", GLOBAL_GUID) {
            Ok(Some(v)) if v == [1] => "enabled",
            Ok(Some(_)) => "disabled",
            _ => "unsupported",
        };
        println!("Secure Boot: {secure_boot}");
        println!("\nLast boot (Boot Loader Interface):");
        let loader = vars.loader_str(bli::LOADER_INFO);
        if loader.is_none() {
            println!("  The boot loader set no variables: it was not Catnip, nor systemd-boot.");
        }
        let rows = [
            ("Boot loader", bli::LOADER_INFO),
            ("Firmware", bli::LOADER_FIRMWARE_INFO),
            ("Firmware type", bli::LOADER_FIRMWARE_TYPE),
            ("Loaded from", bli::LOADER_IMAGE_IDENTIFIER),
            ("ESP PARTUUID", bli::LOADER_DEVICE_PART_UUID),
            ("Booted entry", bli::LOADER_ENTRY_SELECTED),
            ("Boot counting", bli::LOADER_BOOT_COUNT_PATH),
        ];
        for (label, name) in rows {
            if let Some(value) = vars.loader_str(name) {
                println!("  {label:<15}{value}");
            }
        }
        if let Some(bits) =
            vars.get(bli::LOADER_FEATURES, bli::LOADER_GUID).ok().flatten().and_then(|d| bli::decode_u64(&d))
        {
            println!("  {:<15}{}", "Features", bli::feature::names(bits).join(", "));
        }
        let us = |name| vars.loader_str(name).and_then(|s| s.parse::<u64>().ok());
        if let (Some(init), Some(exec)) = (us(bli::LOADER_TIME_INIT_USEC), us(bli::LOADER_TIME_EXEC_USEC)) {
            let menu = us(bli::LOADER_TIME_MENU_USEC)
                .map(|m| format!(", menu at {:.3} s", m as f64 / 1e6))
                .unwrap_or_default();
            println!(
                "  {:<15}firmware {:.3} s, loader {:.3} s{menu}",
                "Times",
                init as f64 / 1e6,
                exec.saturating_sub(init) as f64 / 1e6
            );
        }
        println!("\nSettings for the next boots:");
        for (label, name) in [
            ("Default", bli::LOADER_ENTRY_DEFAULT),
            ("Next boot only", bli::LOADER_ENTRY_ONESHOT),
            ("Last booted", bli::LOADER_ENTRY_LAST_BOOTED),
            ("Timeout", bli::LOADER_CONFIG_TIMEOUT),
            ("Timeout, once", bli::LOADER_CONFIG_TIMEOUT_ONESHOT),
        ] {
            println!("  {label:<15}{}", vars.loader_str(name).unwrap_or_else(|| "-".into()));
        }
        println!("  {:<15}{}", "Saved lines", menu.overrides.len());
    }

    println!("\nMenu:");
    print!("{}", check::menu(&menu.entries, menu.default));
    if let Some(entry) = menu.default.map(|i| &menu.entries[i]) {
        println!("\nDefault: {} ({})", entry.id, boot_menu::source_name(menu.source));
    }
    if !menu.problems.is_empty() {
        println!("\n{} problem(s); `catnipctl check` lists them.", menu.problems.len());
    }
    Ok(())
}
