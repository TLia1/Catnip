//! `catnip-preview`: a Catnip theme on the desktop, drawn by the
//! bootloader's own code over a fixture menu (DESIGN.md, Previewing).
//! In a window it reloads when the theme's files change; with
//! `--screenshot` it writes one frame and exits. With `--handoff`, that
//! frame is the handoff frame Catnip leaves for the OS (DESIGN.md,
//! Handoff), and `--variable` writes the `CatnipHandoff` that describes it.

#![forbid(unsafe_code)]

#[cfg(feature = "window")]
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use catnip_core::config::{self, Scale};
use catnip_preview::{DirFiles, Fixtures, PRESETS, Preview, Request, encode_png, fixtures};

const USAGE: &str = "\
usage: catnip-preview [THEME] [OPTIONS]

Draws a Catnip theme with the bootloader's own code, over a fixture menu.
THEME is a theme folder (holding theme.toml) or the name of a theme on the
ESP or built in (default-list, default-grid); by default, display.theme
from --config, else default-list.

  --esp DIR          an ESP, mounted or copied, for themes, fonts and icons
  --config FILE      a catnip.toml: its display.theme, display.scale and
                     [theme_overrides]
  --fixtures FILE    the menu to show (default: the built-in fixtures)
  --size WxH         the screen size (default 1920x1080); 1366x768,
                     1920x1080 and 3840x2160 are the presets
  --scale N          1, 1.5, 2... or auto (default: display.scale, else auto)
  --screenshot FILE  write one frame as a PNG and exit, without a window
  --check            print the theme's problems and exit: 1 if any

  --handoff MODE     with --screenshot: the handoff frame instead of the
                     menu, for display.handoff = MODE (firmware, color,
                     image, black; default: --config's)
  --bgrt FILE        the firmware's logo, a BMP, for --handoff firmware
  --bgrt-at X,Y      where the firmware put it (default: not on screen)
  --firmware-size WxH  the firmware's mode, if Catnip changed it
  --variable FILE    write the CatnipHandoff variable's 72 bytes

In the window: the arrows, Enter, E, L, P and Esc work as in Catnip;
F5 reloads (it also reloads by itself when a theme file changes), F6
cycles the size presets, F7 the scales. Booting prints the entry's id.
";

/// What the command line asked for.
#[derive(Debug, Clone)]
pub struct Args {
    pub theme: Option<String>,
    pub files: DirFiles,
    pub config: Option<config::Config>,
    pub fixtures: Fixtures,
    pub size: (u32, u32),
    pub scale: Option<Scale>,
    pub screenshot: Option<PathBuf>,
    pub check: bool,
    pub handoff: Option<catnip_core::handoff::Mode>,
    pub bgrt: Option<PathBuf>,
    pub bgrt_at: Option<(u32, u32)>,
    pub firmware_size: Option<(u32, u32)>,
    pub variable: Option<PathBuf>,
}

impl Args {
    pub fn request(&self) -> Request<'_> {
        let display = self.config.as_ref().map(|c| &c.display);
        Request {
            theme: self.theme.as_deref().or_else(|| display.and_then(|d| d.theme.as_deref())),
            overrides: self.config.as_ref().and_then(|c| c.theme_overrides.as_ref()),
            size: self.size,
            scale: self.scale.or(display.map(|d| d.scale)).unwrap_or(Scale::Auto),
        }
    }
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once(['x', 'X'])?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn parse_scale(text: &str) -> Option<Scale> {
    if text == "auto" {
        return Some(Scale::Auto);
    }
    let f: f64 = text.parse().ok()?;
    (0.5..=8.0).contains(&f).then_some(Scale::Factor(f))
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args {
        theme: None,
        files: DirFiles::default(),
        config: None,
        fixtures: Fixtures::parse(fixtures::DEFAULT).map_err(|e| format!("built-in fixtures: {e}"))?,
        size: PRESETS[1],
        scale: None,
        screenshot: None,
        check: false,
        handoff: None,
        bgrt: None,
        bgrt_at: None,
        firmware_size: None,
        variable: None,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value =
            || inline.clone().or_else(|| args.next().cloned()).ok_or_else(|| format!("{name} needs a value"));
        match name {
            "--esp" => out.files.esp = Some(value()?.into()),
            "--config" => {
                let path = value()?;
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                let loaded = config::load(&text);
                for problem in &loaded.problems {
                    eprintln!("{path}: {problem}");
                }
                out.config = Some(loaded.config);
            }
            "--fixtures" => {
                let path = value()?;
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                out.fixtures = Fixtures::parse(&text).map_err(|e| format!("{path}:{e}"))?;
            }
            "--size" => {
                let v = value()?;
                out.size = parse_size(&v).ok_or_else(|| format!("--size: expected WIDTHxHEIGHT, found `{v}`"))?;
            }
            "--scale" => {
                let v = value()?;
                out.scale =
                    Some(parse_scale(&v).ok_or_else(|| format!("--scale: expected 0.5 to 8 or auto, found `{v}`"))?);
            }
            "--screenshot" => out.screenshot = Some(value()?.into()),
            "--check" => out.check = true,
            "--handoff" => {
                let v = value()?;
                let modes = catnip_core::handoff::Mode::NAMES;
                let mode = modes.iter().find(|(name, _)| *name == v).map(|(_, mode)| *mode);
                out.handoff = Some(
                    mode.ok_or_else(|| format!("--handoff: expected firmware, color, image or black, found `{v}`"))?,
                );
            }
            "--bgrt" => out.bgrt = Some(value()?.into()),
            "--bgrt-at" => {
                let v = value()?;
                let at = v.split_once(',').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)));
                out.bgrt_at = Some(at.ok_or_else(|| format!("--bgrt-at: expected X,Y, found `{v}`"))?);
            }
            "--firmware-size" => {
                let v = value()?;
                out.firmware_size =
                    Some(parse_size(&v).ok_or_else(|| format!("--firmware-size: expected WIDTHxHEIGHT, found `{v}`"))?);
            }
            "--variable" => out.variable = Some(value()?.into()),
            _ if name.starts_with('-') => return Err(format!("unknown argument `{arg}`")),
            _ if out.theme.is_some() => return Err(format!("one theme at a time: `{arg}`")),
            _ => {
                // A folder holding theme.toml, or a theme's name.
                let path = PathBuf::from(arg);
                if path.join("theme.toml").is_file() {
                    let dir = path.canonicalize().map_err(|e| format!("{arg}: {e}"))?;
                    let name = dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .ok_or_else(|| format!("{arg}: the folder needs a UTF-8 name"))?
                        .to_string();
                    // Its parent may hold the themes it extends.
                    if let Some(parent) = dir.parent()
                        && let Ok(siblings) = std::fs::read_dir(parent)
                    {
                        for sibling in siblings.flatten() {
                            let p = sibling.path();
                            if let Some(n) = p.file_name().and_then(|n| n.to_str())
                                && n != name
                                && p.join("theme.toml").is_file()
                            {
                                out.files.themes.push((n.to_string(), p.clone()));
                            }
                        }
                    }
                    out.files.themes.push((name.clone(), dir));
                    out.theme = Some(name);
                } else if arg.contains('/') {
                    return Err(format!("{arg}: no theme.toml in that folder"));
                } else {
                    out.theme = Some(arg.clone());
                }
            }
        }
    }
    Ok(out)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("catnip-preview {}", catnip_core::VERSION);
        return ExitCode::SUCCESS;
    }
    let args = match parse(&args) {
        Ok(args) => args,
        Err(e) => {
            eprint!("catnip-preview: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let handoff = args.handoff.or_else(|| {
        (args.variable.is_some()).then(|| args.config.as_ref().map(|c| c.display.handoff).unwrap_or_default())
    });
    if let Some(mode) = handoff {
        return match handoff_frame(&args, mode) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("catnip-preview: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.screenshot.is_none() && !args.check {
        #[cfg(feature = "window")]
        return match window::run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("catnip-preview: {e}");
                ExitCode::FAILURE
            }
        };
        #[cfg(not(feature = "window"))]
        {
            eprintln!("catnip-preview: built without the window; use --screenshot FILE or --check");
            return ExitCode::from(2);
        }
    }
    let preview = match Preview::open(&args.request(), &args.fixtures, &args.files) {
        Ok(preview) => preview,
        Err(e) => {
            eprintln!("catnip-preview: {e}");
            return ExitCode::FAILURE;
        }
    };
    report(&preview);
    if let Some(path) = &args.screenshot {
        match encode_png(preview.frame()).and_then(|png| std::fs::write(path, png).map_err(|e| e.to_string())) {
            Ok(()) => eprintln!("wrote {}", path.display()),
            Err(e) => {
                eprintln!("catnip-preview: {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    if args.check && !preview.problems.is_empty() { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// The handoff frame, as Catnip leaves it: a PNG with `--screenshot`,
/// the variable with `--variable`.
fn handoff_frame(args: &Args, mode: catnip_core::handoff::Mode) -> Result<(), String> {
    use catnip_core::handoff::Bgrt;
    let request = args.request();
    let loaded = catnip_ui::theme::load(request.theme, request.overrides, &args.files);
    for problem in &loaded.problems {
        eprintln!("  {problem}");
    }
    let image = match &args.bgrt {
        Some(path) => Some(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?),
        None => None,
    };
    let (x, y) = args.bgrt_at.unwrap_or_default();
    let table = Bgrt { displayed: args.bgrt_at.is_some(), turned: false, image_type: 0, address: 0, x, y };
    let inputs = catnip_ui::handoff::Inputs {
        mode,
        theme: &loaded.theme,
        scale_permille: catnip_ui::theme::scale_permille(request.scale, args.size.1),
        files: &args.files,
        bgrt: image.as_deref().map(|image| (table, image)),
        firmware_mode: Some(args.firmware_size.unwrap_or(args.size)),
        screen: args.size,
    };
    let decided = catnip_ui::handoff::decide(&inputs);
    for note in &decided.notes {
        eprintln!("handoff: {note}");
    }
    let mut canvas = catnip_ui::Canvas::new(args.size.0, args.size.1).ok_or("the screen is too large")?;
    catnip_ui::handoff::paint(&mut canvas, &decided.frame, decided.picture.as_ref());
    if let Some(path) = &args.screenshot {
        let png = encode_png(&canvas)?;
        std::fs::write(path, png).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("wrote {}", path.display());
    }
    if let Some(path) = &args.variable {
        std::fs::write(path, decided.frame.to_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        eprintln!("wrote {}", path.display());
    }
    Ok(())
}

/// The theme's name and problems, on stderr.
pub fn report(preview: &Preview) {
    let (w, h) = preview.gui.size();
    eprintln!("theme {} (\"{}\") at {w}x{h}", preview.theme.id, preview.theme.name);
    if preview.fallback {
        eprintln!("  the theme could not be used: this is the built-in default");
    }
    for problem in &preview.problems {
        eprintln!("  {problem}");
    }
}
