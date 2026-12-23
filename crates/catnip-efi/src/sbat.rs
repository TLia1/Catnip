//! The `.sbat` section (DESIGN.md, Security, Secure Boot paths).
//!
//! shim refuses to start a binary without SBAT metadata: a CSV list of the
//! components it is made of, each with a *generation*. When a security
//! hole is found, distributions publish a revocation that raises the
//! minimum generation, and shim then refuses every build older than the
//! fix. Bump [`GENERATION`] in the release that fixes such a hole.
//!
//! A distribution that patches Catnip adds its own line at build time:
//!
//! ```text
//! CATNIP_SBAT_VENDOR='catnip.arch,1,Arch Linux,catnip-boot,1.0.0-1,https://aur.archlinux.org/packages/catnip-boot' cargo xtask build --release
//! ```

/// Catnip's SBAT generation (a macro so that `concat!` can use it).
macro_rules! generation {
    () => {
        "1"
    };
}

const BASE: &str = concat!(
    "sbat,1,SBAT Version,sbat,1,https://github.com/rhboot/shim/blob/main/SBAT.md\n",
    "catnip,",
    generation!(),
    ",Catnip,catnip,",
    env!("CARGO_PKG_VERSION"),
    ",https://github.com/TLia1/Catnip\n",
);

const VENDOR: &str = match option_env!("CATNIP_SBAT_VENDOR") {
    Some(line) => line,
    None => "",
};

/// A newline after the vendor line, unless it has one.
const NEWLINE: usize = if VENDOR.is_empty() || VENDOR.as_bytes()[VENDOR.len() - 1] == b'\n' { 0 } else { 1 };
const LEN: usize = BASE.len() + VENDOR.len() + NEWLINE;

const fn build() -> [u8; LEN] {
    let mut out = [b'\n'; LEN];
    let mut i = 0;
    while i < BASE.len() {
        out[i] = BASE.as_bytes()[i];
        i += 1;
    }
    let mut j = 0;
    while j < VENDOR.len() {
        out[i + j] = VENDOR.as_bytes()[j];
        j += 1;
    }
    out
}

/// Kept by `#[used]` through LTO; the linker gives it its own section.
#[used]
#[unsafe(link_section = ".sbat")]
static SBAT: [u8; LEN] = build();
