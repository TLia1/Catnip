//! `catnip-preview`'s library: a theme rendered by the bootloader's own
//! `catnip-ui` code, from folders on the desktop and a fixture menu
//! (DESIGN.md, Previewing). The binary shows it in a window or writes a
//! screenshot; the golden-image tests compare it with the stored frames.

#![forbid(unsafe_code)]

pub mod fixtures;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use catnip_core::config::Scale;
use catnip_core::diag::Problem;
use catnip_core::menu::{Menu, Redraw};
use catnip_core::toml::Table;
use catnip_ui::compositor::Display;
use catnip_ui::theme::{self, Theme};
use catnip_ui::{Canvas, FileError, Files, Gui, Rect, Time};

pub use fixtures::Fixtures;

/// The screen sizes a theme is checked at (DESIGN.md, Previewing).
pub const PRESETS: [(u32, u32); 3] = [(1366, 768), (1920, 1080), (3840, 2160)];

/// What the clock shows in a preview, so screenshots stay the same.
pub const CLOCK: Time = Time { year: 2026, month: 5, day: 1, hour: 9, minute: 41 };

/// The ESP as folders on the desktop: a mounted ESP or a copy, and theme
/// folders being worked on, each standing in for
/// `/EFI/catnip/themes/<its name>`.
#[derive(Debug, Clone, Default)]
pub struct DirFiles {
    pub esp: Option<PathBuf>,
    pub themes: Vec<(String, PathBuf)>,
}

impl DirFiles {
    /// Where an ESP path is on the desktop.
    #[must_use]
    pub fn locate(&self, path: &str) -> Option<PathBuf> {
        let relative = path.strip_prefix('/')?;
        if let Some(rest) = path.strip_prefix(&format!("{}/", theme::load::DIR)) {
            let (name, inside) = rest.split_once('/')?;
            if let Some((_, dir)) = self.themes.iter().find(|(n, _)| n == name) {
                return Some(dir.join(inside));
            }
        }
        // FAT is case-insensitive; a copy on a Linux filesystem is not.
        // Try the path as written, then each part matched without case.
        let esp = self.esp.as_ref()?;
        let exact = esp.join(relative);
        if exact.exists() {
            return Some(exact);
        }
        let mut here = esp.clone();
        for part in relative.split('/') {
            let found = fs::read_dir(&here).ok()?.flatten().find(|e| e.file_name().eq_ignore_ascii_case(part))?;
            here = found.path();
        }
        Some(here)
    }

    /// The files a hot reload watches: every file under the theme folders.
    #[must_use]
    pub fn watched(&self) -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: u32) {
            let Ok(entries) = fs::read_dir(dir) else { return };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && depth < 4 {
                    walk(&path, out, depth + 1);
                } else {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        for (_, dir) in &self.themes {
            walk(dir, &mut out, 0);
        }
        out.sort();
        out
    }
}

impl Files for DirFiles {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        let local = self.locate(path).ok_or(FileError::NotFound)?;
        let meta = fs::metadata(&local).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => FileError::NotFound,
            _ => FileError::Other(e.to_string()),
        })?;
        if !meta.is_file() {
            return Err(FileError::NotFound);
        }
        if meta.len() > max as u64 {
            return Err(FileError::TooLarge);
        }
        fs::read(&local).map_err(|e| FileError::Other(e.to_string()))
    }
}

/// A [`Display`] that throws the pixels away: the frame stays in the GUI.
#[derive(Debug, Default)]
pub struct Nowhere;

impl Display for Nowhere {
    fn blit(&mut self, _: &Canvas, _: Rect) {}
}

/// What to show.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    /// A theme folder name, or `None` for the default.
    pub theme: Option<&'a str>,
    /// `[theme_overrides]` from a `catnip.toml`.
    pub overrides: Option<&'a Table>,
    pub size: (u32, u32),
    pub scale: Scale,
}

/// A theme on a screen, with its menu.
#[derive(Debug)]
pub struct Preview {
    pub gui: Gui,
    pub menu: Menu,
    pub theme: Theme,
    /// The theme fell back to the built-in default.
    pub fallback: bool,
    /// The theme's problems and those with its files; the fixtures' own
    /// are left out.
    pub problems: Vec<Problem>,
}

