//! Building the initrd that Catnip serves to the kernel.
//!
//! Several initrds (microcode first, then the initramfs) are served as one
//! buffer. The kernel's initramfs unpacker only recognises a cpio header that
//! starts on a 4-byte boundary and skips zero bytes between archives, so each
//! part is padded with zeros to that boundary.

use alloc::vec::Vec;

/// Alignment of each part within the concatenated initrd.
pub const ALIGN: usize = 4;

/// Pads `initrd` with zeros so that the next part starts aligned.
pub fn pad(initrd: &mut Vec<u8>) {
    initrd.resize(initrd.len().next_multiple_of(ALIGN), 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn pads_to_four_bytes() {
        let mut buf = vec![1, 2, 3, 4, 5];
        pad(&mut buf);
        assert_eq!(buf, [1, 2, 3, 4, 5, 0, 0, 0]);
        pad(&mut buf);
        assert_eq!(buf.len(), 8, "already aligned: unchanged");
        let mut empty = Vec::new();
        pad(&mut empty);
        assert!(empty.is_empty());
    }
}
