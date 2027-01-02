//! Windows desktop integration: the tray icon, hiding the window to the
//! tray and back, and keeping one running copy per settings file.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem},
};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, IsIconic, IsWindowVisible, SW_HIDE, SW_RESTORE, SW_SHOW,
    SetForegroundWindow, ShowWindow,
};
use windows::core::HSTRING;

/// What the tray asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Quit,
}

/// The notification-area icon with its 열기 / 종료 menu. Must be made on
/// the UI thread, whose message loop drives it.
pub struct Tray {
    _icon: TrayIcon,
    open: MenuId,
    quit: MenuId,
}

impl Tray {
    pub fn new() -> Result<Self, String> {
        // The app icon build.rs embeds as resource 1.
        let icon = Icon::from_resource(1, None).map_err(|e| e.to_string())?;
        let open = MenuItem::new("열기", true, None);
        let quit = MenuItem::new("종료", true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit])
            .map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip("crewcam")
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            _icon: tray,
            open: open.id().clone(),
            quit: quit.id().clone(),
        })
    }

    /// The latest request from the icon or its menu, if any.
    pub fn poll(&self) -> Option<TrayAction> {
        let mut action = None;
        while let Ok(e) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } = e
            {
                action = Some(TrayAction::Open);
            }
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            if e.id == self.quit {
                return Some(TrayAction::Quit);
            }
            if e.id == self.open {
                action = Some(TrayAction::Open);
            }
        }
        action
    }
}

/// Hides the window; it stays alive and keeps sending.
pub fn hide(hwnd: isize) {
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), SW_HIDE);
    }
}

/// Whether the window is on the desktop: neither hidden nor minimized.
pub fn in_sight(hwnd: isize) -> bool {
    let h = HWND(hwnd as *mut _);
    unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }
}

/// Brings the window back in front, restored if it was minimized.
pub fn show(hwnd: isize) {
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = ShowWindow(
            h,
            if IsIconic(h).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = SetForegroundWindow(h);
    }
}

/// Whether this is the only copy running on its settings file.
pub enum Instance {
    /// It is; `ShowRequests` reports when another copy asked for the window.
    First(ShowRequests),
    /// Another copy already runs and was asked to show itself.
    Other,
}

/// Set when a second copy was started and wants the running one shown.
pub struct ShowRequests(Arc<AtomicBool>);

impl ShowRequests {
    pub fn take(&self) -> bool {
        self.0.swap(false, Ordering::Relaxed)
    }
}

/// Claims `key` (see [`crate::state::instance_key`]). If another copy holds
/// it, wakes that copy instead so a second start just shows the first.
pub fn single_instance(key: &str) -> Instance {
    let mutex = HSTRING::from(format!("Local\\crewcam-{key}"));
    let event = HSTRING::from(format!("Local\\crewcam-{key}-show"));
    unsafe {
        // Never closed: the mutex is held for as long as the process runs.
        let held = CreateMutexW(None, true, &mutex);
        let taken = held.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS;
        if taken {
            if let Ok(e) = OpenEventW(EVENT_MODIFY_STATE, false, &event) {
                // Let the running copy come to the front: this one was just
                // started by the user, so it may hand that right over.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = SetEvent(e);
            }
            return Instance::Other;
        }
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(e) = CreateEventW(None, false, false, &event) {
            let raw = e.0 as isize;
            let f = flag.clone();
            let _ = std::thread::Builder::new()
                .name("show-requests".into())
                .spawn(move || {
                    let e = HANDLE(raw as *mut _);
                    loop {
                        WaitForSingleObject(e, INFINITE);
                        f.store(true, Ordering::Relaxed);
                    }
                });
        }
        Instance::First(ShowRequests(flag))
    }
}

/// The native handle of a GPUI window, for hiding and showing it.
pub fn hwnd(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}
