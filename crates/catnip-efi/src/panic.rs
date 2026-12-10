//! Panic handler: report on serial and on screen, wait for a key, reboot.
//! (DESIGN.md, Robustness and fallbacks.)

use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;

use uefi::proto::console::text::Color;
use uefi::runtime::{self, ResetType};
use uefi::{Status, boot, system};

use crate::{clock, logger, screen};

static PANICKING: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    // A panic while reporting a panic: report nothing more, just reboot.
    if PANICKING.swap(true, Ordering::SeqCst) {
        reboot();
    }

    let message = info.message();
    let (file, line) = info.location().map_or(("?", 0), |l| (l.file(), l.line()));
    let at = clock::now_us();
    let (secs, micros) = (at / 1_000_000, at % 1_000_000);

    // Serial first: it is the channel most likely to survive whatever broke.
    // Same layout as log lines, without allocating.
    logger::write_serial_raw(format_args!("\r\n[{secs:5}.{micros:06}] PANIC {file}:{line}: {message}\r\n"));
    logger::test_event("panic");

    screen::with(|out| {
        // A clean screen: in graphics mode the console's cursor could be
        // anywhere on the canvas.
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = out.clear();
        let _ = out.set_color(Color::White, Color::Red);
        let _ = write!(out, "\n  Catnip crashed: {message}\n  at {file}:{line}\n");
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = write!(out, "\n  Press any key to reboot.\n");
    });

    wait_for_any_key();
    reboot();
}

fn wait_for_any_key() {
    // Poll rather than WaitForEvent, which fails if we panicked at a raised
    // TPL. No key read in Catnip can panic midway, so this cannot re-enter
    // an interrupted `with_stdin`.
    loop {
        if let Ok(Some(_)) = system::with_stdin(|input| input.read_key()) {
            return;
        }
        boot::stall(Duration::from_millis(20));
    }
}

fn reboot() -> ! {
    if uefi::table::system_table_raw().is_some() {
        runtime::reset(ResetType::COLD, Status::ABORTED, None);
    }
    loop {
        core::hint::spin_loop();
    }
}
