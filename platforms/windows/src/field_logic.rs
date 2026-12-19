//! The decisions behind reading the focused input field, kept free of Win32 and UI Automation
//! types so that they build and are tested on every platform. `field.rs` feeds them from UI
//! Automation on Windows.
//!
//! This is a port of `Get-InputSnapshot` and `Get-InlineAnchorBounds` in
//! `windows/Tsuzuki.Windows.ps1`. The reason names are the same as there, so that diagnostics
//! from both shells can be compared.

use std::fmt;
use tsuzuki_core::status::HeldBack;
use tsuzuki_core::Rect;

/// The longest text before the caret, in UTF-16 code units.
pub const BEFORE_LIMIT: usize = 4000;
/// The longest text after the caret, in UTF-16 code units.
pub const AFTER_LIMIT: usize = 2000;
/// How much text after the caret is read: one more than kept, to tell a cut-off line.
pub const AFTER_READ_LIMIT: usize = AFTER_LIMIT + 1;
/// The longest text before the caret that is read. UI Automation moves by characters, which can
/// be longer than one code unit, so twice the limit is read and longer text is refused.
pub const BEFORE_READ_LIMIT: usize = 2 * BEFORE_LIMIT;
/// How far the native caret may lie outside the field's rectangle and still be trusted.
pub const NATIVE_CARET_SLACK: i32 = 2;
/// A Win32 caret shorter than this, in physical pixels, tells where the insertion point is but
/// not how tall the line is. Qt (as in LINE) keeps a 2 x 2 caret there for input methods.
pub const MIN_NATIVE_CARET_HEIGHT: i32 = 8;
/// The line height at 96 DPI that is assumed where only such a caret is reported, as in an empty
/// Qt editor.
const ASSUMED_LINE_HEIGHT: i32 = 20;
/// How many ancestors are searched for the Edit control that holds a focused child.
pub const ANCESTOR_DEPTH: usize = 8;

/// The last step that `capture` reached. A capture that stops returns the step it stopped at;
/// one that succeeds ends with [`Reason::Ready`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    NoForegroundWindow,
    OwnOrUnknownWindow,
    NoFocusedElement,
    PasswordOrDisabled,
    ReadOnlyValue,
    NoTextPattern,
    NoSingleCaret,
    NoWritableCaret,
    NoBoundedPrefix,
    CaretBeforeEditor,
    CaretAfterEditor,
    NoInlineSpace,
    EditorSuggestion,
    PrefixTooLong,
    NoEditorGeometry,
    ForegroundChanged,
    Ready,
    EmptyField,
    /// An IME composition is in progress in the field (see `ime_logic`). Not in the old shell.
    ImeComposition,
    /// The UI Automation thread was still busy with an earlier capture. Not in the old shell,
    /// which read UI Automation on its UI thread and could only stall.
    Busy,
    /// The UI Automation thread did not answer in time. Not in the old shell.
    TimedOut,
    /// UI Automation could not be started. Not in the old shell.
    Unavailable,
    /// PowerPoint's object model, which stands in for `TextPattern` there, could not be read
    /// (see [`is_slide_editor`]). Not in the old shell.
    NoObjectModel,
    /// The foreground window is a private browsing window, whose text must not be read or sent
    /// (see [`is_private_browsing_title`]).
    PrivateBrowsing,
    BrowserAddressBar,
    /// The foreground window belongs to a password manager, which shows credentials in ordinary
    /// fields (see [`is_password_manager_exe`]).
    PasswordManager,
    /// The foreground window belongs to a terminal, a remote desktop or a virtual machine, whose
    /// input is commands or another computer's screen rather than prose (see
    /// [`is_excluded_app_exe`]).
    ExcludedApp,
    /// An app runs in exclusive Direct3D full screen, as most games do, where no suggestion can be
    /// shown (see [`is_exclusive_full_screen`]).
    FullScreen,
    /// A browser shows a finance, account or government site in its address bar (see
    /// [`tsuzuki_core::sites`]).
    SensitiveSite,
}

impl Reason {
    pub fn name(self) -> &'static str {
        match self {
            Self::NoForegroundWindow => "no-foreground-window",
            Self::OwnOrUnknownWindow => "own-or-unknown-window",
            Self::NoFocusedElement => "no-focused-element",
            Self::PasswordOrDisabled => "password-or-disabled",
            Self::ReadOnlyValue => "read-only-value",
            Self::NoTextPattern => "no-text-pattern",
            Self::NoSingleCaret => "no-single-caret",
            Self::NoWritableCaret => "no-writable-caret",
            Self::NoBoundedPrefix => "no-bounded-prefix",
            Self::CaretBeforeEditor => "caret-before-editor",
            Self::CaretAfterEditor => "caret-after-editor",
            Self::NoInlineSpace => "no-inline-space",
            Self::EditorSuggestion => "editor-suggestion",
            Self::PrefixTooLong => "prefix-too-long",
            Self::NoEditorGeometry => "no-editor-geometry",
            Self::ForegroundChanged => "foreground-changed",
            Self::Ready => "ready",
            Self::EmptyField => "empty-field",
            Self::ImeComposition => "ime-composition",
            Self::Busy => "uia-busy",
            Self::TimedOut => "uia-timeout",
            Self::Unavailable => "uia-unavailable",
            Self::NoObjectModel => "no-object-model",
            Self::PrivateBrowsing => "private-browsing",
            Self::BrowserAddressBar => "browser-address-bar",
            Self::PasswordManager => "password-manager",
            Self::ExcludedApp => "excluded-app",
            Self::FullScreen => "fullscreen",
            Self::SensitiveSite => "sensitive-site",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// What one capture found, as printed by `--diagnose-input`: the control type and the reason.
/// It never holds text from the field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// The programmatic name of the control type, such as `ControlType.Edit`, or `-` before an
    /// element was found.
    pub control: String,
    pub reason: Reason,
    /// The HRESULT of the call that failed, when a UI Automation call failed.
    pub error: Option<i32>,
    /// More about the reason, such as how an IME composition was detected
    /// (`ime_logic::Evidence::name`).
    pub detail: Option<&'static str>,
}

impl Status {
    pub fn new(reason: Reason) -> Self {
        Self {
            control: "-".into(),
            reason,
            error: None,
            detail: None,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.control, self.reason)?;
        if let Some(detail) = self.detail {
            write!(formatter, "/{detail}")?;
        }
        if let Some(code) = self.error {
            // The same form as the old shell: `no-text-pattern/error-80070005`.
            write!(formatter, "/error-{:08X}", code as u32)?;
        }
        Ok(())
    }
}

/// The programmatic name that .NET gives a UI Automation control type id.
pub fn control_type_name(id: i32) -> String {
    const NAMES: [&str; 41] = [
        "Button",
        "Calendar",
        "CheckBox",
        "ComboBox",
        "Edit",
        "Hyperlink",
        "Image",
        "ListItem",
        "List",
        "Menu",
        "MenuBar",
        "MenuItem",
        "ProgressBar",
        "RadioButton",
        "ScrollBar",
        "Slider",
        "Spinner",
        "StatusBar",
        "Tab",
        "TabItem",
        "Text",
        "ToolBar",
        "ToolTip",
        "Tree",
        "TreeItem",
        "Custom",
        "Group",
        "Thumb",
        "DataGrid",
        "DataItem",
        "Document",
        "SplitButton",
        "Window",
        "Pane",
        "Header",
        "HeaderItem",
        "Table",
        "TitleBar",
        "Separator",
        "SemanticZoom",
        "AppBar",
    ];
    let name = usize::try_from(i64::from(id) - i64::from(CONTROL_TYPE_BUTTON))
        .ok()
        .and_then(|index| NAMES.get(index));
    match name {
        Some(name) => format!("ControlType.{name}"),
        None => format!("ControlType.{id}"),
    }
}

/// `UIA_ButtonControlTypeId`, the first control type id.
const CONTROL_TYPE_BUTTON: i32 = 50000;
pub const CONTROL_TYPE_EDIT: i32 = 50004;
pub const CONTROL_TYPE_DOCUMENT: i32 = 50030;
pub const CONTROL_TYPE_WINDOW: i32 = 50032;

/// Whether the ancestor walk stops at this control type without finding an Edit control.
pub fn ends_ancestor_walk(control_type: i32) -> bool {
    control_type == CONTROL_TYPE_DOCUMENT || control_type == CONTROL_TYPE_WINDOW
}

/// Whether a window of this process is never captured: its owner is unknown (0) or it is the
/// excluded process, normally Tsuzuki itself. Tests pass None to read their own windows.
pub fn is_excluded_process(owner: u32, excluded: Option<u32>) -> bool {
    owner == 0 || Some(owner) == excluded
}

/// Executable names (without `.exe`, lowercase) of desktop password managers. Their windows show
/// credentials in ordinary fields, so nothing is read from them or sent while one is in front.
const PASSWORD_MANAGER_EXES: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "dashlane",
    "nordpass",
    "enpass",
    "roboform",
    "protonpass",
    "proton pass",
    "keeper",
    "lastpass",
    "logmeonce",
    "zohovault",
];

/// Terminals, IDEs and code editors with their own completion, remote desktop clients, virtual
/// machine windows and the Windows credential prompt, by lower-case file name without `.exe`. A
/// classic console window reports the shell that owns it, so the shells are listed too. The
/// credential prompt's password box is refused as a password field already, but its user name box
/// is not.
const EXCLUDED_APP_EXES: &[&str] = &[
    "windowsterminal",
    "openconsole",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "wezterm-gui",
    "alacritty",
    "mintty",
    // IDEs and code editors: VS Code, Cursor, Windsurf, Zed, Visual Studio, JetBrains IDEs,
    // Android Studio and Sublime Text.
    "code",
    "code - insiders",
    "cursor",
    "windsurf",
    "zed",
    "devenv",
    "idea64",
    "pycharm64",
    "webstorm64",
    "clion64",
    "rider64",
    "goland64",
    "rustrover64",
    "phpstorm64",
    "rubymine64",
    "datagrip64",
    "studio64",
    "sublime_text",
    "mstsc",
    "msrdc",
    "vmconnect",
    "virtualboxvm",
    "vmware",
    "vmplayer",
    "credentialuibroker",
];

/// The lower-case file name of an executable path, without `.exe`.
fn exe_stem(path: &str) -> String {
    let file = path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    file.strip_suffix(".exe").map(str::to_owned).unwrap_or(file)
}

