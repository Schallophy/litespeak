//! The icons the shell draws have to be embedded.
//!
//! `icon_assets!` embeds only the names it is given; the catalogue holds over
//! eighteen hundred, so the list is deliberately short. A name missing from it
//! is not an error — the asset source falls through to the default catalogue,
//! which happens to carry the common ones. That fallback is why a missing
//! entry goes unnoticed: the icon still draws, and only the binary's size and
//! the comment in `main.rs` are wrong.
//!
//! This is the check that notices. Add an icon to the shell, add it here.

use gpui::AssetSource;
use gpui_kit::assets::IconName;

/// Every icon the shell names, at the path it is loaded from.
const DRAWN: &[IconName] = &[
    IconName::ChevronDown,
    IconName::ChevronRight,
    IconName::ChevronUp,
    IconName::Mic,
    IconName::MicOff,
    IconName::Coffee,
    IconName::UserRound,
    IconName::Volume2,
    IconName::VolumeX,
    IconName::ChevronsUpDown,
    IconName::Eye,
    IconName::EyeOff,
    IconName::Settings,
    IconName::X,
];

#[test]
fn every_icon_the_shell_draws_is_embedded() {
    for icon in DRAWN {
        let path = icon.path();
        let embedded = crate::LucideIcons
            .load(&path)
            .unwrap_or_else(|error| panic!("{path}: {error}"));
        assert!(
            embedded.is_some(),
            "{path} is not in the `icon_assets!` list, so it is only on loan \
             from the default catalogue"
        );
    }
}
