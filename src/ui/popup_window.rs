use crate::model::ProviderQuota;
use crate::theme::ThemePalette;
use crate::ui::bar_window::SharedAppState;
use crate::ui::{
    apply_win11_corners, draw_battery_gauge, draw_provider_icon, draw_rounded_rect, draw_text,
    fill_rounded_rect, to_wide, window_dpi_scale, D2DContext, WM_APP_REFRESH_REQUEST,
};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dwm::DWMWCP_ROUND;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromWindow, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowRect,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WA_INACTIVE, WM_ACTIVATE,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const POPUP_W_DIP: i32 = 356;
const POPUP_H_TWO_DIP: i32 = 324;
const POPUP_H_ONE_DIP: i32 = 198;

fn popup_height_dip(show_ag: bool, show_cx: bool) -> i32 {
    if show_ag && show_cx {
        POPUP_H_TWO_DIP
    } else {
        POPUP_H_ONE_DIP
    }
}

// Refresh button hit rect in DIPs
const REFRESH_BTN_L: f32 = 280.0;
const REFRESH_BTN_T: f32 = 11.0;
const REFRESH_BTN_R: f32 = 342.0;
const REFRESH_BTN_B: f32 = 33.0;

pub struct PopupWindow {
    hwnd: HWND,
}

struct PopupState {
    hwnd: HWND,
    owner_hwnd: HWND,
    d2d: D2DContext,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    fmt_title: IDWriteTextFormat,
    fmt_card_title: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_small_right: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    shared: Arc<SharedAppState>,
    hover_refresh: RefCell<bool>,
}

