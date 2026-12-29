use crate::ui::{to_wide, WM_APP_TRAY};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    LoadIconW, PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, IDI_APPLICATION,
    MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_RETURNCMD, WM_NULL,
};

const TRAY_UID: u32 = 1001;

const CMD_REFRESH: u32 = 101;
const CMD_TOGGLE_BAR: u32 = 102;
const CMD_TOGGLE_USED: u32 = 103;
const CMD_TOGGLE_LOCK: u32 = 104;
const CMD_TOGGLE_DEMO: u32 = 105;
const CMD_TOGGLE_AUTOSTART: u32 = 106;
const CMD_EXIT: u32 = 107;
const CMD_OPEN_SETUP: u32 = 108;
const CMD_TOGGLE_AG: u32 = 109;
const CMD_TOGGLE_CX: u32 = 110;
const CMD_TOGGLE_FOLLOW: u32 = 111;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    Refresh,
    OpenSetupGuide,
    ToggleTaskbarBar,
    ToggleFollowForeground,
    ToggleAntigravity,
    ToggleCodex,
    ToggleShowUsed,
    ToggleLock,
    ToggleDemo,
    ToggleAutostart,
    Exit,
}

static CUSTOM_TRAY_ICON: AtomicIsize = AtomicIsize::new(0);

fn get_or_create_app_icon() -> HICON {
    let existing = CUSTOM_TRAY_ICON.load(Ordering::Relaxed);
    if existing != 0 {
        return HICON(existing as *mut std::ffi::c_void);
    }
    if let Some(icon) = create_custom_tray_icon() {
        CUSTOM_TRAY_ICON.store(icon.0 as isize, Ordering::SeqCst);
        return icon;
    }
    unsafe { LoadIconW(None, IDI_APPLICATION).unwrap_or_default() }
}

/// Render a 32x32 4x-supersampled ARGB tray icon:
/// - Win11 dark-slate rounded tile with subtle cyan rim (crisp on both dark & light taskbars)
/// - 3-cell segmented battery in Antigravity-blue -> teal -> Codex-emerald gradient
/// - Bright 4-point AI star sparkle at the top-right
fn create_custom_tray_icon() -> Option<HICON> {
    const SIZE: usize = 32;
    const SS: usize = 4; // 4x4 supersampling for smooth edges

    let mut pixels = vec![0u8; SIZE * SIZE * 4]; // BGRA premultiplied

    for py in 0..SIZE {
        for px in 0..SIZE {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            for sy in 0..SS {
                for sx in 0..SS {
                    let x = px as f32 + (sx as f32 + 0.5) / (SS as f32);
                    let y = py as f32 + (sy as f32 + 0.5) / (SS as f32);
                    let (r, g, b, a) = sample_icon_pixel(x, y);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let samples = (SS * SS) as f32;
            let a = (acc_a / samples).clamp(0.0, 1.0);
            let (r, g, b) = if acc_a > 1e-4 {
                (
                    (acc_r / samples).clamp(0.0, 1.0),
                    (acc_g / samples).clamp(0.0, 1.0),
                    (acc_b / samples).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            let idx = (py * SIZE + px) * 4;
            pixels[idx] = (b * 255.0).round() as u8;
            pixels[idx + 1] = (g * 255.0).round() as u8;
            pixels[idx + 2] = (r * 255.0).round() as u8;
            pixels[idx + 3] = (a * 255.0).round() as u8;
        }
    }

    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: SIZE as i32,
                biHeight: -(SIZE as i32), // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbm_color: HBITMAP =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(hbm_color);
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());

        let hbm_mask = CreateBitmap(SIZE as i32, SIZE as i32, 1, 1, None);
        if hbm_mask.0.is_null() {
            let _ = DeleteObject(hbm_color);
            return None;
        }

        let icon_info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&icon_info).ok();
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}

fn sdf_rounded_box(x: f32, y: f32, l: f32, t: f32, r: f32, b: f32, radius: f32) -> f32 {
    let cx = (l + r) * 0.5;
    let cy = (t + b) * 0.5;
    let hx = (r - l) * 0.5 - radius;
    let hy = (b - t) * 0.5 - radius;
    let dx = (x - cx).abs() - hx;
    let dy = (y - cy).abs() - hy;
    let out_dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();
    let in_dist = dx.max(dy).min(0.0);
    out_dist + in_dist - radius
}

fn blend(dst: (f32, f32, f32, f32), src: (f32, f32, f32, f32)) -> (f32, f32, f32, f32) {
    let sa = src.3;
    let out_a = sa + dst.3 * (1.0 - sa);
    if out_a <= 1e-5 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let out_r = (src.0 * sa + dst.0 * dst.3 * (1.0 - sa)) / out_a;
    let out_g = (src.1 * sa + dst.1 * dst.3 * (1.0 - sa)) / out_a;
    let out_b = (src.2 * sa + dst.2 * dst.3 * (1.0 - sa)) / out_a;
    (out_r, out_g, out_b, out_a)
}

fn sample_icon_pixel(x: f32, y: f32) -> (f32, f32, f32, f32) {
    // 1. Rounded square dark-slate tile (1..31)
    let tile_d = sdf_rounded_box(x, y, 1.0, 1.0, 31.0, 31.0, 7.2);
    if tile_d > 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }

    // Subtle diagonal slate gradient (#1E293B -> #0F172A)
    let t = ((x + y) / 64.0).clamp(0.0, 1.0);
    let bg_r = (30.0 * (1.0 - t) + 15.0 * t) / 255.0;
    let bg_g = (41.0 * (1.0 - t) + 23.0 * t) / 255.0;
    let bg_b = (59.0 * (1.0 - t) + 42.0 * t) / 255.0;
    let mut col = (bg_r, bg_g, bg_b, 1.0);

    // Subtle glowing cyan-blue inner rim (1.3px)
    if tile_d > -1.35 {
        col = blend(col, (0.48, 0.78, 0.98, 0.42));
    }

    // 2. Horizontal segmented battery body (x: 4.5..24.5, y: 11.5..24.5)
    let bat_outer = sdf_rounded_box(x, y, 4.5, 11.5, 24.5, 24.5, 3.0);
    let bat_inner = sdf_rounded_box(x, y, 6.2, 13.2, 22.8, 22.8, 1.5);
    if bat_outer <= 0.0 && bat_inner > 0.0 {
        col = blend(col, (0.90, 0.95, 1.0, 0.95));
    }

    // Battery positive terminal nub on the right (x: 25.3..27.7, y: 15.0..21.0)
    let nub_d = sdf_rounded_box(x, y, 25.3, 15.0, 27.7, 21.0, 1.1);
    if nub_d <= 0.0 {
        col = blend(col, (0.90, 0.95, 1.0, 0.95));
    }

    // 3. Three vibrant energy cells inside the battery:
    // Cell 1 (Antigravity sky blue), Cell 2 (cyan-teal), Cell 3 (Codex emerald)
    let cells = [
        (7.5, 11.7, (0.38, 0.65, 0.98, 1.0)),  // #60A5FA
        (12.6, 16.8, (0.18, 0.83, 0.75, 1.0)), // #2DD4BF
        (17.7, 21.5, (0.20, 0.83, 0.60, 1.0)), // #34D399
    ];
    for (cl, cr, ccol) in cells {
        if sdf_rounded_box(x, y, cl, 14.5, cr, 21.5, 1.1) <= 0.0 {
            col = blend(col, ccol);
        }
    }

    // 4. Crisp 4-point AI star sparkle at top-right (center 24.2, 7.2)
    let sx = (x - 24.2).abs();
    let sy = (y - 7.2).abs();
    let star_r = 4.2;
    if sx <= star_r && sy <= star_r {
        // Astroid / 4-point sparkle curve: (sx/r)^0.65 + (sy/r)^0.65 <= 1
        let val = (sx / star_r).powf(0.62) + (sy / star_r).powf(0.62);
        if val <= 1.0 {
            col = blend(col, (0.98, 0.92, 0.62, 1.0)); // warm gold-white glow
        }
    }

    col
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
        hIcon: get_or_create_app_icon(),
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
        let icon_raw = CUSTOM_TRAY_ICON.swap(0, Ordering::SeqCst);
        if icon_raw != 0 {
            let _ = DestroyIcon(HICON(icon_raw as *mut std::ffi::c_void));
        }
    }
}

