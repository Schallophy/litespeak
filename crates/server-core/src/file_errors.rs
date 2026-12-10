//! The file errors the transfer layer answers with.
//!
//! Kept separate from the command error codes so the file layer does not depend
//! on the dispatcher.

pub const FILE_INVALID_NAME: u32 = 0x0800;
pub const FILE_ALREADY_EXISTS: u32 = 0x0802;
pub const FILE_NOT_FOUND: u32 = 0x0803;
pub const FILE_NOT_EMPTY: u32 = 0x0804;
