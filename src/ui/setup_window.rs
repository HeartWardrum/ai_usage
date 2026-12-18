use crate::model::ProviderId;
use crate::providers::{antigravity, codex};
use crate::theme::ThemePalette;
use crate::ui::bar_window::SharedAppState;
use crate::ui::{
    apply_win11_corners, draw_provider_icon, draw_rounded_rect, draw_text, fill_rounded_rect,
    to_wide, window_dpi_scale, D2DContext, WM_APP_REFRESH_REQUEST,
};
use std::cell::RefCell;
use std::process::Command;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::DirectWrite::{
    IDWriteTextFormat, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dwm::DWMWCP_ROUND;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, SM_CXSCREEN, SM_CYSCREEN, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_EX_TOPMOST, WS_POPUP,
};

const SETUP_W_DIP: i32 = 468;
const SETUP_H_DIP: i32 = 368;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonId {
    Close,
    InstallAgy,
    LoginAgy,
    InstallCodex,
    LoginCodex,
    Recheck,
    SkipOrDone,
}

#[derive(Debug, Clone, Copy)]
struct RectF {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
}

impl RectF {
    const fn new(l: f32, t: f32, r: f32, b: f32) -> Self {
        Self { l, t, r, b }
    }

    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.l && x <= self.r && y >= self.t && y <= self.b
    }
}

const BTN_CLOSE: RectF = RectF::new(432.0, 12.0, 456.0, 36.0);
const BTN_AGY_INSTALL: RectF = RectF::new(268.0, 144.0, 352.0, 170.0);
const BTN_AGY_LOGIN: RectF = RectF::new(360.0, 144.0, 440.0, 170.0);
const BTN_CX_INSTALL: RectF = RectF::new(268.0, 260.0, 352.0, 286.0);
const BTN_CX_LOGIN: RectF = RectF::new(360.0, 260.0, 440.0, 286.0);
const BTN_RECHECK: RectF = RectF::new(18.0, 316.0, 114.0, 348.0);
const BTN_SKIP: RectF = RectF::new(316.0, 316.0, 450.0, 348.0);

pub struct SetupWindow {
    hwnd: HWND,
}

struct SetupState {
    hwnd: HWND,
    owner_hwnd: HWND,
    d2d: D2DContext,
    rt: RefCell<Option<ID2D1HwndRenderTarget>>,
    fmt_title: IDWriteTextFormat,
    fmt_subtitle: IDWriteTextFormat,
    fmt_card_title: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_cmd: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_btn: IDWriteTextFormat,
    shared: Arc<SharedAppState>,
    agy_installed: RefCell<bool>,
    codex_installed: RefCell<bool>,
    hover_btn: RefCell<Option<ButtonId>>,
}