impl Preview {
    /// Loads the theme and draws the first frame.
    pub fn open(request: &Request<'_>, fixtures: &Fixtures, files: &dyn Files) -> Result<Self, String> {
        let loaded = theme::load(request.theme, request.overrides, files);
        let mut menu = fixtures.menu();
        let (w, h) = request.size;
        let mut gui =
            Gui::new(w, h, &loaded.theme, request.scale, files, menu.entries()).map_err(|e| format!("{w}x{h}: {e}"))?;
        gui.set_env(fixtures.env.clone());
        gui.set_clock(|| Some(CLOCK));
        let mut problems = loaded.problems;
        problems.extend(gui.take_problems());
        menu.add_problems(problems.clone());
        gui.draw(&mut menu, Redraw { all: true, ..Redraw::default() }, &mut Nowhere);
        Ok(Self { gui, menu, theme: loaded.theme, fallback: loaded.fallback, problems })
    }

    #[must_use]
    pub fn frame(&self) -> &Canvas {
        self.gui.frame()
    }
}

/// A frame as RGB bytes.
#[must_use]
pub fn rgb(canvas: &Canvas) -> Vec<u8> {
    // The frame is opaque: premultiplied and straight are the same.
    canvas.pixels().iter().flat_map(|&p| [(p >> 16) as u8, (p >> 8) as u8, p as u8]).collect()
}

/// A frame as a PNG file.
pub fn encode_png(canvas: &Canvas) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, canvas.width(), canvas.height());
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::High);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb(canvas)).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// An 8-bit RGB or RGBA PNG as its size and RGB bytes.
pub fn decode_png(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("the image is too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let data = &buf[..info.buffer_size()];
    let rgb = match info.color_type {
        png::ColorType::Rgb => data.to_vec(),
        png::ColorType::Rgba => data.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|&g| [g, g, g]).collect(),
        png::ColorType::GrayscaleAlpha => data.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0]]).collect(),
        png::ColorType::Indexed => return Err("indexed PNG after expansion".into()),
    };
    Ok((info.width, info.height, rgb))
}

/// How two frames of the same size differ: the pixels whose channels
/// differ by more than `tolerance`, and the largest difference.
#[must_use]
pub fn compare(a: &[u8], b: &[u8], tolerance: u8) -> (usize, u8) {
    let mut over = 0;
    let mut worst = 0;
    for (pa, pb) in a.as_chunks::<3>().0.iter().zip(b.as_chunks::<3>().0) {
        let d = pa.iter().zip(pb).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        worst = worst.max(d);
        if d > tolerance {
            over += 1;
        }
    }
    (over, worst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esp_paths_map_to_folders() {
        let dir = std::env::temp_dir().join(format!("catnip-preview-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("ESP/EFI/Catnip/Icons")).unwrap();
        fs::write(dir.join("ESP/EFI/Catnip/Icons/arch.png"), b"x").unwrap();
        fs::create_dir_all(dir.join("work/mine")).unwrap();
        fs::write(dir.join("work/mine/theme.toml"), b"[theme]").unwrap();
        let files = DirFiles { esp: Some(dir.join("ESP")), themes: vec![("mine".into(), dir.join("work/mine"))] };
        assert_eq!(files.read("/EFI/catnip/icons/arch.png", 10).unwrap(), b"x", "found without case");
        assert_eq!(files.read("/EFI/catnip/themes/mine/theme.toml", 100).unwrap(), b"[theme]");
        assert_eq!(files.read("/EFI/catnip/icons/arch.png", 0).unwrap_err(), FileError::TooLarge);
        assert_eq!(files.read("/EFI/catnip/icons/none.png", 10).unwrap_err(), FileError::NotFound);
        assert_eq!(files.watched(), [dir.join("work/mine/theme.toml")]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn png_round_trip() {
        let fixtures = Fixtures::parse(fixtures::DEFAULT).unwrap();
        let request = Request { theme: None, overrides: None, size: (640, 480), scale: Scale::Auto };
        let preview = Preview::open(&request, &fixtures, &DirFiles::default()).unwrap();
        assert!(preview.problems.is_empty());
        let png = encode_png(preview.frame()).unwrap();
        let (w, h, rgb_back) = decode_png(&png).unwrap();
        assert_eq!((w, h), (640, 480));
        assert_eq!(compare(&rgb(preview.frame()), &rgb_back, 0), (0, 0));
    }
}
