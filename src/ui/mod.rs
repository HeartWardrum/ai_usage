pub mod bar_window;
pub mod popup_window;
pub mod setup_window;
pub mod taskbar;
pub mod tray;

use crate::model::ProviderId;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D_POINT_2F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_TEXT_ALIGNMENT,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, WM_APP};

/// Custom window messages dispatched to the bar window (main message owner).
pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_DATA_UPDATED: u32 = WM_APP + 2;
pub const WM_APP_REFRESH_REQUEST: u32 = WM_APP + 3;
pub const WM_APP_FULLSCREEN_ENDED: u32 = WM_APP + 4;
pub const WM_APP_FOREGROUND_CHANGED: u32 = WM_APP + 5;

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn window_dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        1.0
    } else {
        dpi as f32 / 96.0
    }
}

pub fn apply_win11_corners(hwnd: HWND, preference: DWM_WINDOW_CORNER_PREFERENCE) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &preference as *const _ as *const _,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

pub struct D2DContext {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
}

impl D2DContext {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Self {
                d2d_factory,
                dwrite_factory,
            })
        }
    }

    pub fn create_hwnd_target(&self, hwnd: HWND) -> windows::core::Result<ID2D1HwndRenderTarget> {
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;
            let dpi = GetDpiForWindow(hwnd) as f32;
            let dpi = if dpi <= 0.0 { 96.0 } else { dpi };

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U { width, height },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            self.d2d_factory
                .CreateHwndRenderTarget(&rt_props, &hwnd_props)
        }
    }

    pub fn create_text_format(
        &self,
        font_family: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        h_align: DWRITE_TEXT_ALIGNMENT,
        v_align: DWRITE_PARAGRAPH_ALIGNMENT,
    ) -> windows::core::Result<IDWriteTextFormat> {
        let family = to_wide(font_family);
        let locale = to_wide("zh-CN");
        unsafe {
            let fmt = self.dwrite_factory.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                PCWSTR(locale.as_ptr()),
            )?;
            let _ = fmt.SetTextAlignment(h_align);
            let _ = fmt.SetParagraphAlignment(v_align);
            Ok(fmt)
        }
    }
}

pub fn fill_rounded_rect(
    rt: &ID2D1HwndRenderTarget,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                radiusX: radius,
                radiusY: radius,
            };
            rt.FillRoundedRectangle(&rr, &brush);
        }
    }
}

pub fn draw_rounded_rect(
    rt: &ID2D1HwndRenderTarget,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    stroke_width: f32,
    color: D2D1_COLOR_F,
) {
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let rr = D2D1_ROUNDED_RECT {
                rect: windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                radiusX: radius,
                radiusY: radius,
            };
            rt.DrawRoundedRectangle(&rr, &brush, stroke_width, None);
        }
    }
}

pub fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    color: D2D1_COLOR_F,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        if let Ok(brush) = rt.CreateSolidColorBrush(&color, None) {
            let rect = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
                left,
                top,
                right,
                bottom,
            };
            rt.DrawText(
                &wide,
                fmt,
                &rect,
                &brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_CLIP,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }
}

/// Draw a vector brand icon for Antigravity or Codex inside the square `(x, y, size)`.
pub fn draw_provider_icon(
    factory: &ID2D1Factory,
    rt: &ID2D1HwndRenderTarget,
    id: ProviderId,
    x: f32,
    y: f32,
    size: f32,
    color: D2D1_COLOR_F,
) {
    match id {
        ProviderId::Antigravity => draw_antigravity_icon(factory, rt, x, y, size, color),
        ProviderId::Codex => draw_codex_icon(rt, x, y, size, color),
    }
}

/// Stylized Antigravity upward delta / chevron emblem.
fn draw_antigravity_icon(
    factory: &ID2D1Factory,
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    size: f32,
    color: D2D1_COLOR_F,
) {
    let pt = |nx: f32, ny: f32| D2D_POINT_2F {
        x: x + nx * size,
        y: y + ny * size,
    };

    unsafe {
        let Ok(brush) = rt.CreateSolidColorBrush(&color, None) else {
            return;
        };
        let Ok(geo) = factory.CreatePathGeometry() else {
            return;
        };
        let Ok(sink) = geo.Open() else {
            return;
        };

        // Crisp upward Antigravity "A" chevron silhouette
        sink.BeginFigure(pt(0.50, 0.06), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt(0.92, 0.90));
        sink.AddLine(pt(0.71, 0.90));
        sink.AddLine(pt(0.50, 0.48));
        sink.AddLine(pt(0.29, 0.90));
        sink.AddLine(pt(0.08, 0.90));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        let _ = sink.Close();

        rt.FillGeometry(&geo, &brush, None);

        // Floating gravity orb under the arch
        let orb_color = D2D1_COLOR_F {
            r: (color.r + 0.25).min(1.0),
            g: (color.g + 0.25).min(1.0),
            b: 1.0,
            a: color.a,
        };
        if let Ok(orb_brush) = rt.CreateSolidColorBrush(&orb_color, None) {
            let orb = D2D1_ELLIPSE {
                point: pt(0.50, 0.78),
                radiusX: size * 0.13,
                radiusY: size * 0.13,
            };
            rt.FillEllipse(&orb, &orb_brush);
        }
    }
}

