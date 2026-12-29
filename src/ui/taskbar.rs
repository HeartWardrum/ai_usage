use crate::ui::{WM_APP_FOREGROUND_CHANGED, WM_APP_FULLSCREEN_ENDED};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SetWindowPos, ShowWindowAsync,
    EVENT_OBJECT_REORDER, EVENT_SYSTEM_CAPTUREEND, EVENT_SYSTEM_CAPTURESTART,
    EVENT_SYSTEM_FOREGROUND, GW_HWNDPREV, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SW_HIDE, SW_SHOWNOACTIVATE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

const CHECK_INTERVAL: Duration = Duration::from_millis(250);
const MIN_EXPOSED_THICKNESS: i32 = 8;
const FULLSCREEN_TOLERANCE: i32 = 2;
const MAX_Z_ORDER_STEPS: usize = 4_096;

static HOOK_BAR_HWND: AtomicIsize = AtomicIsize::new(0);
static HOOK_BAR_HIDDEN: AtomicBool = AtomicBool::new(false);
static HOOK_BAR_ENABLED: AtomicBool = AtomicBool::new(true);

pub struct ZOrderHooks {
    hooks: Vec<HWINEVENTHOOK>,
}

impl ZOrderHooks {
    /// Install out-of-context WinEvent hooks on the UI thread to immediately
    /// restore our overlay bar above `Shell_TrayWnd` whenever the user clicks
    /// the taskbar, Start button, or switches windows (eliminating 400ms flicker).
    pub fn install(bar_hwnd: HWND, enabled: bool) -> Self {
        HOOK_BAR_HWND.store(bar_hwnd.0 as isize, Ordering::SeqCst);
        HOOK_BAR_ENABLED.store(enabled, Ordering::SeqCst);
        HOOK_BAR_HIDDEN.store(false, Ordering::SeqCst);

        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        let mut hooks = Vec::new();
        let ranges = [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTUREEND),
            (EVENT_OBJECT_REORDER, EVENT_OBJECT_REORDER),
        ];
        unsafe {
            for (min_ev, max_ev) in ranges {
                let h = SetWinEventHook(min_ev, max_ev, None, Some(win_event_proc), 0, 0, flags);
                if !h.0.is_null() {
                    hooks.push(h);
                }
            }
        }
        Self { hooks }
    }
}

