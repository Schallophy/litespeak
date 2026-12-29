//! Text metrics, using GPUI's own font data.

use gpui::{TextRun, Window, px};

pub(crate) fn desktop_font_family() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    return crate::linux_font::family();
    #[cfg(not(target_os = "linux"))]
    None
}

fn ui_font() -> gpui::Font {
    gpui::font(desktop_font_family().unwrap_or(".SystemUIFont"))
}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub width: f32,
    pub ink_height: f32,
    /// Font box centre above the baseline.
    pub ink_center_from_baseline: f32,
}

impl Metrics {
    pub fn top_for_center(self, center_from_top: f32, baseline_offset: f32) -> f32 {
        center_from_top + self.ink_center_from_baseline - baseline_offset
    }

    /// Font box relative to the text element's top edge.
    pub fn ink_top_from_line_top(self, baseline_offset: f32) -> f32 {
        baseline_offset - self.ink_center_from_baseline - self.ink_height / 2.
    }
}

pub fn measure(window: &Window, text: &str, font_size: f32) -> Option<Metrics> {
    measure_with_features(window, text, font_size, gpui::FontFeatures::default())
}

/// [`measure`], with OpenType features applied to the shaped line.
///
/// The width of tabular figures differs from the same text set proportionally,
/// so a caller that draws against the layout of such a line has to shape it the
/// same way the view does.
pub fn measure_with_features(
    window: &Window,
    text: &str,
    font_size: f32,
    features: gpui::FontFeatures,
) -> Option<Metrics> {
    let family = ui_font();
    let run = TextRun {
        len: text.len(),
        font: gpui::Font {
            features: features.clone(),
            ..family.clone()
        },
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(text.to_string().into(), px(font_size), &[run], None);
    let width: f32 = line.width().into();

    let font_id = window.text_system().resolve_font(&family);
    let font_box = window.text_system().bounding_box(font_id, px(font_size));
    let origin_y: f32 = font_box.origin.y.into();
    let height: f32 = font_box.size.height.into();
    if height <= 0. {
        return None;
    }

    Some(Metrics {
        width,
        ink_height: height,
        ink_center_from_baseline: origin_y + height / 2.,
    })
}

/// Baseline offset from the top of a GPUI text element, including the
/// extra leading introduced by the default line height.
pub fn line_baseline_offset(window: &Window, text: &str, font_size: f32) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: ui_font(),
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
    let line_height = font_size * std::f32::consts::GOLDEN_RATIO;
    (line_height - ascent - descent) / 2. + ascent
}

/// The text position for a header line centred on a given vertical point.
#[derive(Clone, Copy, Debug)]
pub struct CenteredText {
    pub top: f32,
    pub baseline: f32,
    pub metrics: Option<Metrics>,
}

/// Measure `text` and put its font box centre on `center_from_top`.
///
/// Both the main window's status line and the connect window's title use this;
/// the only difference is which vertical point they align to.
pub fn center_on(
    window: &Window,
    text: &str,
    font_size: f32,
    center_from_top: f32,
) -> CenteredText {
    let baseline = line_baseline_offset(window, text, font_size);
    let metrics = measure(window, text, font_size);
    let top = metrics
        .map(|metrics| metrics.top_for_center(center_from_top, baseline))
        .unwrap_or(center_from_top - 10.);
    CenteredText {
        top,
        baseline,
        metrics,
    }
}