impl PopupWindow {
    pub fn create(owner_hwnd: HWND, shared: Arc<SharedAppState>) -> windows::core::Result<Self> {
        let class_name = to_wide("AiUsageBarPopupFlyout");
        let hinstance = unsafe { GetModuleHandleW(None)? };

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: hinstance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(to_wide("AI 额度详情").as_ptr()),
                WS_POPUP,
                0,
                0,
                POPUP_W_DIP,
                POPUP_H_TWO_DIP,
                None,
                None,
                hinstance,
                None,
            )?
        };
        apply_win11_corners(hwnd, DWMWCP_ROUND);

        let d2d = D2DContext::new()?;
        let fmt_title = d2d.create_text_format(
            "Microsoft YaHei UI",
            13.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_card_title = d2d.create_text_format(
            "Microsoft YaHei UI",
            12.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_body = d2d.create_text_format(
            "Microsoft YaHei UI",
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_small_right = d2d.create_text_format(
            "Microsoft YaHei UI",
            10.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_btn = d2d.create_text_format(
            "Microsoft YaHei UI",
            10.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;

        let state = Box::new(PopupState {
            hwnd,
            owner_hwnd,
            d2d,
            rt: RefCell::new(None),
            fmt_title,
            fmt_card_title,
            fmt_body,
            fmt_small_right,
            fmt_btn,
            shared,
            hover_refresh: RefCell::new(false),
        });

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }

        Ok(Self { hwnd })
    }

    pub fn toggle_above_anchor(&self, anchor_hwnd: HWND) {
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                return;
            }

            let mut anchor_rc = RECT::default();
            let _ = GetWindowRect(anchor_hwnd, &mut anchor_rc);
            let scale = window_dpi_scale(anchor_hwnd);
            let popup_h_dip = {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PopupState;
                if !ptr.is_null() {
                    let state = &*ptr;
                    let cfg = state.shared.config.lock().unwrap();
                    popup_height_dip(cfg.show_antigravity, cfg.show_codex)
                } else {
                    POPUP_H_TWO_DIP
                }
            };
            let w_px = (POPUP_W_DIP as f32 * scale).round() as i32;
            let h_px = (popup_h_dip as f32 * scale).round() as i32;
            let gap_px = (10.0 * scale).round() as i32;

            let mut x = anchor_rc.left;
            let mut y = anchor_rc.top - h_px - gap_px;

            let hmon = MonitorFromWindow(anchor_hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() {
                let work = info.rcWork;
                if x + w_px > work.right - 8 {
                    x = work.right - w_px - 8;
                }
                if x < work.left + 8 {
                    x = work.left + 8;
                }
                if y < work.top + 8 {
                    y = anchor_rc.bottom + gap_px;
                }
            }

            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                w_px,
                h_px,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn invalidate(&self) {
        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn destroy(&self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

impl PopupState {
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

        let palette = ThemePalette::for_popup();
        let snapshot = self.shared.snapshot.lock().unwrap().clone();
        let (show_used, show_ag, show_cx) = {
            let cfg = self.shared.config.lock().unwrap();
            (cfg.show_used_percent, cfg.show_antigravity, cfg.show_codex)
        };
        let show_ag = show_ag || !show_cx;
        let is_refreshing = self.shared.refreshing.load(Ordering::Relaxed);
        let hover_refresh = *self.hover_refresh.borrow();

        let w = POPUP_W_DIP as f32;
        let h = popup_height_dip(show_ag, show_cx) as f32;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&palette.popup_bg));

            draw_rounded_rect(
                &rt,
                0.5,
                0.5,
                w - 0.5,
                h - 0.5,
                8.0,
                1.0,
                palette.card_border,
            );

            // Header
            let header = if snapshot.is_demo {
                "AI 额度  [演示]"
            } else {
                "AI 额度"
            };
            draw_text(
                &rt,
                header,
                &self.fmt_title,
                14.0,
                10.0,
                250.0,
                34.0,
                palette.text_primary,
            );

            // Refresh button
            let btn_bg = if hover_refresh {
                palette.button_hover_bg
            } else {
                palette.button_bg
            };
            fill_rounded_rect(
                &rt,
                REFRESH_BTN_L,
                REFRESH_BTN_T,
                REFRESH_BTN_R,
                REFRESH_BTN_B,
                5.0,
                btn_bg,
            );
            let btn_text = if is_refreshing { "刷新中" } else { "刷新" };
            draw_text(
                &rt,
                btn_text,
                &self.fmt_btn,
                REFRESH_BTN_L,
                REFRESH_BTN_T,
                REFRESH_BTN_R,
                REFRESH_BTN_B,
                palette.text_primary,
            );

            let mut card_y = 44.0;
            if show_ag {
                self.draw_provider_card(
                    &rt,
                    &snapshot.antigravity,
                    12.0,
                    card_y,
                    w - 24.0,
                    118.0,
                    palette.ag_badge,
                    &palette,
                    show_used,
                );
                card_y += 126.0;
            }
            if show_cx {
                self.draw_provider_card(
                    &rt,
                    &snapshot.codex,
                    12.0,
                    card_y,
                    w - 24.0,
                    118.0,
                    palette.cx_badge,
                    &palette,
                    show_used,
                );
                card_y += 126.0;
            }

            // Footer
            let footer_y = card_y - 2.0;
            let mode_label = if show_used {
                "当前显示：已用比例"
            } else {
                "当前显示：剩余比例"
            };
            let footer_left = snapshot.last_updated_local_text();
            draw_text(
                &rt,
                &footer_left,
                &self.fmt_body,
                14.0,
                footer_y,
                175.0,
                footer_y + 22.0,
                palette.text_secondary,
            );
            draw_text(
                &rt,
                mode_label,
                &self.fmt_small_right,
                175.0,
                footer_y,
                w - 14.0,
                footer_y + 22.0,
                palette.text_secondary,
            );

            if rt.EndDraw(None, None).is_err() {
                *self.rt.borrow_mut() = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_provider_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        provider: &ProviderQuota,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        accent: D2D1_COLOR_F,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        fill_rounded_rect(rt, x, y, x + w, y + h, 8.0, palette.card_bg);
        draw_rounded_rect(rt, x, y, x + w, y + h, 8.0, 1.0, palette.card_border);

        // Provider vector icon + title
        draw_provider_icon(
            &self.d2d.d2d_factory,
            rt,
            provider.id,
            x + 12.0,
            y + 10.0,
            16.0,
            accent,
        );
        draw_text(
            rt,
            provider.id.display_name(),
            &self.fmt_card_title,
            x + 34.0,
            y + 8.0,
            x + w - 12.0,
            y + 28.0,
            palette.text_primary,
        );

        if !provider.status.is_ok() {
            let msg = provider.status.message().unwrap_or("暂不可用");
            draw_text(
                rt,
                msg,
                &self.fmt_body,
                x + 12.0,
                y + 36.0,
                x + w - 12.0,
                y + h - 10.0,
                palette.text_secondary,
            );
            return;
        }

        // 5h window row
        self.draw_window_row(
            rt,
            "5小时额度",
            provider.five_hour.as_ref(),
            x + 12.0,
            y + 34.0,
            w - 24.0,
            palette,
            show_used,
        );

        // Weekly window row
        self.draw_window_row(
            rt,
            "每周额度",
            provider.weekly.as_ref(),
            x + 12.0,
            y + 74.0,
            w - 24.0,
            palette,
            show_used,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_window_row(
        &self,
        rt: &ID2D1HwndRenderTarget,
        fallback_label: &str,
        win: Option<&crate::model::WindowQuota>,
        x: f32,
        y: f32,
        w: f32,
        palette: &ThemePalette,
        show_used: bool,
    ) {
        let label = win.map(|q| q.label.as_str()).unwrap_or(fallback_label);
        draw_text(
            rt,
            label,
            &self.fmt_body,
            x,
            y,
            x + 86.0,
            y + 16.0,
            palette.text_secondary,
        );

        let right_text = match win {
            Some(q) => {
                let pct = q.display_percent(show_used);
                let clock = q.reset_clock_local();
                let cd = q.countdown_text();
                match (clock.is_empty(), cd.is_empty()) {
                    (false, false) => format!("{:.0}%  ·  {} ({})", pct, clock, cd),
                    (false, true) => format!("{:.0}%  ·  {}", pct, clock),
                    (true, false) => format!("{:.0}%  ·  {}", pct, cd),
                    (true, true) => format!("{:.0}%", pct),
                }
            }
            None => "--".to_string(),
        };
        draw_text(
            rt,
            &right_text,
            &self.fmt_small_right,
            x + 86.0,
            y,
            x + w,
            y + 16.0,
            palette.text_primary,
        );

        // Segmented battery progress bar (10 cells, 14 DIP tall)
        let bat_y = y + 20.0;
        let bat_h = 13.5;
        let (fill_pct, fill_color) = match win {
            Some(q) => (
                Some(q.display_percent(show_used)),
                palette.bar_fill_color(q.remaining_percent),
            ),
            None => (None, palette.muted_fill),
        };
        draw_battery_gauge(
            rt,
            x,
            bat_y,
            w,
            bat_h,
            10,
            fill_pct,
            fill_color,
            palette.text_secondary,
            palette.track_bg,
        );
    }

    fn is_in_refresh_btn(&self, lparam: LPARAM) -> bool {
        let scale = window_dpi_scale(self.hwnd);
        let x = ((lparam.0 & 0xFFFF) as i16) as f32 / scale;
        let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / scale;
        x >= REFRESH_BTN_L && x <= REFRESH_BTN_R && y >= REFRESH_BTN_T && y <= REFRESH_BTN_B
    }
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PopupState;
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
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // ESC key closes the popup
            if wparam.0 == 0x1B {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let hovering = state.is_in_refresh_btn(lparam);
            let mut slot = state.hover_refresh.borrow_mut();
            if *slot != hovering {
                *slot = hovering;
                drop(slot);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.is_in_refresh_btn(lparam) {
                let _ = PostMessageW(
                    state.owner_hwnd,
                    WM_APP_REFRESH_REQUEST,
                    WPARAM(0),
                    LPARAM(0),
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
