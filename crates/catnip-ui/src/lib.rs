//! Catnip's renderer.
//!
//! The software canvas and the dirty-rectangle compositor, images and fonts
//! (DESIGN.md, Rendering stack), and the theme engine: themes loaded from
//! the ESP with inheritance and overrides, widgets placed by anchor, and
//! menus laid out as a list or a grid (DESIGN.md, Theme engine).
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
pub mod files;
pub mod font;
pub mod geom;
pub mod gui;
pub mod handoff;
pub mod image;
pub mod layout;
pub mod psf;
pub mod template;
#[cfg(test)]
mod testdata;
pub mod theme;

pub use canvas::{Canvas, Gradient};
pub use color::Color;
pub use compositor::Display;
pub use files::{FileError, Files, MemFiles, NoFiles};
pub use geom::Rect;
pub use gui::{Env, Gui, GuiError, Time};
pub use image::{Fit, Image, ImageError};
pub use theme::Theme;