/// Whether an executable path or file name belongs to a desktop password manager. Browser
/// extensions run inside the browser's process and cannot be told apart this way.
pub fn is_password_manager_exe(path: &str) -> bool {
    PASSWORD_MANAGER_EXES.contains(&exe_stem(path).as_str())
}

/// Windows shell UI is for finding and opening things, not composing text. Older Windows
/// versions use SearchApp or SearchUI in place of SearchHost.
const WINDOWS_SHELL_EXES: &[&str] = &[
    "explorer",
    "startmenuexperiencehost",
    "systemsettings",
    "searchhost",
    "searchapp",
    "searchui",
];

/// Whether an executable path or file name belongs to an excluded app or Windows shell surface.
pub fn is_excluded_app_exe(path: &str) -> bool {
    let stem = exe_stem(path);
    EXCLUDED_APP_EXES.contains(&stem.as_str()) || WINDOWS_SHELL_EXES.contains(&stem.as_str())
}

/// `QUNS_RUNNING_D3D_FULL_SCREEN`, the value of `SHQueryUserNotificationState` while an app runs
/// in exclusive Direct3D full screen.
const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;

/// Web browsers whose address bar is read to tell sensitive sites, by lower-case file name
/// without `.exe`: Firefox, and browsers built on Chromium.
const BROWSER_EXES: &[&str] = &["chrome", "msedge", "brave", "vivaldi", "opera", "firefox"];

/// Whether an executable path or file name is a web browser in [`BROWSER_EXES`].
pub fn is_browser_exe(path: &str) -> bool {
    BROWSER_EXES.contains(&exe_stem(path).as_str())
}

/// Whether a browser executable is Firefox, whose address bar is found by another id.
pub fn is_firefox_exe(path: &str) -> bool {
    exe_stem(path) == "firefox"
}

/// The privacy reason the tray names when `reason` stops reading a window: a password manager or
/// a private browser window. Other reasons, like a terminal, only mean that there is no field.
pub fn held_back(reason: Reason) -> Option<HeldBack> {
    match reason {
        Reason::PasswordManager => Some(HeldBack::PasswordManager),
        Reason::PrivateBrowsing => Some(HeldBack::PrivateWindow),
        Reason::SensitiveSite => Some(HeldBack::SensitiveSite),
        _ => None,
    }
}

/// Whether a `SHQueryUserNotificationState` value means an app runs in exclusive Direct3D full
/// screen. Other full-screen states, such as a borderless browser or a slide show, are left to the
/// field checks, since those apps can still be typed in.
pub fn is_exclusive_full_screen(state: i32) -> bool {
    state == QUNS_RUNNING_D3D_FULL_SCREEN
}

/// Whether a window title marks a private browsing window. Edge puts `[InPrivate]` in the title
/// of every InPrivate window (`probe - [InPrivate] - Microsoft Edge`). Chrome's incognito
/// windows have no such mark in the title.
pub fn is_private_browsing_title(title: &str) -> bool {
    title.contains("[InPrivate]")
}

/// Whether a Chromium window is private (Chrome's incognito), from its Win32 title and the UI
/// Automation name of its `BrowserRootView`. Chrome appends the mode to the second, in the
/// user's language, in parentheses (`probe - Google Chrome (Incognito)`), and not to the first.
/// Comparing the two needs no word list.
pub fn is_private_chromium_name(title: &str, root_name: &str) -> bool {
    let title = title.trim();
    if title.is_empty() {
        return false;
    }
    root_name
        .trim()
        .strip_prefix(title)
        .is_some_and(|rest| rest.trim_start().starts_with(['(', '\u{ff08}']))
}

/// Whether the caret is writable, from the `IsReadOnly` text attribute of the caret range and
/// whether the element has a `ValuePattern` (which was already checked to be writable).
/// `attribute` is `Err` when reading it failed and `Ok(None)` when it was not a bool (not
/// supported or mixed).
pub fn caret_writable(attribute: Result<Option<bool>, ()>, has_value: bool) -> bool {
    match attribute {
        Ok(Some(read_only)) => !read_only || has_value,
        Ok(None) | Err(()) => has_value,
    }
}

/// A rectangle from UI Automation in physical screen pixels, as left, top, width, and height.
/// "Empty" (.NET `Rect.Empty`) is represented by None around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    pub fn right(self) -> f64 {
        self.left + self.width
    }

    pub fn bottom(self) -> f64 {
        self.top + self.height
    }

    pub fn from_int(rect: IntRect) -> Self {
        Self {
            left: f64::from(rect.left),
            top: f64::from(rect.top),
            width: f64::from(rect.right) - f64::from(rect.left),
            height: f64::from(rect.bottom) - f64::from(rect.top),
        }
    }
}

impl fmt::Display for RectF {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{},{},{},{}",
            self.left, self.top, self.width, self.height
        )
    }
}

/// An integer rectangle as left, top, right, and bottom, like Win32 `RECT`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IntRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IntRect {
    /// .NET's `Rect.Empty` for an element without a rectangle comes back from COM as a zero
    /// `RECT`; a rectangle without area cannot hold a caret either.
    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

impl fmt::Display for IntRect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{},{},{},{}",
            self.left,
            self.top,
            self.right - self.left,
            self.bottom - self.top
        )
    }
}

/// The rectangles that `ITextRange::GetBoundingRectangles` returns as a flat list of doubles:
/// left, top, width, and height for each line. A trailing partial group is ignored.
pub fn rects_from_doubles(values: &[f64]) -> Vec<RectF> {
    let (groups, _) = values.as_chunks::<4>();
    groups
        .iter()
        .map(|&[left, top, width, height]| RectF {
            left,
            top,
            width,
            height,
        })
        .collect()
}

/// Port of `Get-InlineAnchorBounds`: which rectangle the suggestion is drawn after.
///
/// Without a usable caret rectangle the previous character's rectangle is used. For left-to-right
/// text, some providers report the caret left of the character just typed (for example at the
/// start of an IME composition or one character behind); when the caret lies on the same line
/// but its right edge is left of the previous character's right edge, the previous character is
/// used so that the suggestion never covers what was typed.
pub fn inline_anchor_bounds(
    caret: Option<RectF>,
    previous: Option<RectF>,
    use_right_edge: bool,
) -> Option<RectF> {
    let Some(caret) = caret.filter(|caret| caret.height > 0.0) else {
        return previous;
    };
    if let Some(previous) = previous {
        if use_right_edge
            && previous.width > 0.0
            && caret.top < previous.bottom()
            && caret.bottom() > previous.top
            && caret.right() < previous.right()
        {
            return Some(previous);
        }
    }
    Some(caret)
}

/// Whether the caret that `GetGUIThreadInfo` reports can replace the UI Automation geometry: it
/// has a height and lies inside the field's rectangle with [`NATIVE_CARET_SLACK`]. Win32 carets
/// are exact where they exist, while UI Automation rectangles of a degenerate range are often
/// missing or a line off; the field check rejects a caret of another control in the same window.
pub fn native_caret_inside(native: IntRect, field: IntRect) -> bool {
    native.bottom > native.top
        && native.left >= field.left - NATIVE_CARET_SLACK
        && native.right <= field.right + NATIVE_CARET_SLACK
        && native.top >= field.top - NATIVE_CARET_SLACK
        && native.bottom <= field.bottom + NATIVE_CARET_SLACK
}

/// Accepts a Chromium line break's element bounds as a caret on a separate line.
pub fn empty_line_caret(bounds: RectF, previous: Option<RectF>, field: IntRect) -> Option<RectF> {
    if bounds.width > LINE_BREAK_WIDTH {
        return None;
    }
    checked_line_bounds(bounds, previous, field)
}

fn checked_line_bounds(bounds: RectF, previous: Option<RectF>, field: IntRect) -> Option<RectF> {
    if previous.is_some_and(|previous| previous.height > 0.0 && bounds.top < previous.bottom()) {
        return None;
    }
    let rect = caret_rect(bounds)?;
    let inside = native_caret_inside(
        IntRect {
            left: rect.x,
            top: rect.y,
            right: rect.x.saturating_add(rect.width),
            bottom: rect.y.saturating_add(rect.height),
        },
        field,
    );
    inside.then_some(bounds)
}

/// A caret at the right edge of a text element's bounds, for a caret at the end of its text.
pub fn text_end_caret(bounds: RectF, field: IntRect) -> Option<RectF> {
    if bounds.width <= 0.0 {
        return None;
    }
    checked_line_bounds(
        RectF {
            left: bounds.right(),
            width: 0.0,
            ..bounds
        },
        None,
        field,
    )
}

/// A separate paragraph whose range contains only a line break can expose its whole box
/// instead of a caret rectangle. Use the leading edge if the box fits below the preceding text.
pub fn empty_paragraph_caret(bounds: RectF, previous: RectF, field: IntRect) -> Option<RectF> {
    if bounds.width <= LINE_BREAK_WIDTH || previous.height <= 0.0 {
        return None;
    }
    checked_line_bounds(bounds, Some(previous), field).map(|bounds| RectF {
        width: 0.0,
        ..bounds
    })
}

/// Estimates a final blank line position from the preceding visible text rectangles.
/// The caller must verify the trailing line breaks.
pub fn trailing_blank_line_caret(lines: &[RectF], breaks: usize, field: IntRect) -> Option<RectF> {
    let mut visible = lines
        .iter()
        .rev()
        .filter(|line| line.height > 0.0 && line.width > LINE_BREAK_WIDTH);
    let last = *visible.next()?;
    let pitch = if let Some(above) = visible.find(|line| line.bottom() <= last.top) {
        last.top - above.top
    } else {
        // On the first line, the top inset gives the space on either side of the glyphs.
        last.height + 2.0 * (last.top - f64::from(field.top))
    };
    if !(last.height..=last.height * 1.5).contains(&pitch) || last.left < f64::from(field.left) {
        return None;
    }
    empty_line_caret(
        RectF {
            left: f64::from(field.left),
            top: last.top + pitch * breaks as f64,
            width: 0.0,
            height: last.height,
        },
        Some(last),
        field,
    )
}

