//! The tray icon and the hidden window that owns it. The window also receives the closures that
//! other threads post to the UI thread.
//!
//! When the sensitive information filter masks something or stops a request, a small check sits under the third
//! dot for a few seconds, whatever the dots show (see `tray_status`). The check is black on a
//! light taskbar and white on a dark one; the icon is drawn again when the theme changes.

use crate::app;
use crate::field::FieldReader;
use crate::overlay_logic::{
    add_mask_badge, badge_color, tray_icon_pixels_colored, DOTS_FRAME_MS, MASK_BADGE_MS,
};
use crate::presentation::fit_tooltip;
use crate::tray_status::{light_taskbar, FilterAction, MaskBadge, Tracker, TrayStatus, TrayTexts};
use crate::ui::Ui;
use crate::ui::WM_RUN;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Instant;
use tsuzuki_core::{ActivityKind, Notice};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, KillTimer,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetTimer, HICON, ICONINFO,
    SM_CXSMICON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_DESTROY, WM_RBUTTONUP, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSW,
};

/// Tray icon callback message.
const WM_TRAY: u32 = WM_APP + 1;
const TRAY_ID: u32 = 1;
const ANIMATION_TIMER: usize = 1;
const BADGE_TIMER: usize = 2;

struct TrayState {
    window: HWND,
    icon: Rc<TrayIcon>,
    taskbar_created: u32,
    tooltip: String,
    size: i32,
    /// When the hopping dots started, while a prediction is pending.
    animating: Option<Instant>,
    /// The dots' colors, which show the status.
    colors: [u32; 3],
    /// The check that says the filter has just masked something or stopped a request.
    badge: MaskBadge,
    /// Whether a password manager, a private window or a password field holds completion back,
    /// which keeps the check shown for as long as it lasts.
    held: bool,
    /// Whether the taskbar is light, which makes the check black instead of white.
    light: bool,
}

struct TrayIcon(HICON);

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

thread_local! {
    static TRAY: RefCell<Option<TrayState>> = const { RefCell::new(None) };
}

/// What the tray icon says, shared by every thread that learns about a change.
struct Status {
    ui: Arc<Ui>,
    texts: TrayTexts,
    tracker: Tracker,
    published: Option<(TrayStatus, String, bool)>,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

/// Starts following the status. Call before the first report; reports before it are dropped.
pub fn init_status(ui: Arc<Ui>, texts: TrayTexts, paused: bool) {
    *lock_status() = Some(Status {
        ui,
        texts,
        tracker: Tracker::new(paused),
        published: None,
    });
}

/// The tooltip and status to start with.
pub fn initial_status() -> (TrayStatus, String) {
    match lock_status().as_ref() {
        Some(status) => (
            status.tracker.status(),
            status.tracker.tooltip(&status.texts),
        ),
        None => (TrayStatus::Active, "Tsuzuki".to_owned()),
    }
}

fn lock_status() -> std::sync::MutexGuard<'static, Option<Status>> {
    STATUS.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Updates the tracker and shows the result in the tray. Any thread.
fn report(change: impl FnOnce(&mut Tracker)) {
    let mut guard = lock_status();
    let Some(status) = guard.as_mut() else { return };
    change(&mut status.tracker);
    let published = (
        status.tracker.status(),
        status.tracker.tooltip(&status.texts),
        status.tracker.held_back().is_some(),
    );
    if status.published.as_ref() != Some(&published) {
        status.published = Some(published.clone());
        status
            .ui
            .post(move || set_status(published.0, &published.1, published.2));
    }
}

/// Watches focus on a separate COM thread so a slow accessibility provider cannot delay input.
pub fn watch_input() -> impl Fn(ActivityKind) + Send + 'static {
    let (probe, requests) = mpsc::sync_channel(1);
    if let Err(error) = thread::Builder::new()
        .name("tsuzuki-tray-focus".into())
        .spawn(move || {
            let reader = match FieldReader::new() {
                Ok(reader) => reader,
                Err(error) => {
                    log::info!("tray input focus cannot be checked: {error}");
                    return;
                }
            };
            while requests.recv().is_ok() {
                let revision = lock_status()
                    .as_ref()
                    .map(|status| status.tracker.focus_revision());
                let Some(revision) = revision else { break };
                let (focused, held) = reader.has_writable_focus();
                report(|tracker| {
                    tracker.set_field_focused(revision, focused);
                    tracker.set_held_back(revision, held);
                });
            }
        })
    {
        log::info!("tray focus watcher could not start: {error}");
    }
    let observe = move |kind| match kind {
        ActivityKind::Input => report(|tracker| tracker.set_keyboard_last(true)),
        ActivityKind::CaretMoved => report(|tracker| tracker.set_keyboard_last(false)),
        ActivityKind::TitleChanged => {}
        ActivityKind::FocusChanged => {
            report(Tracker::focus_changed);
            // A queued wake reads the latest focus revision, so one is enough.
            let _ = probe.try_send(());
        }
    };
    observe(ActivityKind::FocusChanged);
    observe
}

