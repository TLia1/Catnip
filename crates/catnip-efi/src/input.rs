//! What wakes the menu loop: a key press or the 100 ms timer tick
//! (DESIGN.md, Input and the event loop). Between them Catnip sleeps in
//! `WaitForEvent`, so an idle menu uses no CPU.
//!
//! Keys come through `SimpleTextInputEx` when the console has it, since only
//! it reports Ctrl, which the editor needs for Ctrl+← and Ctrl+→. Otherwise
//! plain `SimpleTextInput`, which (like a serial terminal) reports
//! Ctrl+letter as the control codes 0x01–0x1A; both end up as the same
//! [`Key`]s (DESIGN.md, Keys).

use alloc::vec::Vec;
use core::time::Duration;

use catnip_core::menu::Key;
use log::{info, warn};
use uefi::boot::{self, EventType, TimerTrigger, Tpl};
use uefi::proto::console::text::{InputEx, Key as UefiKey, KeyData, ScanCode};
use uefi::{Handle, system};
use uefi_raw::protocol::console::KeyShiftState;

use crate::volume;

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
    /// The console-in handle, when it has `SimpleTextInputEx`.
    ex: Option<Handle>,
}

impl Events {
    pub fn new() -> Self {
        let mut events = Vec::new();
        let ex = console_in().and_then(|handle| {
            let event = volume::open_shared::<InputEx>(handle).and_then(|input| input.wait_for_key_event()).ok()?;
            Some((handle, event))
        });
        info!("keyboard: {}", if ex.is_some() { "SimpleTextInputEx" } else { "SimpleTextInput" });
        let (ex, key_event) = match ex {
            Some((handle, event)) => (Some(handle), Ok(event)),
            None => (None, system::with_stdin(|input| input.wait_for_key_event())),
        };
        let key = match key_event {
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
        Self { events, key, tick, ex }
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
                Ok(index) if Some(index) == self.key => match self.read_key() {
                    Ok(Some(key)) => return Event::Key(key),
                    // The event fired but the key was already taken, or it
                    // was a modifier alone.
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

    fn read_key(&self) -> uefi::Result<Option<Key>> {
        match self.ex {
            Some(handle) => {
                let data = volume::open_shared::<InputEx>(handle)?.read_key()?;
                Ok(data.and_then(map_key_ex))
            }
            None => system::with_stdin(|input| input.read_key()).map(|key| key.and_then(map_key)),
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

/// The handle of the console-in device, `ConsoleInHandle` in the system table.
fn console_in() -> Option<Handle> {
    let table = uefi::table::system_table_raw()?;
    // SAFETY: the system table stays valid and in place while boot services
    // run, and this only reads one of its fields.
    let raw = unsafe { table.as_ref() }.stdin_handle;
    // SAFETY: the firmware put a handle (or null) there; it is only used to
    // open a protocol, which fails cleanly on a stale handle.
    unsafe { Handle::from_ptr(raw) }
}

/// Maps a `SimpleTextInputEx` key: Ctrl and a letter, or Ctrl and an arrow,
/// when the firmware reports Ctrl; anything else as [`map_key`] does.
fn map_key_ex(data: KeyData) -> Option<Key> {
    let state = data.key_state.key_shift_state.unwrap_or(KeyShiftState::empty());
    let ctrl = state.intersects(KeyShiftState::LEFT_CONTROL | KeyShiftState::RIGHT_CONTROL);
    let alt = state.intersects(KeyShiftState::LEFT_ALT | KeyShiftState::RIGHT_ALT);
    if ctrl && !alt {
        match data.key {
            UefiKey::Printable(c) if char::from(c).is_ascii_alphabetic() => {
                return Some(Key::Ctrl(char::from(c).to_ascii_lowercase()));
            }
            UefiKey::Special(ScanCode::LEFT) => return Some(Key::CtrlLeft),
            UefiKey::Special(ScanCode::RIGHT) => return Some(Key::CtrlRight),
            // Some firmware already sends Ctrl+letter as a control code.
            _ => {}
        }
    }
    map_key(data.key)
}

/// Maps a `SimpleTextInput` key onto the menu's keys, or `None` for an
/// empty report (a modifier pressed alone).
fn map_key(key: UefiKey) -> Option<Key> {
    Some(match key {
        UefiKey::Printable(c) if u16::from(c) == 0 => return None,
        UefiKey::Printable(c) => Key::from_char(char::from(c)),
        UefiKey::Special(ScanCode::NULL) => return None,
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
    })
}