impl SetupWindow {
    pub fn create(owner_hwnd: HWND, shared: Arc<SharedAppState>) -> windows::core::Result<Self> {
        let class_name = to_wide("AiUsageBarSetupGuide");
        let hinstance = unsafe { GetModuleHandleW(None)? };

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(setup_wnd_proc),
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
                WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(to_wide("AI 额度监控 - CLI 安装引导").as_ptr()),
                WS_POPUP,
                0,
                0,
                SETUP_W_DIP,
                SETUP_H_DIP,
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
            15.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_subtitle = d2d.create_text_format(
            "Microsoft YaHei UI",
            11.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_card_title = d2d.create_text_format(
            "Microsoft YaHei UI",
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_body = d2d.create_text_format(
            "Microsoft YaHei UI",
            10.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_cmd = d2d.create_text_format(
            "Consolas",
            10.0,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_badge = d2d.create_text_format(
            "Microsoft YaHei UI",
            10.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let fmt_btn = d2d.create_text_format(
            "Microsoft YaHei UI",
            10.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;

        let state = Box::new(SetupState {
            hwnd,
            owner_hwnd,
            d2d,
            rt: RefCell::new(None),
            fmt_title,
            fmt_subtitle,
            fmt_card_title,
            fmt_body,
            fmt_cmd,
            fmt_badge,
            fmt_btn,
            shared,
            agy_installed: RefCell::new(
                antigravity::has_antigravity_auth() || antigravity::find_agy_executable().is_some(),
            ),
            codex_installed: RefCell::new(
                codex::has_codex_auth() || codex::find_codex_executable().is_some(),
            ),
            hover_btn: RefCell::new(None),
        });

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }

        Ok(Self { hwnd })
    }

    pub fn show_centered(&self) {
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut SetupState;
            if !ptr.is_null() {
                (*ptr).refresh_cli_detection();
            }

            let scale = window_dpi_scale(self.hwnd);
            let w_px = (SETUP_W_DIP as f32 * scale).round() as i32;
            let h_px = (SETUP_H_DIP as f32 * scale).round() as i32;
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let x = ((screen_w - w_px) / 2).max(16);
            let y = ((screen_h - h_px) / 2).max(16);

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

pub fn needs_cli_setup() -> bool {
    let agy_ready =
        antigravity::has_antigravity_auth() || antigravity::find_agy_executable().is_some();
    let cx_ready = codex::has_codex_auth() || codex::find_codex_executable().is_some();
    !agy_ready || !cx_ready
}

impl SetupState {
    fn ensure_rt(&self) -> Option<ID2D1HwndRenderTarget> {
        let mut slot = self.rt.borrow_mut();
        if slot.is_none() {
            *slot = self.d2d.create_hwnd_target(self.hwnd).ok();
        }
        slot.clone()
    }

    fn refresh_cli_detection(&self) {
        *self.agy_installed.borrow_mut() =
            antigravity::has_antigravity_auth() || antigravity::find_agy_executable().is_some();
        *self.codex_installed.borrow_mut() =
            codex::has_codex_auth() || codex::find_codex_executable().is_some();
    }

    fn hit_test(&self, lparam: LPARAM) -> Option<ButtonId> {
        let scale = window_dpi_scale(self.hwnd);
        let x = ((lparam.0 & 0xFFFF) as i16) as f32 / scale;
        let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as f32 / scale;

        if BTN_CLOSE.contains(x, y) {
            Some(ButtonId::Close)
        } else if BTN_AGY_INSTALL.contains(x, y) {
            Some(ButtonId::InstallAgy)
        } else if BTN_AGY_LOGIN.contains(x, y) {
            Some(ButtonId::LoginAgy)
        } else if BTN_CX_INSTALL.contains(x, y) {
            Some(ButtonId::InstallCodex)
        } else if BTN_CX_LOGIN.contains(x, y) {
            Some(ButtonId::LoginCodex)
        } else if BTN_RECHECK.contains(x, y) {
            Some(ButtonId::Recheck)
        } else if BTN_SKIP.contains(x, y) {
            Some(ButtonId::SkipOrDone)
        } else {
            None
        }
    }

    fn handle_click(&self, btn: ButtonId) {
        match btn {
            ButtonId::Close => unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            },
            ButtonId::InstallAgy => {
                launch_powershell(
                    "Write-Host '正在安装 Antigravity CLI (agy)...' -ForegroundColor Cyan; \
                     irm https://antigravity.google/cli/install.ps1 | iex; \
                     Write-Host ''; \
                     Write-Host '安装步骤已结束！如需登录请运行 agy，完成后点击引导窗口中的「重新检测」。' -ForegroundColor Green",
                );
            }
            ButtonId::LoginAgy => {
                launch_powershell(
                    "$agy = Join-Path $env:LOCALAPPDATA 'agy\\bin\\agy.exe'; \
                     if (Test-Path $agy) { & $agy } \
                     elseif (Get-Command agy -ErrorAction SilentlyContinue) { agy } \
                     else { Write-Host '未检测到 agy，请先点击「一键安装」。' -ForegroundColor Yellow }",
                );
            }
            ButtonId::InstallCodex => {
                launch_powershell(
                    "if (-not (Get-Command npm -ErrorAction SilentlyContinue)) { \
                       Write-Host '未检测到 Node.js / npm，请先安装 Node.js：https://nodejs.org/' -ForegroundColor Yellow; \
                     } else { \
                       Write-Host '正在安装 Codex CLI (@openai/codex)...' -ForegroundColor Cyan; \
                       npm install -g @openai/codex; \
                       Write-Host ''; \
                       Write-Host '安装步骤已结束！请运行 codex login 登录，完成后点击引导窗口中的「重新检测」。' -ForegroundColor Green; \
                     }",
                );
            }
            ButtonId::LoginCodex => {
                launch_powershell(
                    "$codex = Join-Path $env:APPDATA 'npm\\codex.cmd'; \
                     if (Get-Command codex -ErrorAction SilentlyContinue) { codex login } \
                     elseif (Test-Path $codex) { & $codex login } \
                     else { Write-Host '未检测到 codex，请先点击「一键安装」。' -ForegroundColor Yellow }",
                );
            }
            ButtonId::Recheck => {
                self.refresh_cli_detection();
                unsafe {
                    let _ = InvalidateRect(self.hwnd, None, false);
                    let _ = PostMessageW(
                        self.owner_hwnd,
                        WM_APP_REFRESH_REQUEST,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            ButtonId::SkipOrDone => {
                {
                    let mut cfg = self.shared.config.lock().unwrap();
                    cfg.setup_skipped = true;
                    cfg.save();
                }
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    let _ = PostMessageW(
                        self.owner_hwnd,
                        WM_APP_REFRESH_REQUEST,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    fn paint(&self) {
        let Some(rt) = self.ensure_rt() else {
            return;
        };

        let palette = ThemePalette::for_popup();
        let agy_ok = *self.agy_installed.borrow();
        let codex_ok = *self.codex_installed.borrow();
        let hover = *self.hover_btn.borrow();

        let w = SETUP_W_DIP as f32;
        let h = SETUP_H_DIP as f32;

        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&palette.popup_bg));

            draw_rounded_rect(
                &rt,
                0.5,
                0.5,
                w - 0.5,
                h - 0.5,
                10.0,
                1.0,
                palette.card_border,
            );

            // Header
            draw_text(
                &rt,
                "CLI 工具安装引导",
                &self.fmt_title,
                18.0,
                14.0,
                400.0,
                38.0,
                palette.text_primary,
            );

            let subtitle = if agy_ok && codex_ok {
                "两个 CLI 均已就绪，可直接登录或点击完成开始监控。"
            } else {
                "检测到部分 CLI 未安装，可点击一键安装并在终端完成登录，也可以先跳过。"
            };
            draw_text(
                &rt,
                subtitle,
                &self.fmt_subtitle,
                18.0,
                40.0,
                w - 18.0,
                60.0,
                palette.text_secondary,
            );

            // Close button (×)
            self.draw_button(
                &rt,
                BTN_CLOSE,
                "×",
                hover == Some(ButtonId::Close),
                None,
                &palette,
            );

            // Card 1: Antigravity
            self.draw_cli_card(
                &rt,
                ProviderId::Antigravity,
                "Antigravity CLI (agy)",
                "irm https://antigravity.google/cli/install.ps1 | iex",
                agy_ok,
                18.0,
                70.0,
                w - 36.0,
                108.0,
                palette.ag_badge,
                BTN_AGY_INSTALL,
                BTN_AGY_LOGIN,
                hover == Some(ButtonId::InstallAgy),
                hover == Some(ButtonId::LoginAgy),
                &palette,
            );

            // Card 2: Codex
            self.draw_cli_card(
                &rt,
                ProviderId::Codex,
                "Codex CLI (codex)",
                "npm install -g @openai/codex",
                codex_ok,
                18.0,
                186.0,
                w - 36.0,
                108.0,
                palette.cx_badge,
                BTN_CX_INSTALL,
                BTN_CX_LOGIN,
                hover == Some(ButtonId::InstallCodex),
                hover == Some(ButtonId::LoginCodex),
                &palette,
            );

            // Bottom buttons
            self.draw_button(
                &rt,
                BTN_RECHECK,
                "重新检测",
                hover == Some(ButtonId::Recheck),
                None,
                &palette,
            );

            let skip_label = if agy_ok && codex_ok {
                "完成并开始"
            } else {
                "跳过（不再提示）"
            };
            let primary_bg = if agy_ok && codex_ok {
                Some(palette.ok_fill)
            } else {
                None
            };
            self.draw_button(
                &rt,
                BTN_SKIP,
                skip_label,
                hover == Some(ButtonId::SkipOrDone),
                primary_bg,
                &palette,
            );

            if rt.EndDraw(None, None).is_err() {
                *self.rt.borrow_mut() = None;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_cli_card(
        &self,
        rt: &ID2D1HwndRenderTarget,
        id: ProviderId,
        title: &str,
        install_cmd: &str,
        installed: bool,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        accent: D2D1_COLOR_F,
        btn_install: RectF,
        btn_login: RectF,
        hover_install: bool,
        hover_login: bool,
        palette: &ThemePalette,
    ) {
        fill_rounded_rect(rt, x, y, x + w, y + h, 8.0, palette.card_bg);
        draw_rounded_rect(rt, x, y, x + w, y + h, 8.0, 1.0, palette.card_border);

        // Provider icon + title
        draw_provider_icon(
            &self.d2d.d2d_factory,
            rt,
            id,
            x + 12.0,
            y + 12.0,
            18.0,
            accent,
        );
        draw_text(
            rt,
            title,
            &self.fmt_card_title,
            x + 38.0,
            y + 10.0,
            x + w - 90.0,
            y + 32.0,
            palette.text_primary,
        );

        // Status badge on top-right
        let (badge_text, badge_color) = if installed {
            ("已安装", palette.ok_fill)
        } else {
            ("未安装", palette.warn_fill)
        };
        let pill_l = x + w - 72.0;
        let pill_t = y + 12.0;
        let pill_r = x + w - 12.0;
        let pill_b = y + 32.0;
        let pill_bg = D2D1_COLOR_F {
            a: 0.18,
            ..badge_color
        };
        fill_rounded_rect(rt, pill_l, pill_t, pill_r, pill_b, 10.0, pill_bg);
        draw_text(
            rt,
            badge_text,
            &self.fmt_badge,
            pill_l,
            pill_t,
            pill_r,
            pill_b,
            badge_color,
        );

        // Command preview box
        let cmd_t = y + 40.0;
        let cmd_b = y + 64.0;
        fill_rounded_rect(
            rt,
            x + 12.0,
            cmd_t,
            x + w - 12.0,
            cmd_b,
            5.0,
            palette.track_bg,
        );
        draw_text(
            rt,
            install_cmd,
            &self.fmt_cmd,
            x + 20.0,
            cmd_t,
            x + w - 20.0,
            cmd_b,
            palette.text_secondary,
        );

        // Tip on bottom-left of card
        let tip = if installed {
            "已检测到 CLI，可直接打开登录"
        } else {
            "点击一键安装将打开 PowerShell"
        };
        draw_text(
            rt,
            tip,
            &self.fmt_body,
            x + 12.0,
            y + 74.0,
            btn_install.l - 8.0,
            y + 100.0,
            palette.text_secondary,
        );

        // Buttons
        let install_label = if installed { "重新安装" } else { "一键安装" };
        let install_accent = if installed { None } else { Some(accent) };
        self.draw_button(
            rt,
            btn_install,
            install_label,
            hover_install,
            install_accent,
            palette,
        );
        self.draw_button(rt, btn_login, "打开登录", hover_login, None, palette);
    }

    fn draw_button(
        &self,
        rt: &ID2D1HwndRenderTarget,
        rect: RectF,
        label: &str,
        hovered: bool,
        accent: Option<D2D1_COLOR_F>,
        palette: &ThemePalette,
    ) {
        let (bg, fg) = if let Some(mut c) = accent {
            if hovered {
                c.r = (c.r + 0.08).min(1.0);
                c.g = (c.g + 0.08).min(1.0);
                c.b = (c.b + 0.08).min(1.0);
            }
            (c, crate::theme::rgba(16, 18, 22, 1.0))
        } else {
            let b = if hovered {
                palette.button_hover_bg
            } else {
                palette.button_bg
            };
            (b, palette.text_primary)
        };

        fill_rounded_rect(rt, rect.l, rect.t, rect.r, rect.b, 6.0, bg);
        draw_text(
            rt,
            label,
            &self.fmt_btn,
            rect.l,
            rect.t,
            rect.r,
            rect.b,
            fg,
        );
    }
}

fn launch_powershell(script: &str) {
    let _ = Command::new("powershell.exe")
        .args(["-NoExit", "-ExecutionPolicy", "Bypass", "-Command", script])
        .spawn();
}

unsafe extern "system" fn setup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SetupState;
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
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let hit = state.hit_test(lparam);
            let mut slot = state.hover_btn.borrow_mut();
            if *slot != hit {
                *slot = hit;
                drop(slot);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if let Some(btn) = state.hit_test(lparam) {
                state.handle_click(btn);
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
