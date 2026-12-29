use crate::config::{self, AppConfig};
use crate::model::{ProviderQuota, QuotaSnapshot};
use crate::theme::ThemePalette;
use crate::ui::popup_window::PopupWindow;
use crate::ui::setup_window::{self, SetupWindow};
use crate::ui::taskbar::{self, ForegroundTarget, OverlayControl, ZOrderHooks};
use crate::ui::tray::{self, MenuAction};
use crate::ui::{
    apply_win11_corners, draw_battery_gauge, draw_provider_icon, draw_rounded_rect, draw_text,
    to_wide, window_dpi_scale, D2DContext, WM_APP_DATA_UPDATED, WM_APP_FOREGROUND_CHANGED,
    WM_APP_FULLSCREEN_ENDED, WM_APP_REFRESH_REQUEST, WM_APP_TRAY,
};
use chrono::Utc;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dwm::DWMWCP_ROUNDSMALL;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, SWP_NOACTIVATE, SWP_NOSIZE, SW_HIDE, SW_SHOWNOACTIVATE, WM_CONTEXTMENU,
    WM_DESTROY, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const BAR_WIDTH_DIP: i32 = 282;
pub const BAR_HEIGHT_DIP: i32 = 44;

const TIMER_REFRESH: usize = 1;
const TIMER_COUNTDOWN_TICK: usize = 2;

pub const FG_NONE: u8 = 0;
pub const FG_ANTIGRAVITY: u8 = 1;
pub const FG_CODEX: u8 = 2;

pub struct SharedAppState {
    pub snapshot: Mutex<QuotaSnapshot>,
    pub config: Mutex<AppConfig>,
    pub refreshing: AtomicBool,
    pub active_foreground: AtomicU8,
}

impl SharedAppState {
    pub fn effective_bar_providers(&self) -> (bool, bool) {
        let cfg = self.config.lock().unwrap();
        if cfg.follow_foreground_app {
            match self.active_foreground.load(Ordering::Relaxed) {
                FG_ANTIGRAVITY => (cfg.show_antigravity, false),
                FG_CODEX => (false, cfg.show_codex),
                _ => (false, false),
            }
        } else {
            (cfg.show_antigravity || !cfg.show_codex, cfg.show_codex)
        }
    }

    pub fn effective_popup_providers(&self) -> (bool, bool) {
        let cfg = self.config.lock().unwrap();
        if cfg.follow_foreground_app {
            match self.active_foreground.load(Ordering::Relaxed) {
                FG_ANTIGRAVITY if cfg.show_antigravity => return (true, false),
                FG_CODEX if cfg.show_codex => return (false, true),
                _ => {}
            }
        }
        (cfg.show_antigravity || !cfg.show_codex, cfg.show_codex)
    }
}

struct BarState {
    hwnd: HWND,
    d2d: D2DContext,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    fmt_label: IDWriteTextFormat,
    fmt_pct: IDWriteTextFormat,
    fmt_reset: IDWriteTextFormat,
    fmt_msg: IDWriteTextFormat,
    fmt_lg_label: IDWriteTextFormat,
    fmt_lg_pct: IDWriteTextFormat,
    fmt_lg_reset: IDWriteTextFormat,
    fmt_lg_msg: IDWriteTextFormat,
    shared: Arc<SharedAppState>,
    overlay: OverlayControl,
    _zorder_hooks: ZOrderHooks,
    popup: RefCell<Option<PopupWindow>>,
    setup: RefCell<Option<SetupWindow>>,
    drag_active: RefCell<bool>,
    drag_moved: RefCell<bool>,
    drag_start_cursor: RefCell<POINT>,
    drag_start_left_px: RefCell<i32>,
    deferred_refresh: RefCell<bool>,
}

