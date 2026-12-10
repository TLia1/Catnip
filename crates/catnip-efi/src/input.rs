//! What wakes the menu loop: a key press or the 100 ms timer tick
//! (DESIGN.md, Input and the event loop). Between them Catnip sleeps in
//! `WaitForEvent`, so an idle menu uses no CPU.
//!
//! M1 reads keys through plain `SimpleTextInput`; `SimpleTextInputEx`, for
//! the Ctrl combinations the editor needs, arrives with M3.

use alloc::vec::Vec;
use core::time::Duration;

use catnip_core::menu::Key;
use log::warn;
use uefi::boot::{self, EventType, TimerTrigger, Tpl};
use uefi::proto::console::text::{Key as UefiKey, ScanCode};
use uefi::system;

/// How often the countdown advances.
pub const TICK: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Tick,
}

/// The events the loop waits on. Either may be missing: with no keyboard the
/// countdown still boots the default, and with no timer keys still work.
pub struct Events {
    events: Vec<uefi::Event>,
    key: Option<usize>,
    tick: Option<usize>,
}

impl Events {
    pub fn new() -> Self {
        let mut events = Vec::new();
        let key = match system::with_stdin(|input| input.wait_for_key_event()) {
            Ok(event) => {
                events.push(event);
                Some(events.len() - 1)
            }
            Err(e) => {
                warn!("no keyboard input: {e}");
                None
            }
        };
        let tick = match new_tick() {
            Ok(event) => {
                events.push(event);
                Some(events.len() - 1)
            }
            Err(e) => {
                warn!("no timer, so no countdown: {e}");
                None
            }
        };
        Self { events, key, tick }
    }

    /// Blocks until the next key or tick.
    pub fn wait(&mut self) -> Event {
        loop {
            if self.events.is_empty() {
                // Nothing to wait on: behave as a slow timer.
                boot::stall(TICK);
                return Event::Tick;
            }
            match boot::wait_for_event(&self.events) {
                Ok(index) if Some(index) == self.key => match system::with_stdin(|input| input.read_key()) {
                    Ok(Some(key)) => return Event::Key(map_key(key)),
                    // The event fired but the key was already taken.
                    Ok(None) => {}
                    // A failing keyboard may keep signalling: pace the loop
                    // like a tick so the countdown still runs.
                    Err(e) => {
                        warn!("reading a key failed: {e}");
                        boot::stall(TICK);
                        return Event::Tick;
                    }
                },
                Ok(_) => return Event::Tick,
                Err(e) => {
                    warn!("WaitForEvent failed: {}", e.status());
                    boot::stall(TICK);
                    return Event::Tick;
                }
            }
        }
    }

    /// Stops the tick, before handing the machine to another image.
    pub fn pause(&self) {
        if let Some(tick) = self.tick {
            let _ = boot::set_timer(&self.events[tick], TimerTrigger::Cancel);
        }
    }

    /// Restarts the tick after a boot attempt returned.
    pub fn resume(&self) {
        if let Some(tick) = self.tick
            && let Err(e) = boot::set_timer(&self.events[tick], TimerTrigger::Periodic(TICK))
        {
            warn!("could not restart the timer: {e}");
        }
    }
}

/// Whether a key is pressed within `ms` milliseconds (or was pressed
/// before Catnip started). The key itself is consumed.
pub fn key_within(ms: u32) -> bool {
    // Stall rather than the clock: it works even when the clock could not
    // be calibrated.
    const STEP_MS: u32 = 10;
    for step in 0..=ms.div_ceil(STEP_MS) {
        if let Ok(Some(_)) = system::with_stdin(|input| input.read_key()) {
            return true;
        }
        if step < ms.div_ceil(STEP_MS) {
            boot::stall(Duration::from_millis(STEP_MS.into()));
        }
    }
    false
}

fn new_tick() -> uefi::Result<uefi::Event> {
    // SAFETY: a plain TIMER event with no notification function, so no
    // callback can run after Catnip hands over to an OS.
    let tick = unsafe { boot::create_event(EventType::TIMER, Tpl::APPLICATION, None, None) }?;
    if let Err(e) = boot::set_timer(&tick, TimerTrigger::Periodic(TICK)) {
        let _ = boot::close_event(tick);
        return Err(e);
    }
    Ok(tick)
}

/// Maps a `SimpleTextInput` key onto the menu's keys. Serial terminals send
/// Enter as CR or LF; both count.
fn map_key(key: UefiKey) -> Key {
    match key {
        UefiKey::Printable(c) => match char::from(c) {
            '\r' | '\n' => Key::Enter,
            '\t' => Key::Tab,
            '\u{8}' => Key::Backspace,
            c => Key::Char(c),
        },
        UefiKey::Special(code) => match code {
            ScanCode::UP => Key::Up,
            ScanCode::DOWN => Key::Down,
            ScanCode::LEFT => Key::Left,
            ScanCode::RIGHT => Key::Right,
            ScanCode::HOME => Key::Home,
            ScanCode::END => Key::End,
            ScanCode::PAGE_UP => Key::PageUp,
            ScanCode::PAGE_DOWN => Key::PageDown,
            ScanCode::DELETE => Key::Delete,
            ScanCode::ESCAPE => Key::Escape,
            ScanCode(raw @ 0x0B..=0x16) => Key::Function((raw - 0x0A) as u8),
            _ => Key::Other,
        },
    }
}