impl Drop for ZOrderHooks {
    fn drop(&mut self) {
        HOOK_BAR_HWND.store(0, Ordering::SeqCst);
        unsafe {
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForegroundTarget {
    Antigravity,
    Codex,
    /// Our own UI / taskbar / popup menu — keep current foreground provider unchanged.
    SelfUi,
    Other,
}

/// Classify the current foreground window for desktop-app auto-follow mode.
pub fn classify_foreground_window(fg: HWND) -> ForegroundTarget {
    if fg.0.is_null() {
        return ForegroundTarget::Other;
    }

    let mut pid: u32 = 0;
    unsafe {
        let _ = GetWindowThreadProcessId(fg, Some(&mut pid));
    }
    if pid == 0 {
        return ForegroundTarget::Other;
    }
    if pid == std::process::id() {
        return ForegroundTarget::SelfUi;
    }

    if let Some(cls) = class_name(fg) {
        if cls == "#32768"
            || cls == "Shell_TrayWnd"
            || cls == "Shell_SecondaryTrayWnd"
            || cls == "NotifyIconOverflowWindow"
            || cls == "TopLevelWindowForOverflowXamlIsland"
        {
            return ForegroundTarget::SelfUi;
        }
        if cls == "Progman" || cls == "WorkerW" {
            return ForegroundTarget::Other;
        }
    }

    let Some(path) = query_process_image_path(pid) else {
        return ForegroundTarget::Other;
    };
    classify_desktop_exe_path(&path)
}

fn classify_desktop_exe_path(path: &str) -> ForegroundTarget {
    let lower = path.to_lowercase();
    let file_name = lower
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(lower.as_str());

    if file_name == "antigravity.exe" || file_name.starts_with("antigravity ") {
        return ForegroundTarget::Antigravity;
    }
    if file_name == "codex.exe"
        || (file_name == "chatgpt.exe" && lower.contains("openai.codex"))
    {
        return ForegroundTarget::Codex;
    }
    ForegroundTarget::Other
}

fn query_process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    // For EVENT_OBJECT_REORDER, only react to top-level window reordering (OBJID_WINDOW == 0).
    if event == EVENT_OBJECT_REORDER && id_object != 0 {
        return;
    }
    let bar_raw = HOOK_BAR_HWND.load(Ordering::Relaxed);
    if bar_raw == 0 {
        return;
    }
    let bar_hwnd = HWND(bar_raw as *mut std::ffi::c_void);

    // Notify the bar window immediately whenever the foreground window changes
    // so auto-follow mode can switch/show/hide with zero polling delay.
    if event == EVENT_SYSTEM_FOREGROUND {
        let _ = PostMessageW(bar_hwnd, WM_APP_FOREGROUND_CHANGED, WPARAM(0), LPARAM(0));
    }

    if !HOOK_BAR_ENABLED.load(Ordering::Relaxed) || HOOK_BAR_HIDDEN.load(Ordering::Relaxed) {
        return;
    }
    if hwnd == bar_hwnd || !IsWindowVisible(bar_hwnd).as_bool() {
        return;
    }
    let Some(tb) = find_primary_taskbar() else {
        return;
    };
    if !window_is_above(bar_hwnd, tb.hwnd) {
        raise_without_activation(bar_hwnd);
    }
}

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
    pub follow_visible: Arc<AtomicBool>,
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

            let enabled =
                ctrl.enabled.load(Ordering::Relaxed) && ctrl.follow_visible.load(Ordering::Relaxed);
            HOOK_BAR_ENABLED.store(enabled, Ordering::Relaxed);
            if !enabled {
                if !hidden {
                    set_visible_no_activate(hwnd, false);
                    hidden = true;
                    HOOK_BAR_HIDDEN.store(true, Ordering::Relaxed);
                }
                std::thread::sleep(CHECK_INTERVAL);
                continue;
            }

            // Do not fight the user while dragging our own bar.
            if ctrl.dragging.load(Ordering::Relaxed) {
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
                    HOOK_BAR_HIDDEN.store(true, Ordering::Relaxed);
                }
            } else {
                if hidden {
                    set_visible_no_activate(hwnd, true);
                    hidden = false;
                    HOOK_BAR_HIDDEN.store(false, Ordering::Relaxed);
                    unsafe {
                        let _ = PostMessageW(hwnd, WM_APP_FULLSCREEN_ENDED, WPARAM(0), LPARAM(0));
                    }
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

pub fn is_fullscreen_active(own_hwnd: HWND) -> bool {
    if is_system_fullscreen_or_game() {
        return true;
    }
    let Some(tb) = find_primary_taskbar() else {
        return false;
    };
    let fg = unsafe { GetForegroundWindow() };
    !taskbar_is_exposed(&tb) || foreground_covers_primary_monitor(fg, own_hwnd, &tb)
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
            || name == "Windows.UI.Core.CoreWindow"
            || name == "XamlExplorerHostIslandWindow"
            || name == "NotifyIconOverflowWindow"
            || name == "TopLevelWindowForOverflowXamlIsland"
            || name == "AiUsageBarPopupFlyout"
            || name == "AiUsageBarSetupGuide"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_desktop_exe_paths() {
        assert_eq!(
            classify_desktop_exe_path(
                r"C:\Users\th952\AppData\Local\Programs\antigravity\Antigravity.exe"
            ),
            ForegroundTarget::Antigravity
        );
        assert_eq!(
            classify_desktop_exe_path(r"D:\tool\Antigravity IDE\Antigravity IDE.exe"),
            ForegroundTarget::Antigravity
        );
        assert_eq!(
            classify_desktop_exe_path(
                r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1218.14179.0_x64__2p2nqsd0c76g0\app\Codex.exe"
            ),
            ForegroundTarget::Codex
        );
        assert_eq!(
            classify_desktop_exe_path(
                r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1218.14179.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe"
            ),
            ForegroundTarget::Codex
        );
        assert_eq!(
            classify_desktop_exe_path(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            ForegroundTarget::Other
        );
        assert_eq!(
            classify_desktop_exe_path(
                r"C:\Program Files\WindowsApps\OpenAI.ChatGPT_1.0\app\ChatGPT.exe"
            ),
            ForegroundTarget::Other
        );
    }
}