pub fn create_bar_window(
    shared: Arc<SharedAppState>,
    force_setup: bool,
) -> windows::core::Result<(HWND, OverlayControl)> {
    let class_name = to_wide("AiUsageBarTaskbarOverlay");
    let hinstance = unsafe { GetModuleHandleW(None)? };

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(bar_wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let (initial_offset, initial_show_bar, initial_follow) = {
        let cfg = shared.config.lock().unwrap();
        (cfg.left_offset_dip, cfg.show_taskbar_bar, cfg.follow_foreground_app)
    };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(to_wide("AI Usage Bar").as_ptr()),
            WS_POPUP,
            10,
            10,
            BAR_WIDTH_DIP,
            BAR_HEIGHT_DIP,
            None,
            None,
            hinstance,
            None,
        )?
    };

    // Resize to proper physical pixels for current monitor DPI.
    let scale = window_dpi_scale(hwnd);
    let phys_w = (BAR_WIDTH_DIP as f32 * scale).round() as i32;
    let phys_h = (BAR_HEIGHT_DIP as f32 * scale).round() as i32;
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            phys_w,
            phys_h,
            SWP_NOACTIVATE,
        );
    }
    apply_win11_corners(hwnd, DWMWCP_ROUNDSMALL);

    let d2d = D2DContext::new()?;
    let fmt_label = d2d.create_text_format(
        "Microsoft YaHei UI",
        9.0,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_pct = d2d.create_text_format(
        "Microsoft YaHei UI",
        9.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_TRAILING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_reset = d2d.create_text_format(
        "Microsoft YaHei UI",
        8.5,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_msg = d2d.create_text_format(
        "Microsoft YaHei UI",
        9.5,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_lg_label = d2d.create_text_format(
        "Microsoft YaHei UI",
        11.5,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_lg_pct = d2d.create_text_format(
        "Microsoft YaHei UI",
        12.0,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_TRAILING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_lg_reset = d2d.create_text_format(
        "Microsoft YaHei UI",
        10.5,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let fmt_lg_msg = d2d.create_text_format(
        "Microsoft YaHei UI",
        11.5,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;

    let overlay = OverlayControl {
        bar_hwnd_raw: hwnd.0 as isize,
        left_offset_dip: Arc::new(AtomicI32::new(initial_offset)),
        enabled: Arc::new(AtomicBool::new(initial_show_bar)),
        follow_visible: Arc::new(AtomicBool::new(!initial_follow)),
        dragging: Arc::new(AtomicBool::new(false)),
        stop: Arc::new(AtomicBool::new(false)),
    };

    let zorder_hooks = ZOrderHooks::install(hwnd, initial_show_bar && !initial_follow);

    let state = Box::new(BarState {
        hwnd,
        d2d,
        rt: RefCell::new(None),
        fmt_label,
        fmt_pct,
        fmt_reset,
        fmt_msg,
        fmt_lg_label,
        fmt_lg_pct,
        fmt_lg_reset,
        fmt_lg_msg,
        shared: shared.clone(),
        overlay: overlay.clone(),
        _zorder_hooks: zorder_hooks,
        popup: RefCell::new(None),
        setup: RefCell::new(None),
        drag_active: RefCell::new(false),
        drag_moved: RefCell::new(false),
        drag_start_cursor: RefCell::new(POINT::default()),
        drag_start_left_px: RefCell::new(0),
        deferred_refresh: RefCell::new(false),
    });

    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
    }

    // Add system tray icon
    let tooltip = {
        let snap = shared.snapshot.lock().unwrap();
        let cfg = shared.config.lock().unwrap();
        snap.tray_tooltip(cfg.show_used_percent, cfg.show_antigravity, cfg.show_codex)
    };
    tray::add_tray_icon(hwnd, &tooltip);

    // Position onto Win11 taskbar and show without stealing focus
    taskbar::snap_bar_to_taskbar(hwnd, initial_offset);
    unsafe {
        if initial_show_bar && overlay.follow_visible.load(Ordering::Relaxed) {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        let interval_ms = (shared.config.lock().unwrap().refresh_interval_secs.max(30)) * 1000;
        SetTimer(hwnd, TIMER_REFRESH, interval_ms as u32, None);
        SetTimer(hwnd, TIMER_COUNTDOWN_TICK, 30_000, None);
    }

    // Spawn taskbar z-order & fullscreen watcher
    taskbar::spawn_overlay_watcher(overlay.clone());

    // Immediately match current foreground window (and fetch its quota if visible).
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState;
        if !ptr.is_null() {
            let state = &*ptr;
            state.sync_foreground_state();
        }
    }

    // If follow mode is active and neither app is currently foreground, mark refresh deferred
    // so switching to either desktop app triggers an immediate fetch without startup waste.
    if initial_follow && shared.effective_bar_providers() == (false, false) {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState;
            if !ptr.is_null() {
                let state = &*ptr;
                *state.deferred_refresh.borrow_mut() = true;
            }
        }
    }

    // Open CLI onboarding guide if requested or if a CLI is missing and not skipped.
    let should_show_setup = {
        let cfg = shared.config.lock().unwrap();
        force_setup || (!cfg.demo_mode && !cfg.setup_skipped && setup_window::needs_cli_setup())
    };
    if should_show_setup {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState;
            if !ptr.is_null() {
                let state = &*ptr;
                state.open_setup_guide();
            }
        }
    }

    Ok((hwnd, overlay))
}

pub fn trigger_background_refresh(bar_hwnd: HWND, shared: Arc<SharedAppState>, force_all: bool) {
    if shared.refreshing.swap(true, Ordering::SeqCst) {
        return;
    }

    let (demo, fetch_ag, fetch_cx) = {
        let cfg = shared.config.lock().unwrap();
        let (ag, cx) = if !cfg.demo_mode && !force_all && cfg.follow_foreground_app {
            match shared.active_foreground.load(Ordering::Relaxed) {
                FG_ANTIGRAVITY => (cfg.show_antigravity, false),
                FG_CODEX => (false, cfg.show_codex),
                _ => (false, false),
            }
        } else {
            (cfg.show_antigravity || !cfg.show_codex, cfg.show_codex)
        };
        (cfg.demo_mode, ag, cx)
    };

    if !demo && !fetch_ag && !fetch_cx {
        shared.refreshing.store(false, Ordering::SeqCst);
        return;
    }

    let hwnd_raw = bar_hwnd.0 as isize;
    std::thread::spawn(move || {
        let snapshot = crate::providers::fetch_all(demo, fetch_ag, fetch_cx);
        {
            let mut guard = shared.snapshot.lock().unwrap();
            if demo || fetch_ag {
                guard.antigravity = snapshot.antigravity;
            }
            if demo || fetch_cx {
                guard.codex = snapshot.codex;
            }
            guard.is_demo = snapshot.is_demo;
        }
        shared.refreshing.store(false, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd_raw as *mut std::ffi::c_void),
                WM_APP_DATA_UPDATED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

impl BarState {
    fn ensure_rt(&self) -> Option<ID2D1HwndRenderTarget> {
        let mut slot = self.rt.borrow_mut();
        if slot.is_none() {
            *slot = self.d2d.create_hwnd_target(self.hwnd).ok();
        }
        slot.clone()
    }

    fn paint(&self) {
        let Some(rt) = self.ensure_rt() else {
            return;
        };

        let palette = ThemePalette::for_taskbar();
        let snapshot = self.shared.snapshot.lock().unwrap().clone();
        let show_used = self.shared.config.lock().unwrap().show_used_percent;
        let (show_ag, show_cx) = self.shared.effective_bar_providers();

        let w = BAR_WIDTH_DIP as f32;
        let h = BAR_HEIGHT_DIP as f32;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&palette.bar_bg));

            // Subtle Win11 pill border
            draw_rounded_rect(
                &rt,
                0.5,
                0.5,
                w - 0.5,
                h - 0.5,
                5.0,
                1.0,
                palette.bar_border,
            );

            match (show_ag, show_cx) {
                (true, true) => {
                    self.draw_provider_row(
                        &rt,
                        &snapshot.antigravity,
                        4.0,
                        17.0,
                        palette.ag_badge,
                        &palette,
                        show_used,
                    );
                    self.draw_provider_row(
                        &rt,
                        &snapshot.codex,
                        23.0,
                        17.0,
                        palette.cx_badge,
                        &palette,
                        show_used,
                    );
                }
                (true, false) => {
                    self.draw_single_provider_large(
                        &rt,
                        &snapshot.antigravity,
                        palette.ag_badge,
                        &palette,
                        show_used,
                    );
                }
                (false, true) => {
                    self.draw_single_provider_large(
                        &rt,
                        &snapshot.codex,
                        palette.cx_badge,
                        &palette,
                        show_used,
                    );
                }
                (false, false) => {}
            }

            if rt.EndDraw(None, None).is_err() {
                *self.rt.borrow_mut() = None;
            }
        }
    }

    fn draw_single_provider_large(
        &self,
        rt: &ID2D1HwndRenderTarget,
        provider: &ProviderQuota,
        badge_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        let icon_size = 24.0;
        let icon_y = (BAR_HEIGHT_DIP as f32 - icon_size) / 2.0;
        draw_provider_icon(
            &self.d2d.d2d_factory,
            rt,
            provider.id,
            10.0,
            icon_y,
            icon_size,
            badge_color,
        );

        if !provider.status.is_ok() {
            let short_status = match &provider.status {
                crate::model::ProviderStatus::Loading => "加载中...",
                crate::model::ProviderStatus::NotInstalled(_) => "未安装 CLI",
                crate::model::ProviderStatus::AuthRequired(_) => "需要登录",
                crate::model::ProviderStatus::Error(_) => "暂不可用",
                crate::model::ProviderStatus::Ok => "",
            };
            draw_text(
                rt,
                short_status,
                &self.fmt_lg_msg,
                42.0,
                0.0,
                BAR_WIDTH_DIP as f32 - 8.0,
                BAR_HEIGHT_DIP as f32,
                palette.text_secondary,
            );
            return;
        }

        self.draw_large_window_row(
            rt,
            "5时",
            provider.five_hour.as_ref(),
            2.0,
            20.0,
            palette,
            show_used,
        );
        self.draw_large_window_row(
            rt,
            "周",
            provider.weekly.as_ref(),
            22.0,
            20.0,
            palette,
            show_used,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_large_window_row(
        &self,
        rt: &ID2D1HwndRenderTarget,
        label: &str,
        window: Option<&crate::model::WindowQuota>,
        row_y: f32,
        row_h: f32,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        draw_text(
            rt,
            label,
            &self.fmt_lg_label,
            42.0,
            row_y,
            66.0,
            row_y + row_h,
            palette.text_secondary,
        );

        let bat_h = 13.5;
        let bat_y = row_y + (row_h - bat_h) / 2.0;
        let (fill_pct, fill_color, pct_text, reset_text) = if let Some(w) = window {
            let display_pct = w.display_percent(show_used);
            let color = palette.bar_fill_color(w.remaining_percent);
            (
                Some(display_pct),
                color,
                format!("{:.0}%", display_pct),
                w.reset_clock_compact(),
            )
        } else {
            (None, palette.muted_fill, "--".to_string(), String::new())
        };

        draw_battery_gauge(
            rt,
            68.0,
            bat_y,
            66.0,
            bat_h,
            5,
            fill_pct,
            fill_color,
            palette.text_secondary,
            palette.track_bg,
        );

        draw_text(
            rt,
            &pct_text,
            &self.fmt_lg_pct,
            136.0,
            row_y,
            176.0,
            row_y + row_h,
            palette.text_primary,
        );

        if !reset_text.is_empty() {
            draw_text(
                rt,
                &reset_text,
                &self.fmt_lg_reset,
                182.0,
                row_y,
                276.0,
                row_y + row_h,
                palette.text_secondary,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_provider_row(
        &self,
        rt: &ID2D1HwndRenderTarget,
        provider: &ProviderQuota,
        y: f32,
        row_h: f32,
        badge_color: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        // Left provider vector icon (14x14 DIP)
        let icon_size = 13.5;
        let icon_y = y + (row_h - icon_size) / 2.0;
        draw_provider_icon(
            &self.d2d.d2d_factory,
            rt,
            provider.id,
            7.0,
            icon_y,
            icon_size,
            badge_color,
        );

        if !provider.status.is_ok() {
            let short_status = match &provider.status {
                crate::model::ProviderStatus::Loading => "加载中...",
                crate::model::ProviderStatus::NotInstalled(_) => "未安装 CLI",
                crate::model::ProviderStatus::AuthRequired(_) => "需要登录",
                crate::model::ProviderStatus::Error(_) => "暂不可用",
                crate::model::ProviderStatus::Ok => "",
            };
            draw_text(
                rt,
                short_status,
                &self.fmt_msg,
                26.0,
                y,
                BAR_WIDTH_DIP as f32 - 6.0,
                y + row_h,
                palette.text_secondary,
            );
            return;
        }

        // Segment 1: 5h window
        draw_text(
            rt,
            "5时",
            &self.fmt_label,
            26.0,
            y,
            42.0,
            y + row_h,
            palette.text_secondary,
        );
        self.draw_mini_bar_and_pct(
            rt,
            provider.five_hour.as_ref(),
            43.0,
            y,
            row_h,
            34.0,
            30.0,
            palette,
            show_used,
        );

        // Segment 2: Weekly window
        draw_text(
            rt,
            "周",
            &self.fmt_label,
            143.0,
            y,
            155.0,
            y + row_h,
            palette.text_secondary,
        );
        self.draw_mini_bar_and_pct(
            rt,
            provider.weekly.as_ref(),
            156.0,
            y,
            row_h,
            34.0,
            56.0,
            palette,
            show_used,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_mini_bar_and_pct(
        &self,
        rt: &ID2D1HwndRenderTarget,
        window: Option<&crate::model::WindowQuota>,
        bar_x: f32,
        row_y: f32,
        row_h: f32,
        bar_w: f32,
        reset_w: f32,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        let bat_h = 10.0;
        let bat_y = row_y + (row_h - bat_h) / 2.0;

        let (fill_pct, fill_color, pct_text, reset_text) = if let Some(w) = window {
            let display_pct = w.display_percent(show_used);
            let color = palette.bar_fill_color(w.remaining_percent);
            (
                Some(display_pct),
                color,
                format!("{:.0}%", display_pct),
                w.reset_clock_compact(),
            )
        } else {
            (None, palette.muted_fill, "--".to_string(), String::new())
        };

        draw_battery_gauge(
            rt,
            bar_x,
            bat_y,
            bar_w,
            bat_h,
            5,
            fill_pct,
            fill_color,
            palette.text_secondary,
            palette.track_bg,
        );

        let pct_right = bar_x + bar_w + 28.0;
        draw_text(
            rt,
            &pct_text,
            &self.fmt_pct,
            bar_x + bar_w + 1.0,
            row_y,
            pct_right,
            row_y + row_h,
            palette.text_primary,
        );

        if !reset_text.is_empty() {
            draw_text(
                rt,
                &reset_text,
                &self.fmt_reset,
                pct_right + 3.0,
                row_y,
                pct_right + 3.0 + reset_w,
                row_y + row_h,
                palette.text_secondary,
            );
        }
    }

    fn toggle_popup(&self) {
        let mut slot = self.popup.borrow_mut();
        if slot.is_none() {
            if let Ok(p) = PopupWindow::create(self.hwnd, self.shared.clone()) {
                *slot = Some(p);
            }
        }
        if let Some(popup) = slot.as_ref() {
            popup.toggle_above_anchor(self.hwnd);
        }
    }

    fn refresh_popup_if_visible(&self) {
        if let Some(popup) = self.popup.borrow().as_ref() {
            popup.invalidate();
        }
    }

    fn open_setup_guide(&self) {
        let mut slot = self.setup.borrow_mut();
        if slot.is_none() {
            if let Ok(s) = SetupWindow::create(self.hwnd, self.shared.clone()) {
                *slot = Some(s);
            }
        }
        if let Some(setup) = slot.as_ref() {
            setup.show_centered();
        }
    }

    fn refresh_setup_if_visible(&self) {
        if let Some(setup) = self.setup.borrow().as_ref() {
            setup.invalidate();
        }
    }

    fn sync_foreground_state(&self) {
        let fg = unsafe { GetForegroundWindow() };
        let target = taskbar::classify_foreground_window(fg);
        let prev_fg = self.shared.active_foreground.load(Ordering::Relaxed);
        let new_fg = match target {
            ForegroundTarget::Antigravity => FG_ANTIGRAVITY,
            ForegroundTarget::Codex => FG_CODEX,
            ForegroundTarget::SelfUi => prev_fg,
            ForegroundTarget::Other => FG_NONE,
        };
        if new_fg != prev_fg {
            self.shared
                .active_foreground
                .store(new_fg, Ordering::SeqCst);
        }

        let (show_bar_cfg, offset_dip, interval_secs, follow_enabled) = {
            let cfg = self.shared.config.lock().unwrap();
            (
                cfg.show_taskbar_bar,
                cfg.left_offset_dip,
                cfg.refresh_interval_secs.max(30),
                cfg.follow_foreground_app,
            )
        };

        let (show_ag, show_cx) = self.shared.effective_bar_providers();
        let follow_ok = show_ag || show_cx;
        let was_follow_ok = self.overlay.follow_visible.swap(follow_ok, Ordering::SeqCst);

        let should_show = show_bar_cfg && follow_ok && !taskbar::is_fullscreen_active(self.hwnd);
        if should_show {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                taskbar::snap_bar_to_taskbar(self.hwnd, offset_dip);
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        } else {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }

        let needs_refresh = if should_show && (!was_follow_ok || new_fg != prev_fg || !follow_enabled)
        {
            let deferred = *self.deferred_refresh.borrow();
            if deferred {
                true
            } else {
                let now = Utc::now();
                let snap = self.shared.snapshot.lock().unwrap();
                let is_stale = |updated_at: Option<chrono::DateTime<Utc>>| match updated_at {
                    None => true,
                    Some(ts) => now.signed_duration_since(ts).num_seconds() >= interval_secs as i64,
                };
                (show_ag && is_stale(snap.antigravity.updated_at))
                    || (show_cx && is_stale(snap.codex.updated_at))
            }
        } else {
            false
        };

        if needs_refresh {
            *self.deferred_refresh.borrow_mut() = false;
            trigger_background_refresh(self.hwnd, self.shared.clone(), false);
        }
    }

    fn handle_menu(&self) {
        let cfg = self.shared.config.lock().unwrap().clone();
        let autostart = config::is_autostart_enabled();
        let Some(action) = tray::show_context_menu(
            self.hwnd,
            cfg.show_taskbar_bar,
            cfg.follow_foreground_app,
            cfg.show_antigravity,
            cfg.show_codex,
            cfg.show_used_percent,
            cfg.locked,
            cfg.demo_mode,
            autostart,
        ) else {
            return;
        };

        match action {
            MenuAction::Refresh => {
                trigger_background_refresh(self.hwnd, self.shared.clone(), true);
            }
            MenuAction::OpenSetupGuide => {
                self.open_setup_guide();
            }
            MenuAction::ToggleTaskbarBar => {
                let mut c = self.shared.config.lock().unwrap();
                c.show_taskbar_bar = !c.show_taskbar_bar;
                let now_enabled = c.show_taskbar_bar;
                c.save();
                drop(c);
                self.overlay.enabled.store(now_enabled, Ordering::SeqCst);
                self.sync_foreground_state();
            }
            MenuAction::ToggleFollowForeground => {
                let mut c = self.shared.config.lock().unwrap();
                c.follow_foreground_app = !c.follow_foreground_app;
                c.save();
                drop(c);
                self.sync_foreground_state();
                self.update_tray_and_repaint();
            }
            MenuAction::ToggleAntigravity => {
                let mut c = self.shared.config.lock().unwrap();
                if c.show_antigravity && !c.show_codex {
                    // Keep at least one provider visible; switch to Codex instead.
                    c.show_antigravity = false;
                    c.show_codex = true;
                } else {
                    c.show_antigravity = !c.show_antigravity;
                }
                c.save();
                drop(c);
                self.sync_foreground_state();
                self.update_tray_and_repaint();
                trigger_background_refresh(self.hwnd, self.shared.clone(), false);
            }
            MenuAction::ToggleCodex => {
                let mut c = self.shared.config.lock().unwrap();
                if c.show_codex && !c.show_antigravity {
                    // Keep at least one provider visible; switch to Antigravity instead.
                    c.show_codex = false;
                    c.show_antigravity = true;
                } else {
                    c.show_codex = !c.show_codex;
                }
                c.save();
                drop(c);
                self.sync_foreground_state();
                self.update_tray_and_repaint();
                trigger_background_refresh(self.hwnd, self.shared.clone(), false);
            }
            MenuAction::ToggleShowUsed => {
                let mut c = self.shared.config.lock().unwrap();
                c.show_used_percent = !c.show_used_percent;
                c.save();
                drop(c);
                self.update_tray_and_repaint();
            }
            MenuAction::ToggleLock => {
                let mut c = self.shared.config.lock().unwrap();
                c.locked = !c.locked;
                c.save();
            }
            MenuAction::ToggleDemo => {
                let mut c = self.shared.config.lock().unwrap();
                c.demo_mode = !c.demo_mode;
                c.save();
                drop(c);
                trigger_background_refresh(self.hwnd, self.shared.clone(), true);
            }
            MenuAction::ToggleAutostart => {
                let _ = config::set_autostart(!autostart);
            }
            MenuAction::Exit => {
                self.overlay.stop.store(true, Ordering::SeqCst);
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    fn update_tray_and_repaint(&self) {
        let tooltip = {
            let snap = self.shared.snapshot.lock().unwrap();
            let cfg = self.shared.config.lock().unwrap();
            snap.tray_tooltip(cfg.show_used_percent, cfg.show_antigravity, cfg.show_codex)
        };
        tray::update_tray_tooltip(self.hwnd, &tooltip);
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
        self.refresh_popup_if_visible();
    }
}

unsafe extern "system" fn bar_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut BarState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;

    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            state.paint();
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(rt) = state.rt.borrow().as_ref() {
                let w = (lparam.0 & 0xFFFF) as u32;
                let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
                let _ = rt.Resize(&D2D_SIZE_U {
                    width: w.max(1),
                    height: h.max(1),
                });
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            *state.rt.borrow_mut() = None;
            let scale = window_dpi_scale(hwnd);
            let phys_w = (BAR_WIDTH_DIP as f32 * scale).round() as i32;
            let phys_h = (BAR_HEIGHT_DIP as f32 * scale).round() as i32;
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                phys_w,
                phys_h,
                SWP_NOACTIVATE,
            );
            let offset = state.overlay.left_offset_dip.load(Ordering::Relaxed);
            taskbar::snap_bar_to_taskbar(hwnd, offset);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let _ = InvalidateRect(hwnd, None, false);
            state.refresh_popup_if_visible();
            state.refresh_setup_if_visible();
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            if event == PBT_APMRESUMEAUTOMATIC || event == PBT_APMRESUMESUSPEND {
                trigger_background_refresh(hwnd, state.shared.clone(), false);
            }
            LRESULT(1)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_REFRESH {
                // Defer automatic polling while a fullscreen game/app is active or while
                // follow mode has hidden the bar (neither desktop app is in the foreground).
                let follow_hidden = {
                    let follow = state.shared.config.lock().unwrap().follow_foreground_app;
                    follow && state.shared.effective_bar_providers() == (false, false)
                };
                if taskbar::is_fullscreen_active(hwnd) || follow_hidden {
                    *state.deferred_refresh.borrow_mut() = true;
                } else {
                    *state.deferred_refresh.borrow_mut() = false;
                    trigger_background_refresh(hwnd, state.shared.clone(), false);
                }
            } else if wparam.0 == TIMER_COUNTDOWN_TICK {
                if IsWindowVisible(hwnd).as_bool() {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                state.refresh_popup_if_visible();
            }
            LRESULT(0)
        }
        WM_APP_FOREGROUND_CHANGED => {
            state.sync_foreground_state();
            LRESULT(0)
        }
        WM_APP_FULLSCREEN_ENDED => {
            if *state.deferred_refresh.borrow() {
                let follow_hidden = {
                    let follow = state.shared.config.lock().unwrap().follow_foreground_app;
                    follow && state.shared.effective_bar_providers() == (false, false)
                };
                if !follow_hidden {
                    *state.deferred_refresh.borrow_mut() = false;
                    trigger_background_refresh(hwnd, state.shared.clone(), false);
                }
            }
            LRESULT(0)
        }
        WM_APP_DATA_UPDATED => {
            state.update_tray_and_repaint();
            LRESULT(0)
        }
        WM_APP_REFRESH_REQUEST => {
            trigger_background_refresh(hwnd, state.shared.clone(), true);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            *state.drag_active.borrow_mut() = true;
            *state.drag_moved.borrow_mut() = false;
            *state.drag_start_cursor.borrow_mut() = pt;
            *state.drag_start_left_px.borrow_mut() = rc.left;
            let locked = state.shared.config.lock().unwrap().locked;
            if !locked {
                state.overlay.dragging.store(true, Ordering::SeqCst);
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if *state.drag_active.borrow() && !state.shared.config.lock().unwrap().locked {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let start = *state.drag_start_cursor.borrow();
                let dx = pt.x - start.x;
                if dx.abs() > 4 {
                    *state.drag_moved.borrow_mut() = true;
                }
                if *state.drag_moved.borrow() {
                    if let Some(tb) = taskbar::find_primary_taskbar() {
                        let mut rc = RECT::default();
                        let _ = GetWindowRect(hwnd, &mut rc);
                        let bar_w = rc.right - rc.left;
                        let bar_h = rc.bottom - rc.top;
                        let new_offset_px = (*state.drag_start_left_px.borrow() + dx) - tb.bounds.left;
                        let (nx, ny) = taskbar::compute_bar_position(&tb, bar_w, bar_h, new_offset_px);
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        let scale = window_dpi_scale(hwnd);
                        let new_dip = ((nx - tb.bounds.left) as f32 / scale).round() as i32;
                        state.overlay.left_offset_dip.store(new_dip, Ordering::Relaxed);
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if *state.drag_active.borrow() {
                *state.drag_active.borrow_mut() = false;
                state.overlay.dragging.store(false, Ordering::SeqCst);
                let _ = ReleaseCapture();

                if *state.drag_moved.borrow() {
                    let dip = state.overlay.left_offset_dip.load(Ordering::Relaxed);
                    let mut cfg = state.shared.config.lock().unwrap();
                    cfg.left_offset_dip = dip;
                    cfg.save();
                } else {
                    state.toggle_popup();
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            state.handle_menu();
            LRESULT(0)
        }
        WM_MOUSEWHEEL => LRESULT(0),
        WM_APP_TRAY => {
            let tray_msg = (lparam.0 & 0xFFFF) as u32;
            match tray_msg {
                WM_LBUTTONUP => state.toggle_popup(),
                WM_RBUTTONUP | WM_CONTEXTMENU => state.handle_menu(),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            state.overlay.stop.store(true, Ordering::SeqCst);
            let _ = KillTimer(hwnd, TIMER_REFRESH);
            let _ = KillTimer(hwnd, TIMER_COUNTDOWN_TICK);
            tray::remove_tray_icon(hwnd);
            if let Some(popup) = state.popup.borrow_mut().take() {
                popup.destroy();
            }
            if let Some(setup) = state.setup.borrow_mut().take() {
                setup.destroy();
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