pub fn report_prediction_checking() {
    report(Tracker::prediction_checking);
}

pub fn report_prediction_scheduled() {
    report(Tracker::prediction_scheduled);
}

pub fn report_prediction_started() {
    report(Tracker::prediction_started);
}

pub fn report_prediction_skipped() {
    report(Tracker::prediction_skipped);
}

/// The user paused or resumed completion.
pub fn report_paused(paused: bool) {
    report(|tracker| tracker.set_paused(paused));
}

/// The sensitive information filter masked something, or stopped the request. The tooltip
/// keeps the time and what it did; the icon carries the check for a few seconds.
pub fn report_filtered(action: FilterAction) {
    let time = chrono::Local::now().format("%H:%M").to_string();
    report(|tracker| tracker.filtered(&time, action));
    let ui = lock_status().as_ref().map(|status| status.ui.clone());
    if let Some(ui) = ui {
        ui.post(show_mask_badge);
    }
}

/// Shows the check, or keeps it for the full time again. Call on the UI thread.
fn show_mask_badge() {
    let Some((window, update)) = TRAY.with(|tray| {
        let mut tray = tray.try_borrow_mut().ok()?;
        let state = tray.as_mut()?;
        let was_shown = state.badge.shown();
        state.badge.show(Instant::now());
        let window = state.window;
        let update = if was_shown {
            None
        } else {
            redraw(state, elapsed(state))
        };
        Some((window, update))
    }) else {
        return;
    };
    // Setting a timer again with the same id restarts it.
    unsafe {
        SetTimer(Some(window), BADGE_TIMER, MASK_BADGE_MS, None);
    }
    send_update(update);
}

/// Takes the badge away once its time is up. Call on the UI thread.
fn expire_mask_badge() {
    let Some((window, timer, update)) = TRAY.with(|tray| {
        let mut tray = tray.try_borrow_mut().ok()?;
        let state = tray.as_mut()?;
        let now = Instant::now();
        let window = state.window;
        let (timer, update) = if state.badge.expire(now) {
            (None, redraw(state, elapsed(state)))
        } else {
            // The timer may have come early.
            let timer = state
                .badge
                .remaining(now)
                .map(|rest| rest.as_millis().clamp(1, u128::from(MASK_BADGE_MS)) as u32);
            (timer, None)
        };
        Some((window, timer, update))
    }) else {
        return;
    };
    unsafe {
        if let Some(rest) = timer {
            SetTimer(Some(window), BADGE_TIMER, rest, None);
        } else {
            let _ = KillTimer(Some(window), BADGE_TIMER);
        }
    }
    send_update(update);
}

/// Seconds into the hopping dots, or 0 at rest.
fn elapsed(state: &TrayState) -> f64 {
    state
        .animating
        .map_or(0.0, |start| start.elapsed().as_secs_f64())
}

/// The core told the shell something.
pub fn report_notice(notice: &Notice) {
    report(|tracker| tracker.notice(notice));
}

pub fn needs_chatgpt_verification() -> bool {
    lock_status()
        .as_ref()
        .is_some_and(|status| status.tracker.needs_chatgpt_verification())
}

/// A test confirmed that ChatGPT inference works.
pub fn report_chatgpt_verified() {
    report(Tracker::chatgpt_verified);
}

/// The connection check with new settings succeeded, so earlier problems no longer apply.
pub fn report_connection_verified() {
    report(Tracker::connection_verified);
}

/// A suggestion came, so the service works.
pub fn report_success() {
    report(Tracker::succeeded);
}

