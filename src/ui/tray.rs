use crate::ui::{to_wide, WM_APP_TRAY};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, HICON, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_NULL,
};

const TRAY_UID: u32 = 1001;

const CMD_REFRESH: u32 = 101;
const CMD_TOGGLE_BAR: u32 = 102;
const CMD_TOGGLE_USED: u32 = 103;
const CMD_TOGGLE_LOCK: u32 = 104;
const CMD_TOGGLE_DEMO: u32 = 105;
const CMD_TOGGLE_AUTOSTART: u32 = 106;
const CMD_EXIT: u32 = 107;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Refresh,
    ToggleTaskbarBar,
    ToggleShowUsed,
    ToggleLock,
    ToggleDemo,
    ToggleAutostart,
    Exit,
}

fn default_icon() -> HICON {
    unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() }
}

fn copy_tip(dest: &mut [u16; 128], text: &str) {
    dest.fill(0);
    for (dst, src) in dest.iter_mut().take(127).zip(text.encode_utf16()) {
        *dst = src;
    }
}

pub fn add_tray_icon(hwnd: HWND, tooltip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: default_icon(),
        ..Default::default()
    };
    copy_tip(&mut nid.szTip, tooltip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

pub fn update_tray_tooltip(hwnd: HWND, tooltip: &str) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    copy_tip(&mut nid.szTip, tooltip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

pub fn remove_tray_icon(hwnd: HWND) {
    let nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_UID,
        ..Default::default()
    };
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn show_context_menu(
    hwnd: HWND,
    show_bar: bool,
    show_used: bool,
    locked: bool,
    demo_mode: bool,
    autostart: bool,
) -> Option<MenuAction> {
    unsafe {
        let hmenu = CreatePopupMenu().ok()?;

        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_REFRESH as usize,
            PCWSTR(to_wide("Refresh Now").as_ptr()),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_bar { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_BAR as usize,
            PCWSTR(to_wide("Show Taskbar Bar").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_used { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_USED as usize,
            PCWSTR(to_wide("Show Used % (instead of Remaining %)").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if locked { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_LOCK as usize,
            PCWSTR(to_wide("Lock Taskbar Position").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if demo_mode { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_DEMO as usize,
            PCWSTR(to_wide("Demo Data Mode").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_AUTOSTART as usize,
            PCWSTR(to_wide("Launch at Startup").as_ptr()),
        );

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_EXIT as usize,
            PCWSTR(to_wide("Exit").as_ptr()),
        );

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);

        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);

        match cmd.0 as u32 {
            CMD_REFRESH => Some(MenuAction::Refresh),
            CMD_TOGGLE_BAR => Some(MenuAction::ToggleTaskbarBar),
            CMD_TOGGLE_USED => Some(MenuAction::ToggleShowUsed),
            CMD_TOGGLE_LOCK => Some(MenuAction::ToggleLock),
            CMD_TOGGLE_DEMO => Some(MenuAction::ToggleDemo),
            CMD_TOGGLE_AUTOSTART => Some(MenuAction::ToggleAutostart),
            CMD_EXIT => Some(MenuAction::Exit),
            _ => None,
        }
    }
}
