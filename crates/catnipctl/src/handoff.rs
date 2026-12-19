//! `catnipctl handoff`: the frame Catnip leaves for the OS, as
//! `display.handoff` and the theme make it (DESIGN.md, Handoff), and what
//! `CatnipHandoff` said after the last boot. Printed as TOML, for a splash
//! such as Mlem, whose `mlem bundle` copies the same picture files into
//! the initramfs and checks them by their SHA-256.

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use catnip_core::bli;
use catnip_core::config::{self, Scale};
use catnip_core::discover::Role;
use catnip_core::entry::EfiPath;
use catnip_core::handoff::{Frame, Mode, Source};
use catnip_core::sha256;
use catnip_ui::Files as _;
use catnip_ui::handoff as frame;

use crate::boot_menu::Where;
use crate::check::EspFiles;
use crate::efivars::Efivars;
use crate::volumes::{self, HostStorage};

pub const USAGE: &str = "\
usage: catnipctl handoff [--esp DIR]

Prints, as TOML, the frame Catnip leaves on the screen before it starts the
OS (display.handoff): its colour, and each file of the theme's handoff
picture, one for each scale, with its size and SHA-256. Then what Catnip
said about the last boot's frame, if it said anything.

  --esp DIR  the ESP's mount point (default: found among /efi, /boot,
             /boot/efi)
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
    let storage = HostStorage { volumes: volumes::find(at.esp.as_deref(), None) };
    let esp = storage
        .volumes
        .iter()
        .find(|v| v.info.role == Role::Esp)
        .ok_or("no ESP found among /efi, /boot and /boot/efi; pass --esp DIR")?;
    let last = Efivars::system().get(catnip_core::handoff::VAR, bli::CATNIP_GUID).ok().flatten();
    print!("{}", report(&storage, esp.info.handle, last.as_deref())?);
    Ok(())
}

/// The report, for the ESP of `storage` and the variable's bytes.
fn report(storage: &HostStorage, esp: usize, last: Option<&[u8]>) -> Result<String, String> {
    let config_path = storage.resolve(esp, &EfiPath::from_bls(config::PATH));
    let text = match &config_path {
        Some(path) => fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?,
        None => String::new(),
    };
    let config = config::load(&text).config;
    let display = &config.display;
    let files = EspFiles { storage, esp: Some(esp) };
    let theme = catnip_ui::theme::load(display.theme.as_deref(), config.theme_overrides.as_ref(), &files).theme;

    let mut out = String::new();
    let _ = writeln!(out, "# catnipctl handoff: the frame Catnip leaves before the OS (display.handoff)");
    let _ = writeln!(out, "handoff = \"{}\"", display.handoff.name());
    let _ = writeln!(out, "theme = {}", quoted(&theme.id));
    let colour = match display.handoff {
        Mode::Color | Mode::Image => frame::theme_colour(&theme),
        Mode::Firmware | Mode::Black => catnip_ui::Color::BLACK,
    };
    let _ = writeln!(out, "color = \"#{:02x}{:02x}{:02x}\"", colour.r, colour.g, colour.b);
    if let Some(scale) = match display.scale {
        Scale::Auto => None,
        Scale::Factor(factor) => Some(factor),
    } {
        let _ = writeln!(out, "scale = {scale}");
    }
    if display.handoff == Mode::Image {
        match &theme.handoff.image {
            Some(catnip_ui::theme::FileRef::Esp(path)) => pictures(&mut out, storage, esp, &files, path),
            _ => {
                let _ = writeln!(out, "# the theme has no [handoff] image: the colour alone");
            }
        }
    }
    if let Some(bytes) = last {
        last_boot(&mut out, bytes);
    }
    Ok(out)
}

