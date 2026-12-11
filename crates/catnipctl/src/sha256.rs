//! SHA-256 of files, for the snapshot store's content-addressed names. The
//! hash itself is `catnip-core`'s.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub use catnip_core::sha256::{Sha256, hex};

/// The hash of a file's contents, in hex.
pub fn file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::default();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hex(&hash.finish()))
}
