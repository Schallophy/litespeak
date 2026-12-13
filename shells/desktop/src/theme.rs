//! Shared colours and layout sizes.

pub const BG: u32 = 0x222222;
pub const SIDEBAR: u32 = 0x1B1B1B;
pub const HAIRLINE: u32 = 0x333333;
pub const TEXT: u32 = 0xE7E0D2;
pub const MUTED: u32 = 0x8F9B96;
pub const HOVER: u32 = 0x2A2A2A;
pub const SELECTED: u32 = 0x333333;
pub const INPUT: u32 = 0x1B1B1B;
/// An incoming chat bubble: a surface raised over the page.
///
/// Bubbles are read as one block at a time, so they need to sit clearly above
/// the page behind them; the input colour they used to share was almost the
/// background.
pub const BUBBLE_IN: u32 = 0x2C2C2C;
/// This client's own bubble: a step stronger than an incoming one, because it
/// is what the eye scans for when checking what it said.
pub const BUBBLE_OUT: u32 = 0x3A3A3A;
/// Corner radius of control surfaces: fields, buttons, menu rows.
///
/// Apple keeps small controls rounded rectangles rather than capsules, and the
/// current system is rounder than the six points of the Big Sur era. Eight is
/// the same step on this shell's scale.
pub const CONTROL_RADIUS: f32 = 8.;

/// Corner radius of a chat bubble.
///
/// A bubble is a standalone surface — it never touches a window or panel edge,
/// which is the case the HIG wants radii derived from the container for — so a
/// fixed radius is right, and the current message UIs round bubbles more than
/// fields.
pub const BUBBLE_RADIUS: f32 = 12.;

/// Corner radius of a floating sheet, such as the password prompt.
///
/// Community measurements put a titlebar-only window at about sixteen points
/// on the current system; a sheet inside one reads as the same family a size
/// down. Apple publishes no numbers, so this is a measured approximation, not
/// a constant to trust.
pub const SHEET_RADIUS: f32 = 16.;

/// A chat bubble selected by right-clicking or by the menu's "select all".
///
/// Tinted rather than merely lighter or darker: a selected bubble must read as
/// selected whether it is an incoming or an outgoing one.
pub const BUBBLE_SELECTED: u32 = 0x35464A;
pub const SUCCESS: u32 = 0x9CC28A;
pub const DANGER: u32 = 0xD98282;

/// The dot beside the avatar when this client is idle.
pub const STATUS_IDLE: u32 = 0x3A5A75;
/// The dot beside the avatar while this client is talking.
pub const STATUS_TALKING: u32 = 0x5F9BC4;
/// The dot beside the avatar when this client is a channel commander.
pub const STATUS_COMMANDER_IDLE: u32 = 0x8A5A2B;
/// The dot while a channel commander is talking.
pub const STATUS_COMMANDER_TALKING: u32 = 0xD98A3F;

/// The divider between the columns while the pointer is on it.
pub const DIVIDER_HOVER: u32 = 0x4A4A4A;
/// The accent the divider takes while it is being dragged.
pub const DIVIDER_ACTIVE: u32 = 0x83A39A;

pub const SIDEBAR_MIN: f32 = 170.0;
pub const SIDEBAR_MAX: f32 = 420.0;
/// The width the channel tree starts at.
pub const SIDEBAR_DEFAULT: f32 = 280.0;
pub const DIVIDER_HIT: f32 = 8.0;
pub const HEADER_HEIGHT: f32 = 52.0;
pub const SETTINGS_PAD: f32 = 24.0;
pub const SETTINGS_TITLE_H: f32 = 32.0;
pub const SETTINGS_GAP: f32 = 28.0;
pub const SETTINGS_LABEL_H: f32 = 23.0;
pub const COMBO_WIDTH: f32 = 200.0;
pub const CONTROL_HEIGHT: f32 = 32.0;

/// The narrowest a window may be, in points.
///
/// A macOS window with no floor can be dragged to a size where nothing is
/// legible, which reads as a broken app rather than a small one. AppKit's own
/// convention is a content minimum (`NSWindow.setContentMinSize`, and SwiftUI's
/// `windowResizability(.contentMinSize)`).
///
/// The floor is the channel tree's own minimum: the tree is navigation and it
/// is always on screen, so a window narrower than this would have to cut into
/// it. The column beside it is the one that gives way.
pub const WINDOW_MIN_WIDTH: f32 = SIDEBAR_MIN + 20.0;

/// The narrowest a window may be, in points.
pub const WINDOW_MIN_HEIGHT: f32 = 240.0;
