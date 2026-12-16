use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowRect, IsWindowVisible,
    SetWindowPos, ShowWindowAsync, GW_HWNDPREV, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE,
};

const CHECK_INTERVAL: Duration = Duration::from_millis(400);
const MIN_EXPOSED_THICKNESS: i32 = 8;
const FULLSCREEN_TOLERANCE: i32 = 2;
const MAX_Z_ORDER_STEPS: usize = 4_096;

#[derive(Debug, Clone, Copy)]
pub struct TaskbarInfo {
    pub hwnd: HWND,
    pub bounds: RECT,
    pub monitor: RECT,
}

#[derive(Clone)]
pub struct OverlayControl {
    pub bar_hwnd_raw: isize,
    pub left_offset_dip: Arc<AtomicI32>,
    pub enabled: Arc<AtomicBool>,
    pub dragging: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
}

pub fn find_primary_taskbar() -> Option<TaskbarInfo> {
    let class: Vec<u16> = "Shell_TrayWnd"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let hwnd = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) }.ok()?;
    if hwnd.0.is_null() {
        return None;
    }
    let bounds = window_rect(hwnd)?;
    let monitor = monitor_rect(hwnd)?;
    Some(TaskbarInfo {
        hwnd,
        bounds,
        monitor,
    })
}

pub fn compute_bar_position(
    taskbar: &TaskbarInfo,
    bar_width_px: i32,
    bar_height_px: i32,
    left_offset_px: i32,
) -> (i32, i32) {
    let tb_w = (taskbar.bounds.right - taskbar.bounds.left).max(1);
    let tb_h = (taskbar.bounds.bottom - taskbar.bounds.top).max(1);

    let max_offset = (tb_w - bar_width_px - 4).max(0);
    let clamped_offset = left_offset_px.clamp(4, max_offset);

    let x = taskbar.bounds.left + clamped_offset;
    let y = taskbar.bounds.top + ((tb_h - bar_height_px) / 2).max(0);
    (x, y)
}

pub fn snap_bar_to_taskbar(hwnd: HWND, left_offset_dip: i32) {
    let Some(tb) = find_primary_taskbar() else {
        return;
    };
    let Some(bar_rc) = window_rect(hwnd) else {
        return;
    };
    let scale = crate::ui::window_dpi_scale(hwnd);
    let bar_w = bar_rc.right - bar_rc.left;
    let bar_h = bar_rc.bottom - bar_rc.top;
    let offset_px = (left_offset_dip as f32 * scale).round() as i32;
    let (x, y) = compute_bar_position(&tb, bar_w, bar_h, offset_px);

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

pub fn spawn_overlay_watcher(ctrl: OverlayControl) {
    std::thread::spawn(move || {
        let mut hidden = false;
        while !ctrl.stop.load(Ordering::Relaxed) {
            let hwnd = HWND(ctrl.bar_hwnd_raw as *mut std::ffi::c_void);
            if hwnd.0.is_null() {
                std::thread::sleep(CHECK_INTERVAL);
                continue;
            }

            if !ctrl.enabled.load(Ordering::Relaxed) {
                if !hidden {
                    set_visible_no_activate(hwnd, false);
                    hidden = true;
                }
                std::thread::sleep(CHECK_INTERVAL);
                continue;
            }

            // Do not fight the user while dragging.
            if ctrl.dragging.load(Ordering::Relaxed) || left_button_down() {
                std::thread::sleep(CHECK_INTERVAL);
                continue;
            }

            let Some(tb) = find_primary_taskbar() else {
                std::thread::sleep(CHECK_INTERVAL);
                continue;
            };

            let foreground = unsafe { GetForegroundWindow() };
            let should_hide = is_system_fullscreen_or_game()
                || !taskbar_is_exposed(&tb)
                || foreground_covers_primary_monitor(foreground, hwnd, &tb);

            if should_hide {
                if !hidden {
                    set_visible_no_activate(hwnd, false);
                    hidden = true;
                }
            } else {
                if hidden {
                    set_visible_no_activate(hwnd, true);
                    hidden = false;
                }

                // Keep aligned to taskbar geometry (handles resolution / DPI / taskbar changes).
                if let Some(bar_rc) = window_rect(hwnd) {
                    let scale = crate::ui::window_dpi_scale(hwnd);
                    let offset_dip = ctrl.left_offset_dip.load(Ordering::Relaxed);
                    let offset_px = (offset_dip as f32 * scale).round() as i32;
                    let (target_x, target_y) = compute_bar_position(
                        &tb,
                        bar_rc.right - bar_rc.left,
                        bar_rc.bottom - bar_rc.top,
                        offset_px,
                    );
                    if (bar_rc.left - target_x).abs() > 1 || (bar_rc.top - target_y).abs() > 1 {
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                target_x,
                                target_y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                    } else if !window_is_above(hwnd, tb.hwnd) {
                        raise_without_activation(hwnd);
                    }
                }
            }

            std::thread::sleep(CHECK_INTERVAL);
        }
    });
}

fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rc = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rc).ok().map(|_| rc) }
}

