//! The Graphics Output Protocol: choosing the mode once, then copying the
//! canvas's dirty rectangles to the screen with `Blt` (DESIGN.md, Display).
//!
//! The canvas is in `EFI_GRAPHICS_OUTPUT_BLT_PIXEL` order, so
//! `Blt(BufferToVideo)` works for every pixel format, `PixelBltOnly`
//! included, and video memory is never read back.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::config::Resolution;
use catnip_ui::{Canvas, Display, Rect};
use log::{info, warn};
use uefi::Handle;
use uefi::boot::{self, ScopedProtocol};
use uefi::proto::console::gop::{BltOp, BltPixel, BltRegion, EdidActive, EdidDiscovered, GraphicsOutput, Mode};

use crate::{clock, volume};

// The canvas's `u32` pixels are BltPixels only on a little-endian CPU, which
// every UEFI architecture Catnip builds for is.
const _: () = assert!(cfg!(target_endian = "little"));

/// The screen, in the mode Catnip chose.
pub struct Gop {
    gop: ScopedProtocol<GraphicsOutput>,
    width: u32,
    height: u32,
}

impl Gop {
    /// Finds the GOP, sets the mode `resolution` asks for, and returns it.
    /// `None` means text mode: no GOP, or no usable mode.
    pub fn open(resolution: Resolution) -> Option<Self> {
        let handle = gop_handle()?;
        let mut gop = match volume::open_shared::<GraphicsOutput>(handle) {
            Ok(gop) => gop,
            Err(e) => {
                warn!("cannot open the GOP: {e}");
                return None;
            }
        };
        let current = gop.current_mode_info();
        let modes: Vec<Mode> = gop.modes().collect();
        let list: Vec<String> = modes.iter().map(|m| size_text(m.info().resolution())).collect();
        info!("GOP modes: {}", list.join(" "));
        let preferred = preferred_resolution();
        if let Some((w, h)) = preferred {
            info!("display's preferred mode (EDID): {w}x{h}");
        }
        let current_size = current.resolution();
        let wanted = choose(&modes, current_size, resolution, preferred);
        let mode = match wanted {
            Some(mode) if mode.info().resolution() != current_size => {
                let start = clock::now_us();
                match gop.set_mode(&mode) {
                    Ok(()) => info!(
                        "GOP mode set to {} in {} us",
                        size_text(mode.info().resolution()),
                        clock::now_us() - start
                    ),
                    // Whatever mode that left, it is the one to draw in.
                    Err(e) => warn!("setting GOP mode {} failed: {e}", size_text(mode.info().resolution())),
                }
                gop.current_mode_info().resolution()
            }
            _ => {
                info!("keeping GOP mode {}", size_text(current_size));
                current_size
            }
        };
        let (width, height) = (u32::try_from(mode.0).ok()?, u32::try_from(mode.1).ok()?);
        if width == 0 || height == 0 {
            return None;
        }
        Some(Self { gop, width, height })
    }

