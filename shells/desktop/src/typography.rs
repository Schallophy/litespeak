//! Text metrics. Layout code uses the ink centre of the actual string instead
//! of guessing per-script nudges.

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub width: f32,
    pub ink_height: f32,
    /// Ink centre above the baseline (CoreText coordinates).
    pub ink_center_from_baseline: f32,
}

impl Metrics {
    pub fn top_for_center(self, center_from_top: f32, baseline_offset: f32) -> f32 {
        center_from_top + self.ink_center_from_baseline - baseline_offset
    }

    /// Ink box relative to the text element's top edge.
    pub fn ink_top_from_line_top(self, baseline_offset: f32) -> f32 {
        baseline_offset - self.ink_center_from_baseline - self.ink_height / 2.
    }
}

#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)]
pub fn measure(text: &str, font_size: f32) -> Option<Metrics> {
    use core_foundation::attributed_string::CFMutableAttributedString;
    use core_foundation::base::{CFRange, CFTypeRef, TCFType};
    use core_foundation::string::CFString;
    use core_graphics::geometry::CGRect;
    use core_text::font::{CTFont, CTFontRef};
    use core_text::line::CTLine;
    use core_text::string_attributes::kCTFontAttributeName;
    use objc::{class, msg_send, sel, sel_impl};

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        fn CTLineGetBoundsWithOptions(line: CFTypeRef, options: u64) -> CGRect;
    }
    // kCTLineBoundsUseGlyphPathBounds
    const USE_GLYPH_PATH_BOUNDS: u64 = 1 << 3;

    unsafe {
        let ns_font: cocoa::base::id =
            msg_send![class!(NSFont), systemFontOfSize: font_size as f64];
        if ns_font.is_null() {
            return None;
        }
        let font = CTFont::wrap_under_get_rule(ns_font as CTFontRef);

        let text = CFString::new(text);
        let mut attributed = CFMutableAttributedString::new();
        attributed.replace_str(&text, CFRange::init(0, 0));
        attributed.set_attribute(
            CFRange::init(0, text.char_len()),
            kCTFontAttributeName,
            &font,
        );

        let line = CTLine::new_with_attributed_string(attributed.as_concrete_TypeRef());
        let bounds = CTLineGetBoundsWithOptions(
            line.as_concrete_TypeRef() as CFTypeRef,
            USE_GLYPH_PATH_BOUNDS,
        );
        let ascent = line.get_typographic_bounds().ascent as f32;
        if bounds.size.height < 1.0 || ascent <= 0.0 {
            return None;
        }

        Some(Metrics {
            width: bounds.size.width as f32,
            ink_height: bounds.size.height as f32,
            ink_center_from_baseline: (bounds.origin.y + bounds.size.height / 2.0) as f32,
        })
    }
}

#[cfg(not(target_os = "macos"))]
pub fn measure(_text: &str, _font_size: f32) -> Option<Metrics> {
    None
}

/// Baseline offset from the top of a GPUI text element, including the
/// extra leading introduced by the default line height.
pub fn line_baseline_offset(window: &gpui::Window, text: &str, font_size: f32) -> f32 {
    use gpui::{TextRun, px};

    let run = TextRun {
        len: text.len(),
        font: gpui::font(".SystemUIFont"),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(text.to_string().into(), px(font_size), &[run], None);
    let ascent: f32 = line.ascent.into();
    let descent: f32 = line.descent.into();
    // TextStyle::default uses the golden ratio for line height.
    let line_height = font_size * 1.618034;
    (line_height - ascent - descent) / 2. + ascent
}
