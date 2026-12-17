//! What a capture records for the overlay besides the `InputSnapshot` that goes to the core.

/// The text style just before the caret, read from UI Automation text attributes. Every field
/// is optional: many providers expose geometry without styling, and the overlay then uses the
/// system message font and window text color.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontInfo {
    pub name: Option<String>,
    /// The size in points.
    pub points: Option<f64>,
    /// Measured text height in physical pixels when the point size omits editor zoom.
    pub screen_text_height: Option<i32>,
    /// Screen top and height of the editor's text line.
    pub reference_line: Option<(i32, i32)>,
    /// A native caret covers the text down to its bottom edge, without line spacing.
    pub align_reference_bottom: bool,
    /// The UI Automation font weight on the 1–1000 GDI scale.
    pub weight: Option<i32>,
    pub italic: bool,
    /// The foreground color as a `COLORREF` (0x00BBGGRR), as UI Automation reports it.
    pub color: Option<u32>,
}

/// Reliable geometry for wrapping at the very end of a field's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrapArea {
    pub left: i32,
    pub bottom: i32,
    pub line_height: i32,
}

/// The rest of a successful capture, kept by the host for the overlay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CaptureExtras {
    /// The top-level foreground window that holds the field (an `HWND` value).
    pub window: isize,
    pub field_id: Vec<i32>,
    pub focus_revision: u64,
    /// The right edge of the field's bounding rectangle in physical screen pixels. The overlay
    /// wraps or covers up to here.
    pub field_right: i32,
    pub font: FontInfo,
    /// `ime_logic::ImeKeys::mark` when the field was read. Tab and Esc do not act on a
    /// suggestion once a character key was typed after it.
    pub typed_mark: u64,
    /// Gmail may reveal its own inline prompt after we capture an empty line.
    pub watch_gmail_hint: bool,
    /// Outlook's web editor opens a formatting menu after a regular paste.
    pub paste_as_plain_text: bool,
    /// Visible prompt text on an empty editor line, hidden by the candidate while it is shown.
    pub inline_placeholder: Option<tsuzuki_core::Rect>,
    pub wrap_area: Option<WrapArea>,
}