/// Each file of the picture that is there, the one for scale 1 first.
fn pictures(out: &mut String, storage: &HostStorage, esp: usize, files: &EspFiles<'_>, path: &str) {
    for (scale, variant) in frame::variants(path) {
        let bytes = match files.read(&variant, frame::MAX_FILE) {
            Ok(bytes) => bytes,
            Err(catnip_ui::FileError::NotFound) => continue,
            Err(e) => {
                let _ = writeln!(out, "# {variant}: {e}");
                continue;
            }
        };
        let picture = match frame::decode_png(&bytes) {
            Ok(picture) => picture,
            Err(e) => {
                let _ = writeln!(out, "# {variant}: {e}: Catnip draws the colour alone at scale {scale}");
                continue;
            }
        };
        let host: PathBuf =
            storage.resolve(esp, &EfiPath::from_bls(&variant)).unwrap_or_else(|| variant.clone().into());
        let _ = writeln!(out, "\n[[picture]]");
        let _ = writeln!(out, "scale = {scale}");
        let _ = writeln!(out, "file = {}", quoted(&host.to_string_lossy()));
        let _ = writeln!(out, "size = [{}, {}]", picture.width, picture.height);
        let _ = writeln!(out, "sha256 = \"{}\"", sha256::hex(&sha256::digest(&bytes)));
    }
}

/// What `CatnipHandoff` says about the last boot.
fn last_boot(out: &mut String, bytes: &[u8]) {
    let _ = writeln!(out, "\n# What Catnip left at the last boot (CatnipHandoff).\n[last_boot]");
    let Some(frame) = Frame::parse(bytes) else {
        let _ = writeln!(out, "# not a CatnipHandoff this catnipctl reads ({} bytes)", bytes.len());
        return;
    };
    let _ = writeln!(out, "mode = [{}, {}]", frame.mode.0, frame.mode.1);
    let _ = writeln!(out, "color = \"#{:06x}\"", frame.colour);
    if let Some(placed) = frame.picture {
        let source = match placed.source {
            Source::FirmwareLogo => "firmware",
            Source::Theme => "theme",
        };
        let r = placed.rect;
        let _ = writeln!(out, "picture = \"{source}\"");
        let _ = writeln!(out, "rect = [{}, {}, {}, {}]", r.x, r.y, r.width, r.height);
        let _ = writeln!(out, "sha256 = \"{}\"", sha256::hex(&placed.sha256));
    }
}

/// A TOML basic string.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("catnipctl-handoff-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("EFI/catnip/themes/mine")).unwrap();
        dir
    }

    #[test]
    fn the_pictures_of_an_image_handoff() {
        let dir = esp("image");
        fs::write(dir.join("EFI/catnip/catnip.toml"), "[display]\ntheme = \"mine\"\nhandoff = \"image\"\n").unwrap();
        fs::write(
            dir.join("EFI/catnip/themes/mine/theme.toml"),
            "[theme]\nname = \"Mine\"\nformat = 1\nextends = \"default-list\"\n[background]\ncolor = \"#102030\"\n[handoff]\nimage = \"logo.png\"\n",
        )
        .unwrap();
        // A 1x1 PNG, and a @2x that is 16-bit.
        let png = include_bytes!("../tests/data/pixel.png");
        fs::write(dir.join("EFI/catnip/themes/mine/logo.png"), png).unwrap();
        let mut sixteen = png.to_vec();
        sixteen[24] = 16;
        fs::write(dir.join("EFI/catnip/themes/mine/logo@2x.png"), sixteen).unwrap();
        let storage = HostStorage { volumes: volumes::find(Some(&dir), None) };
        let esp = storage.volumes.iter().find(|v| v.info.role == Role::Esp).unwrap().info.handle;
        let last = Frame { drew: true, mode: (800, 600), colour: 0x102030, picture: None };
        let text = report(&storage, esp, Some(&last.to_bytes())).unwrap();
        assert!(text.contains("handoff = \"image\"\ntheme = \"mine\"\ncolor = \"#102030\"\n"), "{text}");
        assert!(text.contains("[[picture]]\nscale = 1\n"), "{text}");
        assert!(text.contains(&format!("sha256 = \"{}\"", sha256::hex(&sha256::digest(png)))), "{text}");
        assert!(text.contains("logo@2x.png: invalid image: the handoff picture needs 8 bits per channel"), "{text}");
        assert!(text.contains("[last_boot]\nmode = [800, 600]\ncolor = \"#102030\"\n"), "{text}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_firmware_default() {
        let dir = esp("firmware");
        let storage = HostStorage { volumes: volumes::find(Some(&dir), None) };
        let esp = storage.volumes.iter().find(|v| v.info.role == Role::Esp).unwrap().info.handle;
        let text = report(&storage, esp, None).unwrap();
        assert!(text.contains("handoff = \"firmware\"\n"), "{text}");
        assert!(text.contains("color = \"#000000\"\n"), "{text}");
        assert!(!text.contains("[[picture]]"), "{text}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