/// The anchor rectangle: [`inline_anchor_bounds`], replaced by the native caret when
/// [`native_caret_inside`] trusts it. A trusted caret shorter than
/// [`MIN_NATIVE_CARET_HEIGHT`] replaces it only where the text has no geometry, and is then
/// given `assumed_line_height`.
pub fn choose_anchor(
    caret: Option<RectF>,
    previous: Option<RectF>,
    use_right_edge: bool,
    native: Option<IntRect>,
    field: IntRect,
    assumed_line_height: i32,
) -> Option<RectF> {
    let inline = inline_anchor_bounds(caret, previous, use_right_edge);
    let Some(native) = native.filter(|native| native_caret_inside(*native, field)) else {
        return inline;
    };
    let bounds = RectF::from_int(native);
    if bounds.height >= f64::from(MIN_NATIVE_CARET_HEIGHT) {
        return Some(bounds);
    }
    // Too short to be a line: the text's own geometry is used where there is any.
    inline.filter(|inline| inline.height > 0.0).or(Some(RectF {
        height: f64::from(assumed_line_height),
        ..bounds
    }))
}

/// Some providers include paragraph spacing in the character rectangle. Use the native
/// caret's bottom only when it is a full-height caret at the end of that same character
/// and the taller character rectangle contains it vertically.
pub fn padded_text_line(
    native: IntRect,
    previous: Rect,
    insertion: Rect,
    field: IntRect,
    use_right_edge: bool,
) -> Option<(i32, i32)> {
    let height = native.bottom.saturating_sub(native.top);
    let slack = NATIVE_CARET_SLACK as u32;
    if !use_right_edge
        || height < MIN_NATIVE_CARET_HEIGHT
        || !native_caret_inside(native, field)
        || native.left.abs_diff(insertion.x) > slack
        || native
            .left
            .abs_diff(previous.x.saturating_add(previous.width))
            > slack
        || native.top < previous.y
        || native.bottom > previous.y.saturating_add(previous.height)
        || previous.height.saturating_sub(height) < NATIVE_CARET_SLACK
    {
        return None;
    }
    Some((native.top, height))
}

/// The line height in physical pixels assumed for an editor that appears at `dpi`.
pub fn assumed_line_height(dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi.min(960) };
    (ASSUMED_LINE_HEIGHT * dpi as i32 + 48) / 96
}

/// The caret rectangle for `InputSnapshot::caret`: the overlay is drawn at
/// `(x + width, y)` with line height `height`, which matches the old shell's
/// `Point(Ceiling(bounds.Right), [int] bounds.Top)` and `LineHeight = [int] bounds.Height`.
/// None when the rectangle has no height or is not finite.
pub fn caret_rect(bounds: RectF) -> Option<Rect> {
    let values = [bounds.left, bounds.top, bounds.width, bounds.height];
    if bounds.height <= 0.0 || values.iter().any(|value| !value.is_finite()) {
        return None;
    }
    // PowerShell's [int] rounds half to even.
    let to_int = |value: f64| {
        value
            .round_ties_even()
            .clamp(i32::MIN.into(), i32::MAX.into()) as i32
    };
    let right = bounds
        .right()
        .ceil()
        .clamp(i32::MIN.into(), i32::MAX.into()) as i32;
    let x = to_int(bounds.left).min(right);
    let height = to_int(bounds.height);
    if height <= 0 {
        return None;
    }
    Some(Rect {
        x,
        y: to_int(bounds.top),
        width: right.saturating_sub(x),
        height,
    })
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xD800..0xDC00).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xDC00..0xE000).contains(&unit)
}

/// The last `limit` code units of the text before the caret. When the cut would leave the low
/// half of a surrogate pair at the start, that half is dropped too. A low half at the start of
/// shorter text is also dropped: UI Automation moved the range there by "characters", and some
/// providers count code units, splitting the pair themselves.
pub fn cut_before(units: &[u16], limit: usize) -> &[u16] {
    let mut offset = units.len().saturating_sub(limit);
    if units.get(offset).copied().is_some_and(is_low_surrogate) {
        offset += 1;
    }
    &units[offset..]
}

/// The first `limit` code units of the text after the caret. When the cut would leave the high
/// half of a surrogate pair at the end, that half is dropped too, also when the provider's own
/// read limit split the pair.
pub fn cut_after(units: &[u16], limit: usize) -> &[u16] {
    let mut count = units.len().min(limit);
    if count > 0 && is_high_surrogate(units[count - 1]) {
        count -= 1;
    }
    &units[..count]
}

/// The core's rule, shared so that the two cannot drift: the rest of the caret's line, in text read
/// with `read_limit`, is shorter than the limit and only whitespace. A suggestion can be drawn
/// there without covering text.
pub use tsuzuki_core::inline_space;

/// The rest of the document after Loop's prompt on an otherwise empty line.
pub fn loop_placeholder_tail(text: &str) -> Option<&str> {
    let end = text.find(['\r', '\n']).unwrap_or(text.len());
    let (line, tail) = text.split_at(end);
    let line = line.trim_matches(['\u{200b}', '\u{feff}', ' ']);
    matches!(
        line,
        "入力を開始してください..." | "Start typing..." | "Start typing…"
    )
    .then_some(tail)
}

/// Whether the text before the caret ends a line, so that the previous character is on another
/// line and its rectangle says nothing about the caret.
pub fn ends_with_line_break(before: &str) -> bool {
    before.ends_with(['\r', '\n'])
}

/// Whether the previous character is written right to left: the old shell's
/// `[֐-ࣿיִ-﻿]` (Hebrew, Arabic, Syriac, Thaana, N'Ko, Samaritan, Mandaic, and
/// their presentation forms).
pub fn is_right_to_left(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{0590}'..='\u{08ff}' | '\u{fb1d}'..='\u{feff}'))
}

/// The UI Automation `FrameworkId` of Chromium, which Chrome, Edge, and Electron apps share.
pub const CHROMIUM_FRAMEWORK: &str = "Chrome";

/// A rectangle at most this wide holds no visible text: Chromium gives a line break one pixel.
const LINE_BREAK_WIDTH: f64 = 1.0;

/// Puts back the line break that Chromium leaves out before a caret on an empty line of a rich
/// editor, so that the model does not continue the line above.
///
/// There the break that ends the previous line is reported after the caret. On the last line it
/// is the only text after the caret and is moved before it. With more text below, it stays after
/// the caret, which is also the end of the empty line, and one more is added before the caret
/// unless one is already there.
///
/// `lines` are the rectangles of the whole document. Nothing changes unless the caret's line
/// shows no text and has a line above it.
pub fn restore_line_break(
    before: &mut String,
    after: &mut String,
    caret: Option<RectF>,
    lines: &[RectF],
) {
    let Some(caret) = caret.filter(|caret| caret.height > 0.0) else {
        return;
    };
    if !after.starts_with(['\r', '\n']) {
        return;
    }
    let (mut above, mut below) = (false, false);
    for line in lines.iter().filter(|line| line.height > 0.0) {
        // Positive when the line is below the caret's, measured between their centers.
        let offset = (line.top + line.height / 2.0) - (caret.top + caret.height / 2.0);
        if offset >= caret.height / 2.0 {
            below = true;
        } else if offset <= -caret.height / 2.0 {
            above = true;
        } else if line.width > LINE_BREAK_WIDTH {
            return;
        }
    }
    if !above {
        return;
    }
    if !below && matches!(after.as_str(), "\n" | "\r" | "\r\n") {
        before.push('\n');
        after.clear();
    } else if !ends_with_line_break(before) {
        before.push('\n');
    }
}

/// Detects a Chromium placeholder exposed as text so the field can be skipped. Chromium exposes a placeholder drawn by CSS as text before the
/// caret. The document has a single text line inside the field. The caret may have no rectangle,
/// or sit at the start of that line with a separate zero-width or one-pixel document rectangle.
/// The placeholder's last character either has no rectangle
/// (as in ChatGPT) or, if it has one, is `previous_apart`: the editor itself encloses it while
/// an element inside the editor encloses the caret (as in Gemini).
///
/// Typed text that is scrolled out of view has no document rectangle, and right-to-left text is
/// left alone because the suggestion would start at the wrong edge.
pub fn is_placeholder(
    before: &str,
    after: &str,
    caret: Option<RectF>,
    previous: Option<RectF>,
    previous_apart: bool,
    lines: &[RectF],
    field: IntRect,
) -> bool {
    let visible = |rect: Option<RectF>| rect.is_some_and(|rect| rect.height > 0.0);
    if before.is_empty()
        || before.contains(['\r', '\n'])
        || !after.chars().all(char::is_whitespace)
        || is_right_to_left(before)
        || (visible(previous) && !previous_apart)
    {
        return false;
    }
    let mut text_lines = lines
        .iter()
        .filter(|line| line.height > 0.0 && line.width > LINE_BREAK_WIDTH);
    let (Some(line), None) = (text_lines.next(), text_lines.next()) else {
        return false;
    };
    let at_line_start = |rect: RectF| {
        rect.width <= LINE_BREAK_WIDTH
            && (rect.left - line.left).abs() <= 1.0
            && (rect.top - line.top).abs() <= 1.0
            && (rect.bottom() - line.bottom()).abs() <= 1.0
    };
    if caret
        .filter(|rect| visible(Some(*rect)))
        .is_some_and(|rect| !at_line_start(rect))
        || lines.iter().any(|rect| {
            rect.height > 0.0 && rect.width <= LINE_BREAK_WIDTH && !at_line_start(*rect)
        })
    {
        return false;
    }
    let bounds = RectF::from_int(field);
    line.left >= bounds.left
        && line.left < bounds.right()
        && line.top >= bounds.top
        && line.bottom() <= bounds.bottom()
}

/// `WM_GETDLGCODE`'s `DLGC_HASSETSEL`: the control understands `EM_SETSEL` and `EM_GETSEL`.
pub const DLGC_HASSETSEL: usize = 0x0008;
/// Edit control styles from `GWL_STYLE`.
pub const ES_PASSWORD: u32 = 0x0020;
pub const ES_READONLY: u32 = 0x0800;
/// The longest text read from an edit control with `WM_GETTEXT`, in UTF-16 code units. A caret
/// further in is not read: the copy grows with the text before the caret.
pub const EDIT_TEXT_LIMIT: usize = 1 << 20;

