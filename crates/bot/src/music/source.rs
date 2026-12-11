//! The music source seam.
//!
//! A source answers two questions: what matches a search, and how do the
//! bytes of one match get played. The bot never sees a URL or a provider id;
//! it hands the source a query and gets back tracks it can describe to a
//! listener.

use std::sync::Arc;

use super::kugou;

/// One playable item, as the bot describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub duration_seconds: Option<u64>,
    /// Which source produced it. Shown in the status line so a listener knows
    /// why the quality changed.
    pub source: SourceKind,
    /// The quality the source managed to fetch.
    pub quality: Option<String>,
    /// The provider's own handle. Never shown to a listener.
    pub id: String,
}

impl Track {
    pub fn describe(&self) -> String {
        let mut text = if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} - {}", self.title, self.artist)
        };
        if let Some(source) = self.source.label() {
            text.push_str(&format!("（{source}"));
        }
        if let Some(quality) = self.quality.as_deref() {
            text.push_str(&format!(" · {}", kugou::quality_label(quality)));
        }
        text.push('）');
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Kugou,
}

impl SourceKind {
    pub fn label(self) -> Option<&'static str> {
        match self {
            SourceKind::Kugou => Some("酷狗"),
        }
    }
}

/// A playable stream.
///
/// The bytes arrive in blocks; the bot writes one block per tick. Cancelling
/// stops the underlying process.
pub trait Stream: Send {
    fn next_block(&mut self) -> Option<Vec<i16>>;
    fn cancel(&mut self);
}

/// Why a track could not be played.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayError {
    /// The account does not hold the rights to this track.
    NeedsVip,
    /// The source refused for another reason.
    Refused(String),
    /// The login has to be renewed before this can work.
    NeedsLogin,
}

impl std::fmt::Display for PlayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlayError::NeedsVip => write!(f, "这首歌需要该酷狗账号的会员权限"),
            PlayError::Refused(message) => write!(f, "{message}"),
            PlayError::NeedsLogin => write!(f, "还没有登录酷狗，用 !login <手机号> 登录后再试"),
        }
    }
}

/// The search-and-play seam.
pub trait Source: Send {
    fn name(&self) -> &'static str;
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Track>, String>;
    fn play(&self, track: &Track) -> Result<Box<dyn Stream>, PlayError>;
}

/// The shared state a source keeps between calls.
pub type Shared<T> = Arc<std::sync::Mutex<T>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_describes_its_source_and_quality() {
        let track = Track {
            title: "晴天".to_string(),
            artist: "周杰伦".to_string(),
            duration_seconds: Some(270),
            source: SourceKind::Kugou,
            quality: Some("320".to_string()),
            id: "internal".to_string(),
        };
        let text = track.describe();
        assert!(text.contains("晴天 - 周杰伦"));
        assert!(text.contains("酷狗"));
        assert!(text.contains("320 kbps"));
        assert!(!text.contains("internal"));
    }
}