/// Stylized Codex / OpenAI 6-petal interlocking rosette emblem.
fn draw_codex_icon(
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    size: f32,
    color: D2D1_COLOR_F,
) {
    let cx = x + size * 0.5;
    let cy = y + size * 0.5;
    let orbit = size * 0.21;
    let petal_r = size * 0.20;
    let stroke = (size * 0.115).max(1.2);

    unsafe {
        let Ok(brush) = rt.CreateSolidColorBrush(&color, None) else {
            return;
        };
        for i in 0..6 {
            let angle = (i as f32) * std::f32::consts::FRAC_PI_3 - std::f32::consts::FRAC_PI_6;
            let px = cx + orbit * angle.cos();
            let py = cy + orbit * angle.sin();
            let ellipse = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: px, y: py },
                radiusX: petal_r,
                radiusY: petal_r,
            };
            rt.DrawEllipse(&ellipse, &brush, stroke, None);
        }
    }
}

/// Draw a segmented battery gauge with outer shell, positive terminal nub, and discrete cells.
#[allow(clippy::too_many_arguments)]
pub fn draw_battery_gauge(
    rt: &ID2D1HwndRenderTarget,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    segments: usize,
    fill_pct: Option<f32>,
    fill_color: D2D1_COLOR_F,
    border_color: D2D1_COLOR_F,
    empty_cell_color: D2D1_COLOR_F,
) {
    let tip_w = if h >= 12.0 { 3.0 } else { 2.0 };
    let tip_gap = 0.8;
    let body_w = (w - tip_w - tip_gap).max(8.0);
    let radius = if h >= 12.0 { 3.0 } else { 2.0 };
    let stroke = if h >= 12.0 { 1.3 } else { 1.05 };

    // Battery body outline
    draw_rounded_rect(rt, x, y, x + body_w, y + h, radius, stroke, border_color);

    // Battery positive terminal nub on the right
    let tip_h = (h * 0.44).max(3.5);
    let tip_y = y + (h - tip_h) / 2.0;
    fill_rounded_rect(
        rt,
        x + body_w + tip_gap,
        tip_y,
        x + body_w + tip_gap + tip_w,
        tip_y + tip_h,
        1.0,
        border_color,
    );

    if segments == 0 {
        return;
    }

    let pad = if h >= 12.0 { 2.5 } else { 1.8 };
    let gap = if h >= 12.0 { 2.2 } else { 1.3 };
    let inner_x = x + pad;
    let inner_y = y + pad;
    let inner_w = (body_w - pad * 2.0).max(2.0);
    let inner_h = (h - pad * 2.0).max(2.0);
    let total_gap = gap * (segments.saturating_sub(1) as f32);
    let cell_w = ((inner_w - total_gap) / (segments as f32)).max(1.5);
    let cell_r = if h >= 12.0 { 1.5 } else { 0.8 };

    let filled_exact = fill_pct
        .map(|p| (p.clamp(0.0, 100.0) / 100.0) * (segments as f32))
        .unwrap_or(0.0);

    for i in 0..segments {
        let cx = inner_x + (i as f32) * (cell_w + gap);
        // Empty cell background slot
        fill_rounded_rect(
            rt,
            cx,
            inner_y,
            cx + cell_w,
            inner_y + inner_h,
            cell_r,
            empty_cell_color,
        );

        let cell_fill = (filled_exact - i as f32).clamp(0.0, 1.0);
        if cell_fill >= 0.95 {
            fill_rounded_rect(
                rt,
                cx,
                inner_y,
                cx + cell_w,
                inner_y + inner_h,
                cell_r,
                fill_color,
            );
        } else if cell_fill > 0.08 {
            let part_w = (cell_w * cell_fill).max(1.4);
            fill_rounded_rect(
                rt,
                cx,
                inner_y,
                cx + part_w,
                inner_y + inner_h,
                cell_r,
                fill_color,
            );
        }
    }
}