pub fn show_context_menu(
    hwnd: HWND,
    show_bar: bool,
    follow_foreground: bool,
    show_ag: bool,
    show_cx: bool,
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
            PCWSTR(to_wide("立即刷新").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_OPEN_SETUP as usize,
            PCWSTR(to_wide("CLI 安装引导...").as_ptr()),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_bar { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_BAR as usize,
            PCWSTR(to_wide("显示任务栏状态条").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING
                | if follow_foreground {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            CMD_TOGGLE_FOLLOW as usize,
            PCWSTR(to_wide("跟随前台应用自动显示").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_ag { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_AG as usize,
            PCWSTR(to_wide("显示 Antigravity").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_cx { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_CX as usize,
            PCWSTR(to_wide("显示 Codex").as_ptr()),
        );
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if show_used { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_USED as usize,
            PCWSTR(to_wide("显示已用比例（默认显示剩余）").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if locked { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_LOCK as usize,
            PCWSTR(to_wide("锁定任务栏位置").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if demo_mode { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_DEMO as usize,
            PCWSTR(to_wide("演示数据模式").as_ptr()),
        );
        let _ = AppendMenuW(
            hmenu,
            MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
            CMD_TOGGLE_AUTOSTART as usize,
            PCWSTR(to_wide("开机自动启动").as_ptr()),
        );

        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            hmenu,
            MF_STRING,
            CMD_EXIT as usize,
            PCWSTR(to_wide("退出").as_ptr()),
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
            CMD_OPEN_SETUP => Some(MenuAction::OpenSetupGuide),
            CMD_TOGGLE_BAR => Some(MenuAction::ToggleTaskbarBar),
            CMD_TOGGLE_FOLLOW => Some(MenuAction::ToggleFollowForeground),
            CMD_TOGGLE_AG => Some(MenuAction::ToggleAntigravity),
            CMD_TOGGLE_CX => Some(MenuAction::ToggleCodex),
            CMD_TOGGLE_USED => Some(MenuAction::ToggleShowUsed),
            CMD_TOGGLE_LOCK => Some(MenuAction::ToggleLock),
            CMD_TOGGLE_DEMO => Some(MenuAction::ToggleDemo),
            CMD_TOGGLE_AUTOSTART => Some(MenuAction::ToggleAutostart),
            CMD_EXIT => Some(MenuAction::Exit),
            _ => None,
        }
    }
}