/// Shows the status as the dots' colors and the tooltip, with the check while completion is
/// `held` back for privacy. Call on the UI thread.
pub fn set_status(status: TrayStatus, tooltip: &str, held: bool) {
    let update = TRAY.with(|tray| {
        let mut tray = tray.try_borrow_mut().ok()?;
        let state = tray.as_mut()?;
        let colors = status.dot_colors();
        let tooltip = fit_tooltip(tooltip);
        if state.colors == colors && state.tooltip == tooltip && state.held == held {
            return None;
        }
        state.tooltip = tooltip;
        if state.colors != colors || state.held != held {
            state.colors = colors;
            state.held = held;
            redraw(state, elapsed(state))
        } else {
            Some(TrayNotice::new(state))
        }
    });
    send_update(update);
}

/// Creates the hidden window and adds the tray icon. Call on the UI thread.
pub fn create(status: TrayStatus, tooltip: &str) -> windows::core::Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: module.into(),
            lpszClassName: w!("Tsuzuki.Tray"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // A top-level window that is never shown, so that it also gets the broadcast message
        // that announces a restarted taskbar.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("Tsuzuki.Tray"),
            w!("Tsuzuki"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let dpi = GetDpiForSystem();
        let size = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
        let colors = status.dot_colors();
        let icon = dots_icon(size, 0.0, colors, None)?;
        let state = TrayState {
            window,
            icon: Rc::new(TrayIcon(icon)),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            tooltip: fit_tooltip(tooltip),
            size,
            animating: None,
            colors,
            badge: MaskBadge::default(),
            held: false,
            light: read_light_taskbar(),
        };
        let notice = TrayNotice::new(&state);
        // Drop any earlier state after the borrow ends.
        let stored = TRAY.with(|tray| {
            tray.try_borrow_mut()
                .map(|mut slot| slot.replace(state))
                .map_err(|_| ())
        });
        match stored {
            Ok(earlier) => drop(earlier),
            Err(()) => {
                log::error!("could not store the tray state: it is in use");
                let _ = DestroyWindow(window);
                return Err(windows::core::Error::from_hresult(
                    windows::Win32::Foundation::E_FAIL,
                ));
            }
        }
        notice.send(NIM_ADD);
        Ok(window)
    }
}

/// Removes the tray icon and destroys the window.
pub fn destroy() {
    // DestroyWindow synchronously calls window_proc, which can read TRAY.
    // Release the RefCell borrow before invoking any Win32 cleanup.
    let state = TRAY.with(|tray| tray.try_borrow_mut().ok().and_then(|mut slot| slot.take()));
    if let Some(state) = state {
        TrayNotice::new(&state).send(NIM_DELETE);
        unsafe {
            let _ = DestroyWindow(state.window);
        }
    }
}

/// Changes the tooltip. Call on the UI thread.
pub fn set_tooltip(text: &str) {
    let update = TRAY.with(|tray| {
        let mut tray = tray.try_borrow_mut().ok()?;
        let state = tray.as_mut()?;
        let text = fit_tooltip(text);
        if state.tooltip == text {
            return None;
        }
        state.tooltip = text;
        Some(TrayNotice::new(state))
    });
    send_update(update);
}

/// Starts or stops the hopping dots, which show that a prediction is pending. Call on the UI
/// thread.
pub fn set_animating(on: bool) {
    let Some((window, update)) = TRAY.with(|tray| {
        let mut tray = tray.try_borrow_mut().ok()?;
        let state = tray.as_mut()?;
        if on == state.animating.is_some() {
            return None;
        }
        state.animating = on.then(Instant::now);
        let window = state.window;
        Some((window, if on { None } else { redraw(state, 0.0) }))
    }) else {
        return;
    };
    unsafe {
        if on {
            SetTimer(Some(window), ANIMATION_TIMER, DOTS_FRAME_MS, None);
        } else {
            let _ = KillTimer(Some(window), ANIMATION_TIMER);
        }
    }
    send_update(update);
}

/// Builds a new icon and captures the notification without calling the shell.
fn redraw(state: &mut TrayState, elapsed: f64) -> Option<TrayNotice> {
    let badge = (state.badge.shown() || state.held).then(|| badge_color(state.light));
    state.icon = Rc::new(TrayIcon(
        dots_icon(state.size, elapsed, state.colors, badge).ok()?,
    ));
    Some(TrayNotice::new(state))
}

