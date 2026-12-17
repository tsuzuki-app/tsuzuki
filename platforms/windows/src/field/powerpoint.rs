//! Reads the text being edited in PowerPoint through its object model, because the window it is
//! edited in offers no `TextPattern`; see `field_logic::is_slide_editor` for when that happens.
//!
//! The object model is reached with `GetActiveObject` and `IDispatch`. Its calls cross into
//! PowerPoint and, unlike UI Automation calls, have no timeout, and they can block while
//! PowerPoint is busy. They therefore run on their own thread, so that a stalled PowerPoint does
//! not stop captures in other applications. No object is kept between captures, which would keep
//! PowerPoint running after its windows are closed.

use super::{Apartment, Variant};
use crate::capture_worker::{RunError, Worker};
use std::cell::OnceCell;
use std::time::Duration;
use windows::core::{w, IUnknown, Interface, Result, GUID, PCWSTR};
use windows::Win32::Foundation::{E_UNEXPECTED, HWND};
use windows::Win32::System::Com::{
    CLSIDFromProgID, IDispatch, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_DISPATCH, VT_I4};
use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;

/// How long the capture waits for PowerPoint. This is within the caller's own limit
/// (`CAPTURE_TIMEOUT`), after the few UI Automation calls that come first.
const TIMEOUT: Duration = Duration::from_millis(1000);
/// `ppSelectionText`: the selection is a caret or characters in a text frame.
const SELECTION_TEXT: i32 = 3;
/// `ppViewNotesPage`: the `ViewType` of the notes pane.
const VIEW_NOTES_PAGE: i32 = 3;
/// `ppPlaceholderBody`: the placeholder of a notes page that holds the notes.
const PLACEHOLDER_BODY: i32 = 2;
const LOCALE_USER_DEFAULT: u32 = 0x0400;

/// The class name of `window`, or an empty string.
pub(super) fn class_name(window: HWND) -> String {
    let mut name = [0u16; 256];
    let length = unsafe { GetClassNameW(window, &mut name) }.max(0) as usize;
    String::from_utf16_lossy(&name[..length])
}

/// The text frame being edited and the selection in it, as the object model reports them.
pub(super) struct SlideText {
    pub text: Vec<u16>,
    /// The first selected character, counted from 1.
    pub start: i32,
    pub length: i32,
    /// The font at the caret.
    pub font_name: Option<String>,
}

/// Why nothing was read.
pub(super) enum Failure {
    /// The selection is not in a text frame, or moved while it was read.
    NoCaret,
    /// A call failed: PowerPoint is busy, in Protected View, or not registered yet.
    Call(windows::core::Error),
    /// The thread did not answer in time, or is still busy with an earlier capture.
    Unanswered(&'static str),
}

impl From<windows::core::Error> for Failure {
    fn from(error: windows::core::Error) -> Self {
        Self::Call(error)
    }
}

/// The thread that talks to PowerPoint, started at the first use.
#[derive(Default)]
pub(super) struct PowerPoint {
    worker: OnceCell<Option<Worker<Apartment>>>,
}

impl PowerPoint {
    pub fn read(&self) -> std::result::Result<SlideText, Failure> {
        let worker = self
            .worker
            .get_or_init(|| Worker::start("tsuzuki-powerpoint", Apartment::enter).ok())
            .as_ref()
            .ok_or(Failure::Unanswered("stopped"))?;
        match worker.run(TIMEOUT, |_| read_selection()) {
            Ok(read) => read,
            Err(RunError::Busy) => Err(Failure::Unanswered("busy")),
            Err(RunError::TimedOut) => Err(Failure::Unanswered("timeout")),
            Err(RunError::Stopped) => Err(Failure::Unanswered("stopped")),
        }
    }
}

fn read_selection() -> std::result::Result<SlideText, Failure> {
    let window = application()?.object("ActiveWindow")?;
    let selection = window.object("Selection")?;
    if selection.number("Type")? != SELECTION_TEXT {
        return Err(Failure::NoCaret);
    }
    let range = selection.object("TextRange")?;
    let start = range.number("Start")?;
    let length = range.number("Length")?;
    let text = surrounding_text(&window, &selection, &range)?;
    // The font only styles the suggestion, so a failure leaves the default.
    let font_name = range
        .object("Font")
        .and_then(|font| font.text("Name"))
        .ok()
        .map(|name| String::from_utf16_lossy(&name))
        .filter(|name| !name.is_empty());
    // An edit between the reads would put the caret in another text.
    let again = selection.object("TextRange")?;
    if again.number("Start")? != start || again.number("Length")? != length {
        return Err(Failure::NoCaret);
    }
    Ok(SlideText {
        text,
        start,
        length,
        font_name,
    })
}

/// The whole text that `range` is part of: that of the text frame that is its parent.
/// PowerPoint gives a range in a table cell or in the notes pane no parent, so the text of those
/// two is found from the window instead.
fn surrounding_text(window: &Object, selection: &Object, range: &Object) -> Result<Vec<u16>> {
    if let Ok(frame) = range.object("Parent") {
        return frame.object("TextRange")?.text("Text");
    }
    if window.object("ActivePane")?.number("ViewType")? == VIEW_NOTES_PAGE {
        notes_text(window)
    } else {
        cell_text(selection)
    }
}

/// The notes of the slide in `window`.
fn notes_text(window: &Object) -> Result<Vec<u16>> {
    let placeholders = window
        .object("View")?
        .object("Slide")?
        .object("NotesPage")?
        .object("Shapes")?
        .object("Placeholders")?;
    for index in 1..=placeholders.number("Count")? {
        let placeholder = placeholders.element("Item", &[index])?;
        if placeholder.object("PlaceholderFormat")?.number("Type")? == PLACEHOLDER_BODY {
            return frame_text(&placeholder);
        }
    }
    Err(unexpected())
}

/// The text of the table cell that holds the selection. A merged cell is selected at each of the
/// positions it covers, all with the same text, so the first one will do.
fn cell_text(selection: &Object) -> Result<Vec<u16>> {
    let table = selection
        .object("ShapeRange")?
        .element("Item", &[1])?
        .object("Table")?;
    let rows = table.object("Rows")?.number("Count")?;
    let columns = table.object("Columns")?.number("Count")?;
    for row in 1..=rows {
        for column in 1..=columns {
            let cell = table.element("Cell", &[row, column])?;
            if cell.flag("Selected")? {
                return frame_text(&cell.object("Shape")?);
            }
        }
    }
    Err(unexpected())
}

fn frame_text(shape: &Object) -> Result<Vec<u16>> {
    shape.object("TextFrame")?.object("TextRange")?.text("Text")
}

/// The running PowerPoint.
fn application() -> Result<Object> {
    let class = unsafe { CLSIDFromProgID(w!("PowerPoint.Application")) }?;
    let mut unknown: Option<IUnknown> = None;
    unsafe { GetActiveObject(&class, None, &mut unknown) }?;
    let unknown = unknown.ok_or_else(unexpected)?;
    Ok(Object(unknown.cast::<IDispatch>()?))
}

fn unexpected() -> windows::core::Error {
    E_UNEXPECTED.into()
}

/// A whole number as an argument of a call.
fn argument(number: i32) -> VARIANT {
    let mut value = VARIANT::default();
    unsafe {
        let inner = &mut *value.Anonymous.Anonymous;
        inner.vt = VT_I4;
        inner.Anonymous.lVal = number;
    }
    value
}

/// An object of the object model, read through its properties.
struct Object(IDispatch);

impl Object {
    fn property(&self, name: &str) -> Result<Variant> {
        self.invoke(name, DISPATCH_PROPERTYGET, &[])
    }

