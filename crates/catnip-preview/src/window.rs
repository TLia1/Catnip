//! The preview window: the frame, the keys, and a reload whenever a file
//! of the theme changes.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use catnip_core::config::Scale;
use catnip_core::key::Key as CKey;
use catnip_core::menu::Update;
use catnip_preview::{Nowhere, PRESETS, Preview};
use minifb::{InputCallback, Key, KeyRepeat, Window, WindowOptions};

use crate::{Args, report};

const TICK: Duration = Duration::from_millis(100);
const SCALES: [Scale; 4] = [Scale::Auto, Scale::Factor(1.0), Scale::Factor(1.5), Scale::Factor(2.0)];

/// Typed characters, from minifb's callback.
struct Typed(Rc<RefCell<Vec<char>>>);

impl InputCallback for Typed {
    fn add_char(&mut self, c: u32) {
        if let Some(c) = char::from_u32(c).filter(|c| !c.is_control()) {
            self.0.borrow_mut().push(c);
        }
    }
}

fn key(key: Key, ctrl: bool) -> Option<CKey> {
    Some(match key {
        Key::Up => CKey::Up,
        Key::Down => CKey::Down,
        Key::Left if ctrl => CKey::CtrlLeft,
        Key::Right if ctrl => CKey::CtrlRight,
        Key::Left => CKey::Left,
        Key::Right => CKey::Right,
        Key::Home => CKey::Home,
        Key::End => CKey::End,
        Key::PageUp => CKey::PageUp,
        Key::PageDown => CKey::PageDown,
        Key::Enter | Key::NumPadEnter => CKey::Enter,
        Key::Escape => CKey::Escape,
        Key::Tab => CKey::Tab,
        Key::Backspace => CKey::Backspace,
        Key::Delete => CKey::Delete,
        Key::F1 => CKey::Function(1),
        Key::F2 => CKey::Function(2),
        Key::F12 => CKey::Function(12),
        _ => return None,
    })
}

/// When each watched file last changed.
fn stamps(args: &Args) -> Vec<Option<SystemTime>> {
    args.files.watched().iter().map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).collect()
}

fn open(args: &Args) -> Result<Preview, String> {
    let preview = Preview::open(&args.request(), &args.fixtures, &args.files)?;
    report(&preview);
    Ok(preview)
}

pub fn run(mut args: Args) -> Result<(), String> {
    let mut preview = open(&args)?;
    let mut scale = SCALES.iter().position(|s| Some(*s) == args.scale).unwrap_or(0);
    let (w, h) = args.size;
    // A window that fits a laptop screen; the frame is scaled into it.
    let fit = |w: u32, h: u32| {
        let k = (1600.0 / w as f32).min(900.0 / h as f32).min(1.0);
        ((w as f32 * k) as usize, (h as f32 * k) as usize)
    };
    let (ww, wh) = fit(w, h);
    let options =
        WindowOptions { resize: true, scale_mode: minifb::ScaleMode::AspectRatioStretch, ..Default::default() };
    let mut window = Window::new("catnip-preview", ww, wh, options).map_err(|e| e.to_string())?;
    window.set_target_fps(60);
    let typed = Rc::new(RefCell::new(Vec::new()));
    window.set_input_callback(Box::new(Typed(typed.clone())));
    let mut buffer: Vec<u32> = Vec::new();
    let mut last_tick = Instant::now();
    let mut last_look = Instant::now();
    let mut seen = stamps(&args);
    while window.is_open() {
        let mut reload = false;
        let ctrl = window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl);
        let mut keys: Vec<CKey> = Vec::new();
        for k in window.get_keys_pressed(KeyRepeat::Yes) {
            match k {
                Key::F5 => reload = true,
                Key::F6 => {
                    let i = PRESETS.iter().position(|&p| p == args.size).map_or(0, |i| (i + 1) % PRESETS.len());
                    args.size = PRESETS[i];
                    reload = true;
                }
                Key::F7 => {
                    scale = (scale + 1) % SCALES.len();
                    args.scale = Some(SCALES[scale]);
                    reload = true;
                }
                _ if ctrl && (Key::A as usize..=Key::Z as usize).contains(&(k as usize)) => {
                    keys.push(CKey::Ctrl((b'a' + (k as usize - Key::A as usize) as u8) as char));
                }
                _ => keys.extend(key(k, ctrl)),
            }
        }
        if !ctrl {
            keys.extend(typed.borrow_mut().drain(..).map(CKey::Char));
        } else {
            typed.borrow_mut().clear();
        }
        for k in keys {
            let update = preview.menu.on_key(k);
            show(&mut preview, update);
        }
        if last_tick.elapsed() >= TICK {
            last_tick = Instant::now();
            let update = preview.menu.on_tick(TICK.as_millis() as u64);
            show(&mut preview, update);
        }
        if last_look.elapsed() >= Duration::from_millis(400) {
            last_look = Instant::now();
            let now = stamps(&args);
            if now != seen {
                seen = now;
                reload = true;
            }
        }
        if reload {
            match open(&args) {
                Ok(p) => preview = p,
                Err(e) => eprintln!("catnip-preview: {e}"),
            }
        }
        let frame = preview.frame();
        buffer.clear();
        buffer.extend(frame.pixels().iter().map(|p| p & 0x00FF_FFFF));
        window
            .update_with_buffer(&buffer, frame.width() as usize, frame.height() as usize)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn show(preview: &mut Preview, update: Update) {
    preview.gui.draw(&mut preview.menu, update.redraw, &mut Nowhere);
    if let Some(index) = update.boot {
        let boot = preview.menu.boot_entry(index);
        let edited = if boot.edited { ", edited" } else { "" };
        eprintln!("boot {} ({}{edited}): Catnip would boot it here", boot.entry.id, boot.entry.title);
    }
}