/// Owns the icon until the shell call returns, even if that call dispatches a message that
/// replaces the icon or destroys the window. No tray state can be borrowed during send.
struct TrayNotice {
    data: NOTIFYICONDATAW,
    _icon: Rc<TrayIcon>,
}

impl TrayNotice {
    fn new(state: &TrayState) -> Self {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: state.window,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: state.icon.0,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(state.tooltip.encode_utf16()) {
            *slot = unit;
        }
        Self {
            data,
            _icon: Rc::clone(&state.icon),
        }
    }

    fn send(self, command: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
        unsafe {
            let _ = Shell_NotifyIconW(command, &self.data);
        }
    }
}

fn send_update(update: Option<TrayNotice>) {
    if let Some(update) = update {
        update.send(NIM_MODIFY);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A panic must not unwind into Windows, where it aborts the process.
    crate::ui::guarded(
        "the tray window procedure",
        || unsafe { DefWindowProcW(window, message, wparam, lparam) },
        || unsafe { dispatch(window, message, wparam, lparam) },
    )
}

unsafe fn dispatch(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_RUN => {
            app::drain_ui();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == ANIMATION_TIMER => {
            let update = TRAY.with(|tray| {
                let mut tray = tray.try_borrow_mut().ok()?;
                let state = tray.as_mut()?;
                let start = state.animating?;
                redraw(state, start.elapsed().as_secs_f64())
            });
            send_update(update);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == BADGE_TIMER => {
            expire_mask_badge();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // The taskbar may have turned light or dark; the check follows it.
            let light = read_light_taskbar();
            let update = TRAY.with(|tray| {
                let mut tray = tray.try_borrow_mut().ok()?;
                let state = tray.as_mut()?;
                if light == state.light {
                    return None;
                }
                state.light = light;
                if state.badge.shown() || state.held {
                    redraw(state, elapsed(state))
                } else {
                    None
                }
            });
            send_update(update);
            DefWindowProcW(window, message, wparam, lparam)
        }
        WM_TRAY => {
            if (lparam.0 as u32 & 0xffff) == WM_RBUTTONUP {
                app::show_menu(window);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            // Add the icon again after Explorer restarts.
            let restarted = TRAY.with(|tray| {
                tray.try_borrow()
                    .ok()?
                    .as_ref()
                    .filter(|state| state.taskbar_created == message)
                    .map(TrayNotice::new)
            });
            if let Some(restarted) = restarted {
                restarted.send(NIM_ADD);
                return LRESULT(0);
            }
            DefWindowProcW(window, message, wparam, lparam)
        }
    }
}

/// The tray icon: the pending dots, without a speech bubble, so that they fill the small icon,
/// and the check in the color `badge` when it is set.
fn dots_icon(
    size: i32,
    elapsed: f64,
    colors: [u32; 3],
    badge: Option<u32>,
) -> windows::core::Result<HICON> {
    let size = size.max(16);
    let pixels = icon_pixels(size as usize, elapsed, colors, badge);
    unsafe {
        let color = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr().cast()));
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO {
            fIcon: true.into(),
            hbmMask: mask,
            hbmColor: color,
            ..Default::default()
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon
    }
}

fn icon_pixels(size: usize, elapsed: f64, colors: [u32; 3], badge: Option<u32>) -> Vec<u32> {
    let mut pixels = tray_icon_pixels_colored(size, elapsed, colors);
    if let Some(color) = badge {
        add_mask_badge(&mut pixels, size, color);
    }
    pixels
}

/// A still frame for the setup guide, drawn with the same pixels as the tray icon.
pub fn guide_icon(path: &str) -> Option<String> {
    use std::fmt::Write as _;

    let (status, badge) = match path {
        "/tray/active.svg" => (TrayStatus::Active, None),
        "/tray/waiting.svg" => (TrayStatus::WaitingForKey, None),
        "/tray/masked-light.svg" => (TrayStatus::Active, Some(badge_color(true))),
        "/tray/masked-dark.svg" => (TrayStatus::Active, Some(badge_color(false))),
        _ => return None,
    };
    const SIZE: usize = 24;
    let pixels = icon_pixels(SIZE, 0.0, status.dot_colors(), badge);
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}" shape-rendering="crispEdges">"#
    );
    for (index, pixel) in pixels.into_iter().enumerate() {
        let alpha = pixel >> 24;
        if alpha == 0 {
            continue;
        }
        // The Windows bitmap uses premultiplied channels, while SVG needs unassociated RGB.
        let channel = |shift: u32| (((pixel >> shift & 255) * 255 + alpha / 2) / alpha).min(255);
        let rgb = channel(16) << 16 | channel(8) << 8 | channel(0);
        let x = index % SIZE;
        let y = index / SIZE;
        let opacity = f64::from(alpha) / 255.0;
        let _ = write!(
            svg,
            r##"<rect x="{x}" y="{y}" width="1" height="1" fill="#{rgb:06x}" fill-opacity="{opacity:.4}"/>"##
        );
    }
    svg.push_str("</svg>");
    Some(svg)
}