    /// The mode the screen is in, without setting one: at the start, the
    /// one the firmware left (its logo's, in [`crate::handoff`]).
    pub fn current_size() -> Option<(u32, u32)> {
        let gop = volume::open_shared::<GraphicsOutput>(gop_handle()?).ok()?;
        let (width, height) = gop.current_mode_info().resolution();
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Something else (an image that started and returned) set another mode.
    pub fn mode_changed(&self) -> bool {
        self.gop.current_mode_info().resolution() != (self.width as usize, self.height as usize)
    }
}

impl Display for Gop {
    fn blit(&mut self, canvas: &Canvas, rect: Rect) {
        let rect = rect.intersect(&canvas.bounds());
        if rect.is_empty() || canvas.width() != self.width || canvas.height() != self.height {
            return;
        }
        let pixels = canvas.pixels();
        // SAFETY: BltPixel is four bytes (blue, green, red, reserved) with
        // an alignment of 1, and a canvas pixel is a `u32` whose bytes on a
        // little-endian CPU are blue, green, red, alpha: the same layout,
        // with a stricter alignment. The slice covers the same memory.
        let buffer = unsafe { core::slice::from_raw_parts(pixels.as_ptr().cast::<BltPixel>(), pixels.len()) };
        let op = BltOp::BufferToVideo {
            buffer,
            src: BltRegion::SubRectangle { coords: (rect.x as usize, rect.y as usize), px_stride: self.width as usize },
            dest: (rect.x as usize, rect.y as usize),
            dims: (rect.w as usize, rect.h as usize),
        };
        if let Err(e) = self.gop.blt(op) {
            warn!("Blt failed: {e}");
        }
    }
}

fn size_text((w, h): (usize, usize)) -> String {
    format!("{w}x{h}")
}

/// The GOP on the console-out handle (on EDK2 the console splitter's, which
/// drives every screen at once), or else the first one found.
fn gop_handle() -> Option<Handle> {
    let console = uefi::table::system_table_raw().and_then(|table| {
        // SAFETY: the system table stays valid and in place while boot
        // services run, and this only reads one of its fields.
        let raw = unsafe { table.as_ref() }.stdout_handle;
        // SAFETY: the firmware put a handle (or null) there; it is only used
        // to test for a protocol, which fails cleanly on a stale handle.
        unsafe { Handle::from_ptr(raw) }
    });
    if let Some(handle) = console
        && boot::test_protocol::<GraphicsOutput>(boot::OpenProtocolParams {
            handle,
            agent: boot::image_handle(),
            controller: None,
        })
        .unwrap_or(false)
    {
        return Some(handle);
    }
    match boot::get_handle_for_protocol::<GraphicsOutput>() {
        Ok(handle) => Some(handle),
        Err(e) => {
            info!("no GOP ({}): text mode", e.status());
            None
        }
    }
}

/// The preferred timing of the first display that reports an EDID, active
/// (what the display uses) before discovered (what it says it can do).
fn preferred_resolution() -> Option<(usize, usize)> {
    let handles = boot::find_handles::<GraphicsOutput>().ok()?;
    for handle in &handles {
        if let Some(size) =
            volume::open_shared::<EdidActive>(*handle).ok().and_then(|edid| edid.edid().and_then(parse_edid))
        {
            return Some(size);
        }
    }
    for handle in &handles {
        if let Some(size) =
            volume::open_shared::<EdidDiscovered>(*handle).ok().and_then(|edid| edid.edid().and_then(parse_edid))
        {
            return Some(size);
        }
    }
    None
}

/// The first detailed timing descriptor of an EDID block: the display's
/// preferred mode.
fn parse_edid(edid: &[u8]) -> Option<(usize, usize)> {
    const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
    if edid.len() < 128 || edid[..8] != HEADER {
        return None;
    }
    let d = &edid[54..72];
    // A pixel clock of zero marks a display descriptor, not a timing.
    if d[0] == 0 && d[1] == 0 {
        return None;
    }
    let width = usize::from(d[2]) | (usize::from(d[4] & 0xF0) << 4);
    let height = usize::from(d[5]) | (usize::from(d[7] & 0xF0) << 4);
    (width > 0 && height > 0).then_some((width, height))
}

/// Below this the firmware's current mode is a leftover default, not a
/// choice: 640x480 is what text-first firmware starts in.
const SMALL: (usize, usize) = (800, 600);

/// The mode to use: as `resolution` says, else the display's preferred one
/// (EDID), else the firmware's current mode, which firmware sets to the
/// panel's own for its logo (OVMF: QEMU's display size), unless that is
/// smaller than 800x600; then the largest. `None` keeps the current mode.
fn choose(
    modes: &[Mode],
    current: (usize, usize),
    resolution: Resolution,
    preferred: Option<(usize, usize)>,
) -> Option<Mode> {
    let find = |size: (usize, usize)| modes.iter().find(|m| m.info().resolution() == size).copied();
    match resolution {
        Resolution::Keep => return None,
        Resolution::Mode { width, height } => {
            let size = (width as usize, height as usize);
            if let Some(mode) = find(size) {
                return Some(mode);
            }
            warn!("display.resolution: the firmware has no {} mode; using the native one", size_text(size));
        }
        Resolution::Native => {}
    }
    if let Some(mode) = preferred.and_then(find) {
        return Some(mode);
    }
    if current.0 >= SMALL.0 && current.1 >= SMALL.1 {
        return None;
    }
    let largest = modes.iter().max_by_key(|m| {
        let (w, h) = m.info().resolution();
        (w * h, w)
    });
    largest.filter(|m| m.info().resolution() != current).copied()
}
