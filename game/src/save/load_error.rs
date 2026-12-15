//! Failure reason for a two-slot load. Only displayed if both slots fail
//! or the chosen payload cannot be decoded.
use psx_mc::Error;

#[derive(Clone, Copy)]
pub enum LoadError {
    Missing,
    Unreadable,
    NoCard,
}

impl LoadError {
    /// A successful card read still has to pass world decoding. Keep the
    /// unreadable message in reserve until a slot actually loads.
    #[inline]
    pub fn observe(&mut self, read: psx_mc::Result<usize>) -> Option<usize> {
        match read {
            Err(Error::NoCard) => *self = Self::NoCard,
            Err(Error::NotFound | Error::NotFormatted) => {}
            _ if !matches!(self, Self::NoCard) => *self = Self::Unreadable,
            _ => {}
        }
        read.ok()
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Missing => "NO SAVE ON THIS CARD",
            Self::NoCard => "NO MEMORY CARD IN SLOT 1",
            Self::Unreadable => "SAVE CANNOT BE READ",
        }
    }
}
