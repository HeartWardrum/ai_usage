use windows::core::PCWSTR;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_VALUE_TYPE,
};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub is_light: bool,
    pub bar_bg: D2D1_COLOR_F,
    pub bar_border: D2D1_COLOR_F,
    pub popup_bg: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub card_border: D2D1_COLOR_F,
    pub text_primary: D2D1_COLOR_F,
    pub text_secondary: D2D1_COLOR_F,
    pub track_bg: D2D1_COLOR_F,
    pub ag_badge: D2D1_COLOR_F,
    pub cx_badge: D2D1_COLOR_F,
    pub ok_fill: D2D1_COLOR_F,
    pub warn_fill: D2D1_COLOR_F,
    pub crit_fill: D2D1_COLOR_F,
    pub muted_fill: D2D1_COLOR_F,
    pub button_bg: D2D1_COLOR_F,
    pub button_hover_bg: D2D1_COLOR_F,
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a,
    }
}

impl ThemePalette {
    pub fn dark() -> Self {
        Self {
            is_light: false,
            // Matches Win11 dark taskbar tone
            bar_bg: rgba(32, 32, 32, 1.0),
            bar_border: rgba(255, 255, 255, 0.10),
            popup_bg: rgba(32, 32, 34, 1.0),
            card_bg: rgba(44, 44, 48, 1.0),
            card_border: rgba(255, 255, 255, 0.08),
            text_primary: rgba(244, 244, 246, 1.0),
            text_secondary: rgba(168, 172, 182, 1.0),
            track_bg: rgba(255, 255, 255, 0.14),
            ag_badge: rgba(96, 165, 250, 1.0),
            cx_badge: rgba(52, 211, 153, 1.0),
            ok_fill: rgba(52, 211, 153, 1.0),
            warn_fill: rgba(251, 191, 36, 1.0),
            crit_fill: rgba(248, 113, 113, 1.0),
            muted_fill: rgba(120, 124, 134, 0.6),
            button_bg: rgba(58, 58, 64, 1.0),
            button_hover_bg: rgba(74, 74, 82, 1.0),
        }
    }

    pub fn light() -> Self {
        Self {
            is_light: true,
            // Matches Win11 light taskbar tone
            bar_bg: rgba(238, 243, 249, 1.0),
            bar_border: rgba(0, 0, 0, 0.10),
            popup_bg: rgba(246, 248, 251, 1.0),
            card_bg: rgba(255, 255, 255, 1.0),
            card_border: rgba(0, 0, 0, 0.08),
            text_primary: rgba(24, 24, 27, 1.0),
            text_secondary: rgba(100, 108, 120, 1.0),
            track_bg: rgba(0, 0, 0, 0.10),
            ag_badge: rgba(37, 99, 235, 1.0),
            cx_badge: rgba(16, 185, 129, 1.0),
            ok_fill: rgba(16, 185, 129, 1.0),
            warn_fill: rgba(217, 119, 6, 1.0),
            crit_fill: rgba(220, 38, 38, 1.0),
            muted_fill: rgba(156, 163, 175, 0.7),
            button_bg: rgba(232, 236, 242, 1.0),
            button_hover_bg: rgba(218, 224, 234, 1.0),
        }
    }

    pub fn for_taskbar() -> Self {
        if read_light_theme_flag("SystemUsesLightTheme") {
            Self::light()
        } else {
            Self::dark()
        }
    }

    pub fn for_popup() -> Self {
        if read_light_theme_flag("AppsUseLightTheme") {
            Self::light()
        } else {
            Self::dark()
        }
    }

    pub fn bar_fill_color(&self, remaining_percent: f32) -> D2D1_COLOR_F {
        if remaining_percent < 15.0 {
            self.crit_fill
        } else if remaining_percent < 35.0 {
            self.warn_fill
        } else {
            self.ok_fill
        }
    }
}

fn read_light_theme_flag(value_name: &str) -> bool {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut kind = REG_VALUE_TYPE::default();
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val.as_ptr()),
            None,
            Some(&mut kind),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && data != 0
    }
}
