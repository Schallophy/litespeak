//! Offline artwork shared with the Android shell, indexed by signed badge UUID.

use gpui::SharedString;

include!(concat!(env!("OUT_DIR"), "/badges.rs"));

pub(crate) fn asset(path: &str) -> Option<&'static [u8]> {
    let index = BADGES.binary_search_by_key(&path, |(name, _)| *name).ok()?;
    Some(BADGES[index].1)
}

pub(crate) fn path_for(uuid: &str) -> Option<SharedString> {
    let path = format!("badges/{}", uuid.to_ascii_lowercase());
    asset(&path).map(|_| path.into())
}