/// Whether a window that UI Automation reports as an Edit control without `TextPattern` can be
/// read with the edit control messages (`WM_GETTEXT`, `EM_GETSEL`) instead.
///
/// This happens when a framework superclasses the system `EDIT` class and answers `WM_GETOBJECT`
/// with its own `IAccessible`, as Windows Forms does: UI Automation then wraps that MSAA object,
/// which has `ValuePattern` but no `TextPattern`, instead of its own `EDIT` proxy. The window
/// still is an edit control, which it says through `WM_GETDLGCODE` (`DLGC_HASSETSEL`), whatever
/// its class is called. Rich edit controls are left out: their `WM_GETTEXT` text and `EM_GETSEL`
/// positions count line breaks differently. ANSI windows are left out too, because their
/// positions count bytes of the code page.
pub fn reads_as_edit_control(dialog_code: usize, class_name: &str, unicode_window: bool) -> bool {
    unicode_window
        && dialog_code & DLGC_HASSETSEL != 0
        && !class_name.to_ascii_lowercase().contains("richedit")
}

/// The reason an edit control read through messages is refused for its style or password
/// character, or None when it can take a suggestion.
pub fn edit_style_refusal(style: u32, password_char: usize) -> Option<Reason> {
    if style & ES_PASSWORD != 0 || password_char != 0 {
        Some(Reason::PasswordOrDisabled)
    } else if style & ES_READONLY != 0 {
        Some(Reason::ReadOnlyValue)
    } else {
        None
    }
}

/// How many code units of an edit control holding `length` units are read for a caret at
/// `caret`: everything before the caret and [`AFTER_READ_LIMIT`] after it. None when the caret
/// lies past [`EDIT_TEXT_LIMIT`].
pub fn edit_read_length(caret: usize, length: usize) -> Option<usize> {
    (caret <= EDIT_TEXT_LIMIT).then(|| length.min(caret.saturating_add(AFTER_READ_LIMIT)))
}

/// The text around the caret of an edit control read through messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditText {
    pub before: String,
    pub after: String,
    /// The character before the caret is written right to left.
    pub right_to_left: bool,
}

/// Splits the start of an edit control's text (`text`, read with [`edit_read_length`]) at its
/// selection `start..end`, with the same rules and limits as the UI Automation path: a selection
/// is refused, the rest of the line must be blank, and the cut never splits a surrogate pair.
pub fn split_edit_text(text: &[u16], start: usize, end: usize) -> Result<EditText, Reason> {
    if start != end {
        return Err(Reason::NoSingleCaret);
    }
    let caret = start;
    if caret > text.len() {
        return Err(Reason::CaretAfterEditor);
    }
    let following = &text[caret..text.len().min(caret.saturating_add(AFTER_READ_LIMIT))];
    if !inline_space(&String::from_utf16_lossy(following), AFTER_READ_LIMIT) {
        return Err(Reason::NoInlineSpace);
    }
    let before = String::from_utf16_lossy(cut_before(&text[..caret], BEFORE_LIMIT));
    let after = String::from_utf16_lossy(cut_after(following, AFTER_LIMIT));
    let right_to_left = !ends_with_line_break(&before)
        && before
            .chars()
            .last()
            .is_some_and(|last| is_right_to_left(last.encode_utf8(&mut [0; 4])));
    Ok(EditText {
        before,
        after,
        right_to_left,
    })
}

/// Whether the focused window is where PowerPoint edits text on a slide or in the notes. UI
/// Automation shows it as a pane without `TextPattern` or children, so the text is read from
/// PowerPoint's object model, and the caret rectangle from the Win32 caret. `field_class` is the
/// class of the focused element's window and `window_class` that of the foreground window.
pub fn is_slide_editor(field_class: &str, window_class: &str) -> bool {
    field_class.eq_ignore_ascii_case("mdiClass")
        && window_class.eq_ignore_ascii_case("PPTFrameClass")
}

/// Splits the text of the PowerPoint text frame being edited (`text`) at its selection, as the
/// object model reports it: `start` counts UTF-16 code units from 1, and `length` is 0 for a
/// caret. A paragraph ends with a carriage return and a line inside a paragraph with a vertical
/// tab; both become line feeds. The rules and limits are those of [`split_edit_text`].
pub fn split_slide_text(text: &[u16], start: i32, length: i32) -> Result<EditText, Reason> {
    if length != 0 {
        return Err(Reason::NoSingleCaret);
    }
    // An empty frame has no first character to count from.
    let start = if text.is_empty() && start == 0 {
        1
    } else {
        start
    };
    if start < 1 {
        return Err(Reason::CaretBeforeEditor);
    }
    let caret = (start - 1) as usize;
    let text: Vec<u16> = text
        .iter()
        .map(|&unit| match unit {
            0x000B | 0x000D => 0x000A,
            unit => unit,
        })
        .collect();
    split_edit_text(&text, caret, caret)
}

/// What one capture reports for logging, sampled by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The foreground window when the capture started.
    pub window: isize,
    /// The tick of the last input event when the capture started.
    pub input_tick: u32,
    pub status: Status,
    /// The rectangles that decided the caret, for `--trace-native`. Numbers only.
    pub geometry: Option<String>,
}

/// The lines to print for one capture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    /// The status, when it changed since the last capture (`--diagnose-input` and
    /// `--log-to-console`).
    pub status: Option<String>,
    /// `--trace-native` lines.
    pub trace: Vec<String>,
}

/// Remembers what was printed, so that repeated captures with the same result stay quiet, as in
/// the old shell.
#[derive(Debug, Default)]
pub struct Diagnostics {
    last_status: String,
    trace_window: isize,
    trace_tick: u32,
    trace_reason: String,
}

impl Diagnostics {
    pub fn observe(&mut self, report: &Report, status: bool, trace: bool) -> Lines {
        let mut lines = Lines::default();
        if trace {
            // A new snapshot is traced when the window or the input changed since the last one.
            let begin = self.trace_window != report.window || self.trace_tick != report.input_tick;
            if begin {
                self.trace_window = report.window;
                self.trace_tick = report.input_tick;
                lines.trace.push("native input snapshot begin".into());
                if let Some(geometry) = &report.geometry {
                    lines.trace.push(format!("caret geometry {geometry}"));
                }
            }
            let reason = report.status.reason.name();
            if begin || self.trace_reason != reason {
                self.trace_reason = reason.into();
                lines
                    .trace
                    .push(format!("native input snapshot end ({reason})"));
            }
        }
        if status {
            let line = report.status.to_string();
            if self.last_status != line {
                self.last_status.clone_from(&line);
                lines.status = Some(line);
            }
        }
        lines
    }
}