fn monitor_rect(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.0.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            Some(info.rcMonitor)
        } else {
            None
        }
    }
}

fn class_name(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 96];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len > 0 {
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    } else {
        None
    }
}

fn taskbar_is_exposed(tb: &TaskbarInfo) -> bool {
    if unsafe { !IsWindowVisible(tb.hwnd).as_bool() } {
        return false;
    }
    let inter_l = tb.bounds.left.max(tb.monitor.left);
    let inter_t = tb.bounds.top.max(tb.monitor.top);
    let inter_r = tb.bounds.right.min(tb.monitor.right);
    let inter_b = tb.bounds.bottom.min(tb.monitor.bottom);
    if inter_r <= inter_l || inter_b <= inter_t {
        return false;
    }
    let w = inter_r - inter_l;
    let h = inter_b - inter_t;
    if w >= h {
        h >= MIN_EXPOSED_THICKNESS
    } else {
        w >= MIN_EXPOSED_THICKNESS
    }
}

fn is_system_fullscreen_or_game() -> bool {
    unsafe {
        if let Ok(state) = SHQueryUserNotificationState() {
            return state == QUNS_RUNNING_D3D_FULL_SCREEN
                || state == QUNS_BUSY
                || state == QUNS_PRESENTATION_MODE;
        }
    }
    false
}

fn foreground_covers_primary_monitor(fg: HWND, own: HWND, tb: &TaskbarInfo) -> bool {
    if fg.0.is_null() || fg == own || fg == tb.hwnd {
        return false;
    }
    if let Some(name) = class_name(fg) {
        if name == "Progman"
            || name == "WorkerW"
            || name == "Shell_TrayWnd"
            || name == "Shell_SecondaryTrayWnd"
            || name == "AiUsageBarPopupFlyout"
        {
            return false;
        }
    }
    let (Some(bounds), Some(monitor)) = (window_rect(fg), monitor_rect(fg)) else {
        return false;
    };
    if monitor != tb.monitor {
        return false;
    }
    bounds.left <= monitor.left + FULLSCREEN_TOLERANCE
        && bounds.top <= monitor.top + FULLSCREEN_TOLERANCE
        && bounds.right >= monitor.right - FULLSCREEN_TOLERANCE
        && bounds.bottom >= monitor.bottom - FULLSCREEN_TOLERANCE
}

fn window_is_above(upper: HWND, lower: HWND) -> bool {
    let mut cur = unsafe { GetWindow(lower, GW_HWNDPREV) }.unwrap_or_default();
    for _ in 0..MAX_Z_ORDER_STEPS {
        if cur.0.is_null() {
            return false;
        }
        if cur == upper {
            return true;
        }
        cur = unsafe { GetWindow(cur, GW_HWNDPREV) }.unwrap_or_default();
    }
    false
}

fn left_button_down() -> bool {
    unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) < 0 }
}

fn set_visible_no_activate(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindowAsync(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

fn raise_without_activation(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}
