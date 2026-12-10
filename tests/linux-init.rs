//! `/init` for Catnip's Linux boot test (`cargo xtask test`, `cargo xtask run --kernel`).
//!
//! Proves end to end that what Catnip passed reached the kernel: it prints
//! the kernel command line and the marker file each initrd carries on the
//! console, then powers the machine off. xtask builds it as a static
//! binary with plain `rustc`; it is not part of the workspace.

use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::io::Write;
use std::ptr;
use std::time::Duration;

unsafe extern "C" {
    fn mount(
        source: *const c_char,
        target: *const c_char,
        fstype: *const c_char,
        flags: c_ulong,
        data: *const c_void,
    ) -> c_int;
    fn reboot(op: c_int) -> c_int;
    fn sync();
}

/// `RB_POWER_OFF` from `<sys/reboot.h>`.
const RB_POWER_OFF: c_int = 0x4321_fedc;

/// Writes one line to the console, ignoring errors: a failed write must not
/// panic, which would kill init and the kernel with it.
fn say(line: &str) {
    let _ = writeln!(std::io::stdout(), "CATNIP-INIT {line}");
}

fn main() {
    let _ = std::fs::create_dir("/proc");
    // SAFETY: every pointer is a NUL-terminated literal or null, as mount(2) expects.
    let mounted = unsafe { mount(c"proc".as_ptr(), c"/proc".as_ptr(), c"proc".as_ptr(), 0, ptr::null()) };
    if mounted != 0 {
        say("error=could not mount /proc");
    }
    match std::fs::read_to_string("/proc/cmdline") {
        Ok(cmdline) => say(&format!("cmdline={}", cmdline.trim_end())),
        Err(e) => say(&format!("error=reading /proc/cmdline: {e}")),
    }
    for name in ["early", "main"] {
        match std::fs::read_to_string(format!("/catnip-test/{name}")) {
            Ok(text) => say(&format!("{name}={}", text.trim_end())),
            Err(e) => say(&format!("{name}=missing ({e})")),
        }
    }
    say("poweroff");
    let _ = std::io::stdout().flush();
    // SAFETY: sync(2) takes no arguments and cannot fail.
    unsafe { sync() };
    // SAFETY: reboot(2) with a valid command; as PID 1 we may call it.
    unsafe { reboot(RB_POWER_OFF) };
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}