/// The geometry line of `--trace-native`, in the old shell's form.
pub fn geometry_line(
    caret: Option<RectF>,
    previous: Option<RectF>,
    native: Option<IntRect>,
    anchor: Option<RectF>,
) -> String {
    fn show<T: fmt::Display>(rect: Option<T>) -> String {
        rect.map_or_else(|| "none".into(), |rect| rect.to_string())
    }
    format!(
        "UIA={} previous={} native={} anchor={}",
        show(caret),
        show(previous),
        show(native),
        show(anchor)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: f64, top: f64, width: f64, height: f64) -> RectF {
        RectF {
            left,
            top,
            width,
            height,
        }
    }

    fn int_rect(left: i32, top: i32, right: i32, bottom: i32) -> IntRect {
        IntRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn utf16(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn only_password_managers_and_private_windows_are_held_back_for_privacy() {
        assert_eq!(
            held_back(Reason::PasswordManager),
            Some(HeldBack::PasswordManager)
        );
        assert_eq!(
            held_back(Reason::PrivateBrowsing),
            Some(HeldBack::PrivateWindow)
        );
        assert_eq!(
            held_back(Reason::SensitiveSite),
            Some(HeldBack::SensitiveSite)
        );
        for reason in [
            Reason::OwnOrUnknownWindow,
            Reason::ExcludedApp,
            Reason::FullScreen,
            Reason::PasswordOrDisabled,
        ] {
            assert_eq!(held_back(reason), None);
        }
    }

    #[test]
    fn a_text_element_gives_a_caret_at_its_right_edge() {
        let field = int_rect(647, 521, 5148, 782);
        assert_eq!(
            text_end_caret(rect(647.0, 722.0, 393.0, 26.0), field),
            Some(rect(1040.0, 722.0, 0.0, 26.0))
        );
        // An empty paragraph has no bounds, and an element outside the editor is not used.
        assert_eq!(text_end_caret(rect(0.0, 0.0, 0.0, 0.0), field), None);
        assert_eq!(text_end_caret(rect(647.0, 100.0, 393.0, 26.0), field), None);
    }

    #[test]
    fn inprivate_titles_are_private_browsing() {
        assert!(is_private_browsing_title(
            "probe - [InPrivate] - Microsoft Edge"
        ));
        assert!(is_private_browsing_title("[InPrivate] - Microsoft Edge"));
        assert!(!is_private_browsing_title(
            "probe - Personal - Microsoft Edge"
        ));
        assert!(!is_private_browsing_title("Notes about InPrivate mode"));
        assert!(!is_private_browsing_title(""));
    }

    #[test]
    fn chromium_private_windows_add_the_mode_to_the_root_name() {
        let title = "probe - Google Chrome";
        assert!(is_private_chromium_name(
            title,
            "probe - Google Chrome (Incognito)"
        ));
        assert!(is_private_chromium_name(title, "probe - Google Chrome\u{ff08}\u{30b7}\u{30fc}\u{30af}\u{30ec}\u{30c3}\u{30c8} \u{30e2}\u{30fc}\u{30c9}\u{ff09}"));
        assert!(!is_private_chromium_name(title, title));
        assert!(!is_private_chromium_name(
            title,
            "other - Google Chrome (Incognito)"
        ));
        assert!(!is_private_chromium_name("", "(Incognito)"));
    }

    #[test]
    fn reasons_keep_the_old_names() {
        let names = [
            (Reason::NoForegroundWindow, "no-foreground-window"),
            (Reason::OwnOrUnknownWindow, "own-or-unknown-window"),
            (Reason::NoFocusedElement, "no-focused-element"),
            (Reason::PasswordOrDisabled, "password-or-disabled"),
            (Reason::ReadOnlyValue, "read-only-value"),
            (Reason::NoTextPattern, "no-text-pattern"),
            (Reason::NoSingleCaret, "no-single-caret"),
            (Reason::NoWritableCaret, "no-writable-caret"),
            (Reason::NoBoundedPrefix, "no-bounded-prefix"),
            (Reason::CaretBeforeEditor, "caret-before-editor"),
            (Reason::CaretAfterEditor, "caret-after-editor"),
            (Reason::NoInlineSpace, "no-inline-space"),
            (Reason::EditorSuggestion, "editor-suggestion"),
            (Reason::PrefixTooLong, "prefix-too-long"),
            (Reason::NoEditorGeometry, "no-editor-geometry"),
            (Reason::ForegroundChanged, "foreground-changed"),
            (Reason::Ready, "ready"),
            (Reason::EmptyField, "empty-field"),
            (Reason::ImeComposition, "ime-composition"),
            (Reason::Busy, "uia-busy"),
            (Reason::TimedOut, "uia-timeout"),
            (Reason::Unavailable, "uia-unavailable"),
            (Reason::PrivateBrowsing, "private-browsing"),
            (Reason::PasswordManager, "password-manager"),
            (Reason::ExcludedApp, "excluded-app"),
            (Reason::FullScreen, "fullscreen"),
            (Reason::SensitiveSite, "sensitive-site"),
        ];
        for (reason, name) in names {
            assert_eq!(reason.name(), name);
            assert_eq!(reason.to_string(), name);
        }
    }

    #[test]
    fn status_lines_match_the_old_shell() {
        let mut status = Status::new(Reason::NoFocusedElement);
        assert_eq!(status.to_string(), "- no-focused-element");
        status.control = control_type_name(CONTROL_TYPE_EDIT);
        status.reason = Reason::NoTextPattern;
        status.error = Some(0x8007_0005_u32 as i32);
        assert_eq!(
            status.to_string(),
            "ControlType.Edit no-text-pattern/error-80070005"
        );
        let mut status = Status::new(Reason::ImeComposition);
        status.control = control_type_name(CONTROL_TYPE_EDIT);
        status.detail = Some("text-edit-pattern");
        assert_eq!(
            status.to_string(),
            "ControlType.Edit ime-composition/text-edit-pattern"
        );
    }

    #[test]
    fn control_type_names() {
        assert_eq!(control_type_name(50000), "ControlType.Button");
        assert_eq!(control_type_name(50004), "ControlType.Edit");
        assert_eq!(control_type_name(50030), "ControlType.Document");
        assert_eq!(control_type_name(50032), "ControlType.Window");
        assert_eq!(control_type_name(50033), "ControlType.Pane");
        assert_eq!(control_type_name(50040), "ControlType.AppBar");
        assert_eq!(control_type_name(50041), "ControlType.50041");
        assert_eq!(control_type_name(0), "ControlType.0");
        assert_eq!(
            control_type_name(i32::MIN),
            format!("ControlType.{}", i32::MIN)
        );
        assert!(ends_ancestor_walk(CONTROL_TYPE_DOCUMENT));
        assert!(ends_ancestor_walk(CONTROL_TYPE_WINDOW));
        assert!(!ends_ancestor_walk(CONTROL_TYPE_EDIT));
    }

    #[test]
    fn password_manager_executables_are_recognised() {
        assert!(is_password_manager_exe(
            r"C:\Program Files\1Password\app\8\1Password.exe"
        ));
        assert!(is_password_manager_exe(
            r"C:\Program Files\KeePassXC\KeePassXC.exe"
        ));
        assert!(is_password_manager_exe("bitwarden.EXE"));
        assert!(is_password_manager_exe("KeePass"));
        assert!(!is_password_manager_exe(r"C:\Windows\notepad.exe"));
        assert!(!is_password_manager_exe(r"C:\Users\1password\notepad.exe"));
        assert!(!is_password_manager_exe(""));
    }

    #[test]
    fn terminal_and_remote_executables_are_recognised() {
        assert!(is_excluded_app_exe(
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal_1.21\WindowsTerminal.exe"
        ));
        assert!(is_excluded_app_exe(r"C:\Windows\System32\mstsc.exe"));
        assert!(is_excluded_app_exe("PWSH.EXE"));
        assert!(!is_excluded_app_exe(r"C:\Windows\notepad.exe"));
        assert!(!is_excluded_app_exe(r"C:\Users\cmd\notepad.exe"));
        assert!(!is_excluded_app_exe(""));
        assert!(!is_password_manager_exe("cmd.exe"));
        assert!(is_excluded_app_exe(
            r"C:\Windows\System32\CredentialUIBroker.exe"
        ));
        assert!(is_excluded_app_exe(
            r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\Code.exe"
        ));
        assert!(is_excluded_app_exe("Code - Insiders.exe"));
        assert!(is_excluded_app_exe(
            r"C:\Program Files\JetBrains\PyCharm 2026.1\bin\pycharm64.exe"
        ));
        assert!(is_excluded_app_exe("devenv.exe"));
        assert!(!is_excluded_app_exe("notepad++.exe"));
    }

    #[test]
    fn windows_shell_executables_are_excluded() {
        for exe in [
            r"C:\Windows\Explorer.EXE",
            r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe",
            r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe",
            r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe",
            "SearchApp.exe",
            "SearchUI.exe",
        ] {
            assert!(is_excluded_app_exe(exe), "{exe}");
        }
        for exe in [
            "ApplicationFrameHost.exe",
            "ShellExperienceHost.exe",
            "chrome.exe",
            "msedge.exe",
            "firefox.exe",
            "Todo.exe",
            "notepad.exe",
            r"C:\Tools\SearchHost\SearchTool.exe",
            "MyExplorer.exe",
        ] {
            assert!(!is_excluded_app_exe(exe), "{exe}");
        }
    }

    #[test]
    fn browsers_are_recognised() {
        assert!(is_browser_exe(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        ));
        assert!(is_browser_exe("msedge.exe"));
        assert!(is_firefox_exe(
            r"C:\Program Files\Mozilla Firefox\firefox.exe"
        ));
        assert!(!is_firefox_exe("chrome.exe"));
        assert!(!is_browser_exe("slack.exe"));
        assert!(!is_browser_exe("Code.exe"));
    }

    #[test]
    fn only_exclusive_direct3d_full_screen_stops_reading() {
        assert!(is_exclusive_full_screen(3));
        for state in [0, 1, 2, 4, 5, 6, 7] {
            assert!(!is_exclusive_full_screen(state), "{state}");
        }
    }

    #[test]
    fn padded_character_uses_the_matching_native_caret_for_the_baseline() {
        let native = int_rect(50, 106, 51, 122);
        let field = int_rect(0, 80, 120, 150);
        let previous = Rect {
            x: 40,
            y: 100,
            width: 10,
            height: 28,
        };
        let insertion = Rect {
            x: 50,
            y: 106,
            width: 1,
            height: 16,
        };
        assert_eq!(
            padded_text_line(native, previous, insertion, field, true),
            Some((106, 16))
        );
    }

    #[test]
    fn ordinary_or_unrelated_caret_geometry_does_not_change_the_baseline() {
        let native = int_rect(50, 106, 51, 122);
        let field = int_rect(0, 80, 120, 150);
        let previous = Rect {
            x: 40,
            y: 100,
            width: 10,
            height: 28,
        };
        let insertion = Rect {
            x: 50,
            y: 106,
            width: 1,
            height: 16,
        };
        assert_eq!(
            padded_text_line(
                native,
                Rect {
                    y: 106,
                    height: 16,
                    ..previous
                },
                insertion,
                field,
                true
            ),
            None
        );
        assert_eq!(
            padded_text_line(int_rect(50, 106, 52, 108), previous, insertion, field, true),
            None
        );
        assert_eq!(
            padded_text_line(native, Rect { y: 120, ..previous }, insertion, field, true),
            None
        );
        assert_eq!(
            padded_text_line(native, Rect { x: 0, ..previous }, insertion, field, true),
            None
        );
        assert_eq!(
            padded_text_line(native, previous, Rect { x: 65, ..insertion }, field, true),
            None
        );
        assert_eq!(
            padded_text_line(native, previous, insertion, int_rect(0, 80, 40, 150), true),
            None
        );
        assert_eq!(
            padded_text_line(native, previous, insertion, field, false),
            None
        );
    }

    #[test]
    fn own_and_unknown_processes_are_excluded() {
        assert!(is_excluded_process(0, Some(42)));
        assert!(is_excluded_process(0, None));
        assert!(is_excluded_process(42, Some(42)));
        assert!(!is_excluded_process(43, Some(42)));
        assert!(!is_excluded_process(42, None));
    }

    #[test]
    fn writable_caret_rules() {
        assert!(caret_writable(Ok(Some(false)), false));
        assert!(caret_writable(Ok(Some(false)), true));
        assert!(!caret_writable(Ok(Some(true)), false));
        // A writable ValuePattern wins over a read-only text attribute, as in the old shell.
        assert!(caret_writable(Ok(Some(true)), true));
        assert!(!caret_writable(Ok(None), false));
        assert!(caret_writable(Ok(None), true));
        assert!(!caret_writable(Err(()), false));
        assert!(caret_writable(Err(()), true));
    }

    #[test]
    fn bounding_rectangles_come_in_groups_of_four() {
        assert!(rects_from_doubles(&[]).is_empty());
        assert!(rects_from_doubles(&[1.0, 2.0, 3.0]).is_empty());
        let rects = rects_from_doubles(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        assert_eq!(
            rects,
            vec![rect(1.0, 2.0, 3.0, 4.0), rect(5.0, 6.0, 7.0, 8.0)]
        );
        assert_eq!(rects[0].right(), 4.0);
        assert_eq!(rects[0].bottom(), 6.0);
    }

    #[test]
    fn anchor_falls_back_to_the_previous_character() {
        let previous = Some(rect(100.0, 10.0, 8.0, 16.0));
        assert_eq!(inline_anchor_bounds(None, previous, true), previous);
        assert_eq!(inline_anchor_bounds(None, None, true), None);
        // A caret without height is as good as none.
        let flat = Some(rect(120.0, 10.0, 0.0, 0.0));
        assert_eq!(inline_anchor_bounds(flat, previous, false), previous);
        assert_eq!(inline_anchor_bounds(flat, None, true), None);
    }

    #[test]
    fn anchor_uses_the_previous_character_when_the_caret_lags_behind() {
        let previous = Some(rect(100.0, 10.0, 8.0, 16.0));
        // The caret is at the left edge of the character just typed.
        let lagging = Some(rect(100.0, 10.0, 1.0, 16.0));
        assert_eq!(inline_anchor_bounds(lagging, previous, true), previous);
        // Right to left text keeps the caret.
        assert_eq!(inline_anchor_bounds(lagging, previous, false), lagging);
        // A caret at or after the previous character's right edge is right.
        let after = Some(rect(108.0, 10.0, 0.0, 16.0));
        assert_eq!(inline_anchor_bounds(after, previous, true), after);
        // A caret on another line is kept: it moved there, for example after wrapping.
        let next_line = Some(rect(0.0, 26.0, 1.0, 16.0));
        assert_eq!(inline_anchor_bounds(next_line, previous, true), next_line);
        let above = Some(rect(0.0, -6.0, 1.0, 16.0));
        assert_eq!(inline_anchor_bounds(above, previous, true), above);
        // A previous character without width says nothing.
        let thin = Some(rect(100.0, 10.0, 0.0, 16.0));
        assert_eq!(inline_anchor_bounds(lagging, thin, true), lagging);
        assert_eq!(inline_anchor_bounds(lagging, None, true), lagging);
    }

    #[test]
    fn a_trailing_blank_line_uses_the_visible_line_pitch() {
        let field = IntRect {
            left: 508,
            top: 555,
            right: 958,
            bottom: 797,
        };
        let first = rect(508.0, 557.0, 145.0, 15.0);
        let second = rect(508.0, 576.0, 120.0, 15.0);
        assert_eq!(
            trailing_blank_line_caret(&[first], 1, field),
            Some(rect(508.0, 576.0, 0.0, 15.0))
        );
        assert_eq!(
            trailing_blank_line_caret(&[first, second], 2, field),
            Some(rect(508.0, 614.0, 0.0, 15.0))
        );
        assert_eq!(trailing_blank_line_caret(&[first], 20, field), None);
        assert_eq!(trailing_blank_line_caret(&[second], 1, field), None);
    }

    #[test]
    fn a_full_width_empty_paragraph_uses_its_leading_edge() {
        let field = IntRect {
            left: 508,
            top: 550,
            right: 958,
            bottom: 810,
        };
        let previous = rect(650.0, 557.0, 3.0, 15.0);
        let paragraph = rect(508.0, 574.0, 450.0, 20.0);
        assert_eq!(
            empty_paragraph_caret(paragraph, previous, field),
            Some(rect(508.0, 574.0, 0.0, 20.0))
        );
        assert_eq!(
            empty_paragraph_caret(rect(508.0, 557.0, 450.0, 20.0), previous, field),
            None
        );
        assert_eq!(
            empty_paragraph_caret(rect(508.0, 574.0, 500.0, 20.0), previous, field),
            None
        );
    }

    #[test]
    fn empty_line_caret_requires_geometry_below_the_previous_character() {
        let field = IntRect {
            left: 10,
            top: 10,
            right: 300,
            bottom: 200,
        };
        let previous = RectF {
            left: 80.0,
            top: 20.0,
            width: 12.0,
            height: 20.0,
        };
        let line_break = RectF {
            left: 10.0,
            top: 40.0,
            width: 1.0,
            height: 20.0,
        };
        assert_eq!(
            empty_line_caret(line_break, Some(previous), field),
            Some(line_break)
        );
        assert_eq!(
            empty_line_caret(
                RectF {
                    top: 20.0,
                    ..line_break
                },
                Some(previous),
                field
            ),
            None
        );
        assert_eq!(
            empty_line_caret(
                RectF {
                    width: 40.0,
                    ..line_break
                },
                Some(previous),
                field
            ),
            None
        );
    }

    #[test]
    fn native_caret_must_lie_inside_the_field() {
        let field = int_rect(100, 100, 300, 200);
        assert!(native_caret_inside(int_rect(150, 120, 151, 136), field));
        assert!(native_caret_inside(int_rect(98, 98, 99, 202), field));
        assert!(native_caret_inside(int_rect(301, 120, 302, 136), field));
        assert!(!native_caret_inside(int_rect(97, 120, 98, 136), field));
        assert!(!native_caret_inside(int_rect(150, 120, 303, 136), field));
        assert!(!native_caret_inside(int_rect(150, 97, 151, 136), field));
        assert!(!native_caret_inside(int_rect(150, 120, 151, 203), field));
        assert!(!native_caret_inside(int_rect(150, 120, 151, 120), field));
        assert!(!native_caret_inside(int_rect(150, 120, 151, 110), field));
    }

    #[test]
    fn anchor_prefers_a_trusted_native_caret() {
        let field = int_rect(100, 100, 300, 200);
        let uia = Some(rect(150.0, 120.0, 0.0, 16.0));
        let native = Some(int_rect(160, 121, 161, 137));
        assert_eq!(
            choose_anchor(uia, None, true, native, field, 30),
            Some(rect(160.0, 121.0, 1.0, 16.0))
        );
        let outside = Some(int_rect(400, 121, 401, 137));
        assert_eq!(choose_anchor(uia, None, true, outside, field, 30), uia);
        assert_eq!(choose_anchor(uia, None, true, None, field, 30), uia);
        assert_eq!(choose_anchor(None, None, true, None, field, 30), None);
        assert_eq!(
            choose_anchor(None, None, true, native, field, 30),
            Some(rect(160.0, 121.0, 1.0, 16.0))
        );
    }

    #[test]
    fn a_native_caret_without_a_line_height_gives_way_to_the_text() {
        // As read from LINE (Qt) at 144 DPI: a 2 x 2 caret after the character before it.
        let field = int_rect(562, 1261, 2243, 1375);
        let native = Some(int_rect(811, 1268, 813, 1270));
        let previous = Some(rect(795.0, 1267.0, 15.0, 30.0));
        assert_eq!(
            choose_anchor(None, previous, true, native, field, 30),
            previous
        );
        // An empty editor, or the start of a line, has the position only.
        let empty = Some(int_rect(569, 1268, 571, 1270));
        assert_eq!(
            choose_anchor(None, None, false, empty, field, 30),
            Some(rect(569.0, 1268.0, 2.0, 30.0))
        );
        let flat = Some(rect(569.0, 1268.0, 0.0, 0.0));
        assert_eq!(
            choose_anchor(flat, None, false, empty, field, 30),
            Some(rect(569.0, 1268.0, 2.0, 30.0))
        );
        // The shortest caret that still counts as a line is kept.
        let short = Some(int_rect(811, 1268, 812, 1268 + MIN_NATIVE_CARET_HEIGHT));
        assert_eq!(
            choose_anchor(None, previous, true, short, field, 30),
            Some(rect(811.0, 1268.0, 1.0, 8.0))
        );
    }

    #[test]
    fn the_assumed_line_height_follows_the_dpi() {
        assert_eq!(assumed_line_height(96), 20);
        assert_eq!(assumed_line_height(144), 30);
        assert_eq!(assumed_line_height(120), 25);
        assert_eq!(assumed_line_height(0), 20);
        assert_eq!(assumed_line_height(u32::MAX), 200);
    }

    #[test]
    fn caret_rect_keeps_the_old_anchor_point() {
        // Anchor = (Ceiling(Right), [int] Top), LineHeight = [int] Height.
        let caret = caret_rect(rect(10.4, 20.5, 3.2, 15.5)).unwrap();
        assert_eq!(caret.x + caret.width, 14);
        assert_eq!(caret.y, 20);
        assert_eq!(caret.height, 16);
        let caret = caret_rect(rect(10.0, 21.5, 0.0, 16.0)).unwrap();
        assert_eq!((caret.x, caret.width, caret.y), (10, 0, 22));
        let caret = caret_rect(rect(-5.6, -3.0, 0.5, 10.0)).unwrap();
        assert_eq!(caret.x + caret.width, -5);
        assert!(caret.width >= 0);
        // Rounding left up past the right edge still keeps width non-negative.
        let caret = caret_rect(rect(10.6, 0.0, 0.0, 10.0)).unwrap();
        assert_eq!(caret.x + caret.width, 11);
        assert!(caret.width >= 0);
        assert_eq!(caret_rect(rect(10.0, 0.0, 1.0, 0.0)), None);
        assert_eq!(caret_rect(rect(10.0, 0.0, 1.0, 0.4)), None);
        assert_eq!(caret_rect(rect(f64::NAN, 0.0, 1.0, 10.0)), None);
        assert_eq!(caret_rect(rect(0.0, 0.0, f64::INFINITY, 10.0)), None);
        let native = caret_rect(RectF::from_int(int_rect(160, 121, 162, 137))).unwrap();
        assert_eq!(
            native,
            Rect {
                x: 160,
                y: 121,
                width: 2,
                height: 16
            }
        );
    }

    #[test]
    fn int_rects_without_area_are_empty() {
        assert!(IntRect::default().is_empty());
        assert!(int_rect(10, 10, 10, 20).is_empty());
        assert!(int_rect(10, 10, 20, 10).is_empty());
        assert!(!int_rect(10, 10, 11, 11).is_empty());
        assert_eq!(int_rect(10, 20, 15, 40).to_string(), "10,20,5,20");
    }

    #[test]
    fn before_keeps_the_last_units_without_splitting_pairs() {
        let text = utf16("abcdef");
        assert_eq!(cut_before(&text, 10), &text[..]);
        assert_eq!(cut_before(&text, 6), &text[..]);
        assert_eq!(cut_before(&text, 3), &utf16("def")[..]);
        assert!(cut_before(&text, 0).is_empty());
        assert!(cut_before(&[], 3).is_empty());
        // "a😀b": the cut at 2 would start with the low surrogate of 😀.
        let pair = utf16("a😀b");
        assert_eq!(pair.len(), 4);
        assert_eq!(cut_before(&pair, 2), &utf16("b")[..]);
        assert_eq!(cut_before(&pair, 3), &utf16("😀b")[..]);
        // A cut that ends on a whole pair keeps it.
        let pairs = utf16("😀😀");
        assert_eq!(cut_before(&pairs, 2), &utf16("😀")[..]);
        assert_eq!(cut_before(&pairs, 3), &utf16("😀")[..]);
    }

    #[test]
    fn after_keeps_the_first_units_without_splitting_pairs() {
        let text = utf16("abcdef");
        assert_eq!(cut_after(&text, 10), &text[..]);
        assert_eq!(cut_after(&text, 2), &utf16("ab")[..]);
        assert!(cut_after(&text, 0).is_empty());
        let pair = utf16("a😀b");
        assert_eq!(cut_after(&pair, 2), &utf16("a")[..]);
        assert_eq!(cut_after(&pair, 3), &utf16("a😀")[..]);
        let pairs = utf16("😀😀");
        assert_eq!(cut_after(&pairs, 3), &utf16("😀")[..]);
        assert_eq!(cut_after(&pairs, 1), &[] as &[u16]);
    }

    #[test]
    fn halves_that_the_provider_split_are_dropped() {
        let pair = utf16("😀");
        let (high, low) = (pair[0], pair[1]);
        let mut before = vec![low];
        before.extend(utf16("ab"));
        assert_eq!(cut_before(&before, 10), &utf16("ab")[..]);
        assert_eq!(cut_before(&[low], 10), &[] as &[u16]);
        let mut after = utf16("ab");
        after.push(high);
        assert_eq!(cut_after(&after, 10), &utf16("ab")[..]);
        assert_eq!(cut_after(&[high], 10), &[] as &[u16]);
        // Whole pairs inside the limit are kept.
        assert_eq!(cut_before(&pair, 10), &pair[..]);
        assert_eq!(cut_after(&pair, 10), &pair[..]);
    }

    #[test]
    fn real_limits_cut_long_text() {
        let long: Vec<u16> = utf16(&"x".repeat(BEFORE_READ_LIMIT));
        assert_eq!(cut_before(&long, BEFORE_LIMIT).len(), BEFORE_LIMIT);
        let mut odd = utf16("y");
        odd.extend(utf16(&"😀".repeat(BEFORE_LIMIT / 2)));
        // 1 + 4000 units: the cut starts exactly on a high surrogate and keeps every pair.
        assert_eq!(cut_before(&odd, BEFORE_LIMIT).len(), BEFORE_LIMIT);
        let mut shifted = utf16(&"😀".repeat(BEFORE_LIMIT / 2));
        shifted.extend(utf16("y"));
        // 4000 + 1 units: the cut would start on a low surrogate, so one more unit goes.
        let cut = cut_before(&shifted, BEFORE_LIMIT);
        assert_eq!(cut.len(), BEFORE_LIMIT - 1);
        assert!(String::from_utf16(cut).is_ok());
        let after = utf16(&format!("z{}", "😀".repeat(AFTER_LIMIT)));
        let cut = cut_after(&after, AFTER_LIMIT);
        assert_eq!(cut.len(), AFTER_LIMIT - 1);
        assert!(String::from_utf16(cut).is_ok());
    }

    #[test]
    fn only_the_powerpoint_editing_window_is_a_slide_editor() {
        assert!(is_slide_editor("mdiClass", "PPTFrameClass"));
        assert!(!is_slide_editor("mdiClass", "OtherFrame"));
        assert!(!is_slide_editor("NetUIHWND", "PPTFrameClass"));
        assert!(!is_slide_editor("", ""));
    }

    #[test]
    fn slide_text_is_split_at_the_caret_counted_from_one() {
        let text = split_slide_text(&utf16("test"), 5, 0).unwrap();
        assert_eq!((text.before.as_str(), text.after.as_str()), ("test", ""));
        let text = split_slide_text(&utf16("one\rtwo\u{b}three"), 8, 0).unwrap();
        assert_eq!(text.before, "one\ntwo");
        assert_eq!(text.after, "\nthree");
        let text = split_slide_text(&utf16("one\r"), 5, 0).unwrap();
        assert_eq!((text.before.as_str(), text.after.as_str()), ("one\n", ""));
        for start in [0, 1] {
            let text = split_slide_text(&[], start, 0).unwrap();
            assert_eq!((text.before.as_str(), text.after.as_str()), ("", ""));
        }
    }

    #[test]
    fn slide_text_refuses_what_cannot_take_a_suggestion() {
        let text = utf16("test");
        assert_eq!(split_slide_text(&text, 1, 4), Err(Reason::NoSingleCaret));
        assert_eq!(split_slide_text(&text, 3, 0), Err(Reason::NoInlineSpace));
        assert_eq!(
            split_slide_text(&text, 0, 0),
            Err(Reason::CaretBeforeEditor)
        );
        assert_eq!(
            split_slide_text(&text, -1, 0),
            Err(Reason::CaretBeforeEditor)
        );
        assert_eq!(split_slide_text(&text, 6, 0), Err(Reason::CaretAfterEditor));
    }

    #[test]
    fn inline_space_matches_the_core() {
        assert!(inline_space("", AFTER_READ_LIMIT));
        assert!(inline_space("   ", AFTER_READ_LIMIT));
        assert!(inline_space(" \t\u{3000}", AFTER_READ_LIMIT));
        assert!(inline_space("  \r\nnext line", AFTER_READ_LIMIT));
        assert!(inline_space("\nnext line", AFTER_READ_LIMIT));
        assert!(inline_space("\rnext", AFTER_READ_LIMIT));
        assert!(!inline_space(" x", AFTER_READ_LIMIT));
        assert!(!inline_space("、", AFTER_READ_LIMIT));
        // A blank line that fills the whole read may continue with text after it.
        let blank = " ".repeat(AFTER_READ_LIMIT);
        assert!(!inline_space(&blank, AFTER_READ_LIMIT));
        assert!(inline_space(&" ".repeat(AFTER_LIMIT), AFTER_READ_LIMIT));
    }

    #[test]
    fn loop_prompt_removal_preserves_following_paragraphs() {
        assert_eq!(
            loop_placeholder_tail("\u{200b}入力を開始してください...\r\nAnother paragraph"),
            Some("\r\nAnother paragraph")
        );
        assert_eq!(loop_placeholder_tail("Start typing…"), Some(""));
        assert_eq!(
            loop_placeholder_tail("Start typing... followed by text"),
            None
        );
        assert_eq!(loop_placeholder_tail("Other content"), None);
    }

    #[test]
    fn line_breaks_and_directions() {
        assert!(ends_with_line_break("abc\n"));
        assert!(ends_with_line_break("abc\r"));
        assert!(ends_with_line_break("abc\r\n"));
        assert!(!ends_with_line_break("abc"));
        assert!(!ends_with_line_break(""));
        assert!(!ends_with_line_break("abc\n "));
        assert!(is_right_to_left("א"));
        assert!(is_right_to_left("ب"));
        assert!(is_right_to_left("\u{0590}"));
        assert!(is_right_to_left("\u{08ff}"));
        assert!(is_right_to_left("\u{fb1d}"));
        assert!(is_right_to_left("\u{feff}"));
        assert!(!is_right_to_left("\u{058f}"));
        assert!(!is_right_to_left("\u{0900}"));
        assert!(!is_right_to_left("a"));
        assert!(!is_right_to_left("あ"));
        assert!(!is_right_to_left("😀"));
        assert!(!is_right_to_left(""));
    }

    fn restored(before: &str, after: &str, caret: RectF, lines: &[RectF]) -> (String, String) {
        let (mut before, mut after) = (before.to_owned(), after.to_owned());
        restore_line_break(&mut before, &mut after, Some(caret), lines);
        (before, after)
    }

    fn texts(before: &str, after: &str) -> (String, String) {
        (before.to_owned(), after.to_owned())
    }

    // The rectangles below were recorded from a multi-line Chromium editor.
    #[test]
    fn a_break_after_a_caret_on_the_empty_last_line_precedes_it() {
        let text = rect(921.0, 665.0, 35.0, 28.0);
        let last = rect(921.0, 695.0, 1.0, 28.0);
        assert_eq!(
            restored("test", "\n", last, &[text, last]),
            texts("test\n", "")
        );
        let lines = [
            rect(921.0, 650.0, 35.0, 28.0),
            rect(921.0, 680.0, 1.0, 28.0),
            rect(921.0, 710.0, 1.0, 28.0),
        ];
        assert_eq!(
            restored("test\n", "\n", lines[2], &lines),
            texts("test\n\n", "")
        );
    }

    #[test]
    fn an_empty_line_between_text_gets_its_break_before_the_caret() {
        let lines = [
            rect(921.0, 650.0, 35.0, 28.0),
            rect(921.0, 680.0, 1.0, 28.0),
            rect(921.0, 710.0, 34.0, 28.0),
        ];
        assert_eq!(
            restored("test", "\nabc", lines[1], &lines),
            texts("test\n", "\nabc")
        );
        // A provider that already reports the break before the caret is left alone.
        assert_eq!(
            restored("test\n", "\nabc", lines[1], &lines),
            texts("test\n", "\nabc")
        );
    }

    #[test]
    fn breaks_stay_where_the_caret_line_shows_text() {
        let text = rect(921.0, 665.0, 35.0, 28.0);
        let last = rect(921.0, 695.0, 1.0, 28.0);
        let end_of_text = rect(956.0, 665.0, 1.0, 28.0);
        // The caret ends the first line, above the empty last line.
        assert_eq!(
            restored("test", "\n", end_of_text, &[text, last]),
            texts("test", "\n")
        );
        // It ends the second line, and the empty line below has no rectangle.
        let second = rect(921.0, 695.0, 35.0, 28.0);
        let end_of_second = rect(956.0, 695.0, 1.0, 28.0);
        assert_eq!(
            restored("a\nb", "\n", end_of_second, &[text, second]),
            texts("a\nb", "\n")
        );
        // A single line, or no break after the caret.
        assert_eq!(restored("", "\n", last, &[last]), texts("", "\n"));
        assert_eq!(restored("test", "", last, &[text, last]), texts("test", ""));
        let (mut before, mut after) = texts("test", "\n");
        restore_line_break(&mut before, &mut after, None, &[text, last]);
        assert_eq!((before, after), texts("test", "\n"));
    }

    #[test]
    fn a_placeholder_reported_as_text_is_an_empty_editor() {
        let line = rect(965.0, 702.0, 149.0, 29.0);
        let none = Some(rect(0.0, 0.0, 1.0, 0.0));
        let field = IntRect {
            left: 900,
            top: 690,
            right: 1600,
            bottom: 750,
        };
        let placeholder = is_placeholder("Ask anything", "\n", None, none, false, &[line], field);
        assert!(placeholder);
    }

    #[test]
    fn a_placeholder_outside_the_caret_element_may_have_rectangles() {
        // Recorded from Gemini's prompt.
        let line = rect(933.0, 782.0, 162.0, 33.0);
        let last = Some(rect(1069.0, 782.0, 26.0, 33.0));
        let field = IntRect {
            left: 933,
            top: 779,
            right: 1535,
            bottom: 819,
        };
        let check = |caret, apart| {
            is_placeholder("Gemini に相談", "\n", caret, last, apart, &[line], field)
        };
        assert!(check(None, true));
        // Typed text shares its element with the caret, or the caret has a rectangle.
        assert!(!check(None, false));
        assert!(!check(Some(rect(1095.0, 782.0, 1.0, 33.0)), true));
    }

    #[test]
    fn chromium_placeholder_can_have_a_caret_at_the_start_of_its_text() {
        let field = IntRect {
            left: 618,
            top: 1283,
            right: 1687,
            bottom: 1343,
        };
        let line = rect(618.0, 1284.0, 275.0, 28.0);
        let caret = rect(618.0, 1284.0, 1.0, 28.0);
        let check = |caret| {
            is_placeholder(
                "ChatGPT にメッセージ",
                "\n",
                Some(caret),
                None,
                false,
                &[line, caret],
                field,
            )
        };
        assert!(check(caret));
        assert!(!check(rect(893.0, 1284.0, 1.0, 28.0)));
    }

    #[test]
    fn typed_text_is_not_a_placeholder() {
        let line = rect(965.0, 702.0, 34.0, 29.0);
        let glyph = Some(rect(992.0, 702.0, 7.0, 29.0));
        let field = IntRect {
            left: 900,
            top: 690,
            right: 1600,
            bottom: 750,
        };
        let check = |before, after, caret, previous, lines: &[RectF]| {
            is_placeholder(before, after, caret, previous, false, lines, field)
        };
        // Typed text has a rectangle for its last character or for the caret.
        assert!(!check("test", "", None, glyph, &[line]));
        assert!(!check("test", "", Some(line), None, &[line]));
        // Scrolled out of view: no document rectangle, or one outside the field.
        assert!(!check("test", "", None, None, &[]));
        let outside = rect(965.0, 100.0, 34.0, 29.0);
        assert!(!check("test", "", None, None, &[outside]));
        // Several lines, text after the caret, no text, and right-to-left text.
        assert!(!check("test", "", None, None, &[line, line]));
        assert!(!check("a\nb", "", None, None, &[line]));
        assert!(!check("test", "more", None, None, &[line]));
        assert!(!check("", "\n", None, None, &[line]));
        assert!(!check("\u{05d0}", "", None, None, &[line]));
    }

    #[test]
    fn status_lines_print_only_changes() {
        let mut diagnostics = Diagnostics::default();
        let report = |window: isize, tick: u32, reason: Reason| Report {
            window,
            input_tick: tick,
            status: Status {
                control: "ControlType.Edit".into(),
                reason,
                error: None,
                detail: None,
            },
            geometry: None,
        };
        let lines = diagnostics.observe(&report(1, 1, Reason::Ready), true, false);
        assert_eq!(lines.status.as_deref(), Some("ControlType.Edit ready"));
        assert!(lines.trace.is_empty());
        let lines = diagnostics.observe(&report(1, 2, Reason::Ready), true, false);
        assert_eq!(lines, Lines::default());
        let lines = diagnostics.observe(&report(1, 2, Reason::NoInlineSpace), true, false);
        assert_eq!(
            lines.status.as_deref(),
            Some("ControlType.Edit no-inline-space")
        );
        // Nothing is printed when neither option is on.
        let lines = diagnostics.observe(&report(5, 5, Reason::Ready), false, false);
        assert_eq!(lines, Lines::default());
    }

    #[test]
    fn trace_lines_follow_window_input_and_reason() {
        let mut diagnostics = Diagnostics::default();
        let mut report = Report {
            window: 7,
            input_tick: 100,
            status: Status::new(Reason::Ready),
            geometry: Some("UIA=none previous=none native=none anchor=none".into()),
        };
        let lines = diagnostics.observe(&report, false, true);
        assert_eq!(
            lines.trace,
            vec![
                "native input snapshot begin".to_string(),
                "caret geometry UIA=none previous=none native=none anchor=none".into(),
                "native input snapshot end (ready)".into(),
            ]
        );
        assert_eq!(lines.status, None);
        // Same window, same input, same reason: quiet.
        assert!(diagnostics.observe(&report, false, true).trace.is_empty());
        // The reason changed without new input: only the end line.
        report.status.reason = Reason::ForegroundChanged;
        assert_eq!(
            diagnostics.observe(&report, false, true).trace,
            vec!["native input snapshot end (foreground-changed)".to_string()]
        );
        // New input begins a new snapshot.
        report.input_tick = 101;
        report.geometry = None;
        assert_eq!(
            diagnostics.observe(&report, false, true).trace,
            vec![
                "native input snapshot begin".to_string(),
                "native input snapshot end (foreground-changed)".into(),
            ]
        );
    }

    #[test]
    fn edit_controls_are_told_by_their_dialog_code() {
        // What Windows Forms' TextBox answers: DLGC_WANTARROWS | DLGC_HASSETSEL | DLGC_WANTCHARS.
        let edit = 0x89;
        assert!(reads_as_edit_control(
            edit,
            "WindowsForms10.EDIT.app.0.23e1dbb_r13_ad1",
            true
        ));
        assert!(reads_as_edit_control(edit, "Edit", true));
        assert!(reads_as_edit_control(
            DLGC_HASSETSEL,
            "AnyFrameworkField",
            true
        ));
        // Without DLGC_HASSETSEL the window does not claim edit messages.
        assert!(!reads_as_edit_control(
            0x81,
            "WindowsForms10.EDIT.app.0.1",
            true
        ));
        assert!(!reads_as_edit_control(0, "Edit", true));
        // ANSI windows count bytes, rich edit controls count line breaks differently.
        assert!(!reads_as_edit_control(edit, "Edit", false));
        assert!(!reads_as_edit_control(edit, "RichEdit20W", true));
        assert!(!reads_as_edit_control(
            edit,
            "WindowsForms10.RichEdit20W.app.0.1",
            true
        ));
        assert!(!reads_as_edit_control(edit, "RICHEDIT50W", true));
    }

    #[test]
    fn edit_styles_refuse_passwords_and_read_only_fields() {
        assert_eq!(edit_style_refusal(0x5601_0044, 0), None);
        assert_eq!(
            edit_style_refusal(ES_PASSWORD, 0),
            Some(Reason::PasswordOrDisabled)
        );
        // Windows Forms' PasswordChar sets a password character with EM_SETPASSWORDCHAR.
        assert_eq!(
            edit_style_refusal(0, usize::from(b'*')),
            Some(Reason::PasswordOrDisabled)
        );
        assert_eq!(
            edit_style_refusal(ES_READONLY, 0),
            Some(Reason::ReadOnlyValue)
        );
        assert_eq!(
            edit_style_refusal(ES_READONLY | ES_PASSWORD, 0),
            Some(Reason::PasswordOrDisabled)
        );
    }

    #[test]
    fn edit_reads_stop_after_the_caret() {
        assert_eq!(edit_read_length(0, 0), Some(0));
        assert_eq!(edit_read_length(5, 10), Some(10));
        assert_eq!(edit_read_length(5, 100_000), Some(5 + AFTER_READ_LIMIT));
        assert_eq!(
            edit_read_length(EDIT_TEXT_LIMIT, usize::MAX),
            Some(EDIT_TEXT_LIMIT + AFTER_READ_LIMIT)
        );
        assert_eq!(edit_read_length(EDIT_TEXT_LIMIT + 1, usize::MAX), None);
    }

    #[test]
    fn edit_text_is_split_at_the_caret() {
        let text = utf16("first line\r\nsecond  \r\nthird");
        let caret = utf16("first line\r\nsecond").len();
        let split = split_edit_text(&text, caret, caret).unwrap();
        assert_eq!(split.before, "first line\r\nsecond");
        assert_eq!(split.after, "  \r\nthird");
        assert!(!split.right_to_left);

        let end = text.len();
        let split = split_edit_text(&text, end, end).unwrap();
        assert_eq!(split.after, "");
        assert_eq!(split.before, "first line\r\nsecond  \r\nthird");
        let empty = split_edit_text(&[], 0, 0).unwrap();
        assert_eq!((empty.before.as_str(), empty.after.as_str()), ("", ""));

        assert_eq!(split_edit_text(&text, 0, 4), Err(Reason::NoSingleCaret));
        assert_eq!(split_edit_text(&text, 3, 3), Err(Reason::NoInlineSpace));
        assert_eq!(
            split_edit_text(&text, end + 1, end + 1),
            Err(Reason::CaretAfterEditor)
        );
    }

    #[test]
    fn edit_text_keeps_the_limits_and_surrogate_pairs() {
        let text = utf16(&format!("😀{}", "y".repeat(BEFORE_LIMIT - 1)));
        let split = split_edit_text(&text, text.len(), text.len()).unwrap();
        assert_eq!(split.before, "y".repeat(BEFORE_LIMIT - 1));
        let text = utf16(&format!("{}😀a", "x".repeat(4100)));
        let split = split_edit_text(&text, text.len(), text.len()).unwrap();
        assert_eq!(split.before.encode_utf16().count(), BEFORE_LIMIT);
        assert!(split.before.ends_with("😀a"));
        // A blank rest of line longer than the read is refused like in the UI Automation path.
        let text = utf16(&format!("a{}", " ".repeat(AFTER_READ_LIMIT + 5)));
        assert_eq!(split_edit_text(&text, 1, 1), Err(Reason::NoInlineSpace));
        let text = utf16(&format!("a\r\n{}", "z".repeat(AFTER_LIMIT + 5)));
        let split = split_edit_text(&text, 1, 1).unwrap();
        assert_eq!(split.after.encode_utf16().count(), AFTER_LIMIT);
    }

    #[test]
    fn edit_text_tells_the_direction_of_the_previous_character() {
        let text = utf16("שלום");
        assert!(split_edit_text(&text, 4, 4).unwrap().right_to_left);
        let text = utf16("שלום\r\n");
        assert!(!split_edit_text(&text, 6, 6).unwrap().right_to_left);
        let text = utf16("abc");
        assert!(!split_edit_text(&text, 3, 3).unwrap().right_to_left);
    }

    #[test]
    fn geometry_lines_hold_only_numbers() {
        assert_eq!(
            geometry_line(
                Some(rect(1.0, 2.0, 0.0, 16.5)),
                None,
                Some(int_rect(3, 4, 5, 20)),
                Some(rect(3.0, 4.0, 2.0, 16.0))
            ),
            "UIA=1,2,0,16.5 previous=none native=3,4,2,16 anchor=3,4,2,16"
        );
    }
}
