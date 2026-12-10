//! Catnip's renderer.
//!
//! The software canvas and the dirty-rectangle compositor, images and fonts,
//! and the screens of the default list theme (DESIGN.md, Rendering stack).
//! Like `catnip-core` it is `no_std` and never touches the firmware: the
//! firmware layer hands it a [`Display`] to copy finished rectangles to.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_code)]

extern crate alloc;

pub mod assets;
mod bmp;
pub mod canvas;
pub mod color;
pub mod compositor;
pub mod font;
pub mod geom;
pub mod gui;
pub mod image;
pub mod psf;
#[cfg(test)]
mod testdata;
pub mod theme;

pub use canvas::{Canvas, Gradient};
pub use color::Color;
pub use compositor::Display;
pub use geom::Rect;
pub use gui::{Gui, GuiError};
pub use image::{Fit, Image, ImageError};
pub use theme::Theme;
