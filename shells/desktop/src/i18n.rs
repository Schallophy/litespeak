//! Text lookups. One place to add languages later; callers use functions
//! rather than hard-coded literals.

#[derive(Clone, Copy, Debug, Default)]
pub enum Language {
    #[default]
    ZhHans,
    En,
}

impl Language {
    /// `LITESPEAK_LANG=en` selects English; anything else falls back to
    /// Simplified Chinese.
    pub fn from_env() -> Self {
        match std::env::var("LITESPEAK_LANG").ok().as_deref() {
            Some("en" | "en-US" | "en_US") => Self::En,
            _ => Self::ZhHans,
        }
    }
}

pub fn not_connected(language: Language) -> &'static str {
    match language {
        Language::ZhHans => "未连接",
        Language::En => "Not connected",
    }
}
