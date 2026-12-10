//! Reading the files a theme names: its `theme.toml`, fonts, images and
//! icons, on the ESP. The firmware layer implements [`Files`] over the
//! volume Catnip was loaded from; `catnip-preview` and `catnipctl` over a
//! directory; tests over memory.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Why a file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// It is not there: an optional file, such as an icon, is then skipped
    /// without a word.
    NotFound,
    /// Over the size limit given.
    TooLarge,
    Other(String),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("not found"),
            Self::TooLarge => f.write_str("too large"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

/// Read access to the ESP. Paths are absolute, with `/`:
/// `/EFI/catnip/themes/midnight/theme.toml`.
pub trait Files {
    /// The whole file, refused before reading if it is over `max` bytes.
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError>;
}

/// No files at all: only what is compiled in.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFiles;

impl Files for NoFiles {
    fn read(&self, _: &str, _: usize) -> Result<Vec<u8>, FileError> {
        Err(FileError::NotFound)
    }
}

/// Files held in memory, for tests and fuzzing.
#[derive(Debug, Clone, Default)]
pub struct MemFiles {
    pub files: Vec<(String, Vec<u8>)>,
}

impl MemFiles {
    #[must_use]
    pub fn with(mut self, path: &str, data: impl Into<Vec<u8>>) -> Self {
        self.files.push((path.into(), data.into()));
        self
    }
}

impl Files for MemFiles {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        let (_, data) = self.files.iter().find(|(p, _)| p == path).ok_or(FileError::NotFound)?;
        if data.len() > max {
            return Err(FileError::TooLarge);
        }
        Ok(data.clone())
    }
}
