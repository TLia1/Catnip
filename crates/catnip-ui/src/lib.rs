//! Catnip's renderer.
//!
//! Planned contents (see `docs/DESIGN.md`, Rendering stack and Theme engine):
//! the software canvas and dirty-rectangle compositor, fonts and images, the
//! theme loader, layout and widgets. Like `catnip-core` it is `no_std` and
//! never touches the firmware; the canvas blit path is the one place outside
//! `catnip-efi` where `unsafe` may appear, each block with a `// SAFETY:` note.
//!
//! Empty in M0; graphics arrive in M4.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_code)]

extern crate alloc;
