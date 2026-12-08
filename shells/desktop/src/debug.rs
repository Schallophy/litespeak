//! Environment-gated developer overlays.

pub fn show_drag_region() -> bool {
    matches!(
        std::env::var("LITESPEAK_DEBUG_DRAG_REGION").ok().as_deref(),
        Some("1" | "true" | "on")
    )
}

pub fn show_alignment_debug() -> bool {
    matches!(
        std::env::var("LITESPEAK_DEBUG_ALIGNMENT").ok().as_deref(),
        Some("1" | "true" | "on")
    )
}
