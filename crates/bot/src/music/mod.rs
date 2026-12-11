//! The music side of the bot: sources, decoding and the queue.

pub mod decoder;
pub mod kugou;
pub mod login_store;
pub mod source;

pub use decoder::Decoder;
pub use source::{PlayError, Source, SourceKind, Stream, Track};