/// Whether the taskbar is light now, from the user's personalization settings.
fn read_light_taskbar() -> bool {
    const PERSONALIZE: PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    const ACCENT: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent");
    unsafe {
        light_taskbar(
            read_dword(PERSONALIZE, w!("SystemUsesLightTheme")),
            read_dword(PERSONALIZE, w!("ColorPrevalence")),
            read_dword(ACCENT, w!("AccentColorMenu")),
        )
    }
}

/// Whether Windows itself (the taskbar, Start, notifications) uses the light theme.
pub fn system_light_theme() -> bool {
    const PERSONALIZE: PCWSTR =
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    unsafe { read_dword(PERSONALIZE, w!("SystemUsesLightTheme")) == Some(1) }
}

unsafe fn read_dword(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = RegGetValueW(
        HKEY_CURRENT_USER,
        key,
        name,
        RRF_RT_REG_DWORD,
        None,
        Some((&mut value as *mut u32).cast()),
        Some(&mut size),
    );
    (status == ERROR_SUCCESS).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    #[test]
    fn tray_notice_keeps_the_icon_alive_across_replacement_and_shutdown() {
        create(TrayStatus::Active, "Tsuzuki update test").expect("create a native tray window");
        let first = TRAY.with(|tray| TrayNotice::new(tray.borrow().as_ref().unwrap()));
        assert_eq!(Rc::strong_count(&first._icon), 2);

        set_animating(true);
        set_animating(false); // Redraws and replaces the icon.
        let current = TRAY.with(|tray| TrayNotice::new(tray.borrow().as_ref().unwrap()));
        let replaced = !Rc::ptr_eq(&first._icon, &current._icon);
        destroy();

        assert!(replaced);
        assert_eq!(Rc::strong_count(&first._icon), 1);
        assert_eq!(Rc::strong_count(&current._icon), 1);
    }

    #[test]
    fn a_busy_tray_state_does_not_take_the_process_down() {
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_SETTINGCHANGE};

        let window = create(TrayStatus::Active, "Tsuzuki busy test")
            .expect("create a native tray window");
        // Hold the state the way a nested callback would, then deliver messages that read it.
        TRAY.with(|tray| {
            let _busy = tray.borrow_mut();
            unsafe {
                SendMessageW(window, WM_SETTINGCHANGE, None, None);
                SendMessageW(window, WM_TIMER, Some(WPARAM(ANIMATION_TIMER)), None);
                SendMessageW(window, WM_TIMER, Some(WPARAM(BADGE_TIMER)), None);
                SendMessageW(window, WM_APP + 77, None, None);
            }
            set_tooltip("busy");
            set_animating(true);
            set_animating(false);
            report_paused(true);
            destroy(); // Cannot take the state; must not panic.
        });
        assert!(TRAY.with(|tray| tray.borrow().is_some()));
        destroy();
        assert!(TRAY.with(|tray| tray.borrow().is_none()));
    }

    #[test]
    fn destroys_the_tray_window_without_holding_its_state_borrow() {
        let window = create(TrayStatus::Active, "Tsuzuki shutdown test")
            .expect("create a native tray window");
        assert!(unsafe { IsWindow(Some(window)) }.as_bool());

        // Destruction dispatches WM_NCDESTROY to the real window proc.
        destroy();

        assert!(!unsafe { IsWindow(Some(window)) }.as_bool());
        assert!(TRAY.with(|tray| tray.borrow().is_none()));
        destroy();
    }
}
