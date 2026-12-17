//! Built-in group artwork extracted from the shared TeamSpeak dark icon pack.

include!(concat!(env!("OUT_DIR"), "/group_icons.rs"));

pub(crate) fn asset(path: &str) -> Option<&'static [u8]> {
    GROUP_ICONS
        .iter()
        .find_map(|(_, name, bytes)| (*name == path).then_some(*bytes))
}

pub(crate) fn path_for(icon_id: i64) -> Option<&'static str> {
    GROUP_ICONS
        .iter()
        .find_map(|(id, name, _)| (*id == icon_id).then_some(*name))
}