    fn invoke(&self, name: &str, flags: DISPATCH_FLAGS, numbers: &[i32]) -> Result<Variant> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let names = [PCWSTR(name.as_ptr())];
        let mut id = 0;
        let mut value = Variant(VARIANT::default());
        // `Invoke` takes the arguments last first. Numbers own nothing that needs clearing.
        let mut arguments: Vec<VARIANT> = numbers.iter().rev().map(|&n| argument(n)).collect();
        let parameters = DISPPARAMS {
            rgvarg: arguments.as_mut_ptr(),
            cArgs: arguments.len() as u32,
            ..Default::default()
        };
        unsafe {
            self.0.GetIDsOfNames(
                &GUID::zeroed(),
                names.as_ptr(),
                1,
                LOCALE_USER_DEFAULT,
                &mut id,
            )?;
            self.0.Invoke(
                id,
                &GUID::zeroed(),
                LOCALE_USER_DEFAULT,
                flags,
                &parameters,
                Some(&mut value.0),
                None,
                None,
            )?;
        }
        Ok(value)
    }

    fn object(&self, name: &str) -> Result<Object> {
        Self::from_value(self.property(name)?)
    }

    /// The object that a method or an indexed property such as `Item` returns for `numbers`.
    fn element(&self, name: &str, numbers: &[i32]) -> Result<Object> {
        let flags = DISPATCH_FLAGS(DISPATCH_METHOD.0 | DISPATCH_PROPERTYGET.0);
        Self::from_value(self.invoke(name, flags, numbers)?)
    }

    fn from_value(value: Variant) -> Result<Object> {
        if value.kind() != VT_DISPATCH.0 {
            return Err(unexpected());
        }
        let object = unsafe { (*value.0.Anonymous.Anonymous.Anonymous.pdispVal).clone() };
        object.map(Object).ok_or_else(unexpected)
    }

    fn number(&self, name: &str) -> Result<i32> {
        self.property(name)?.as_i32().ok_or_else(unexpected)
    }

    fn flag(&self, name: &str) -> Result<bool> {
        self.property(name)?.as_bool().ok_or_else(unexpected)
    }

    fn text(&self, name: &str) -> Result<Vec<u16>> {
        let value = self.property(name)?;
        if value.kind() != VT_BSTR.0 {
            return Err(unexpected());
        }
        let text = unsafe { (*value.0.Anonymous.Anonymous.Anonymous.bstrVal).to_string() };
        Ok(text.encode_utf16().collect())
    }
}
