use gpui::{Hsla, Rgba, WindowAppearance, rgb, rgba};

#[derive(Clone, Copy)]
pub struct Win11Theme {
    pub is_dark: bool,
    pub window_bg: Rgba,
    pub titlebar_bg: Rgba,
    pub sidebar_bg: Rgba,
    pub card_bg: Rgba,
    pub card_hover_bg: Rgba,
    pub elevated_bg: Rgba,
    pub input_bg: Rgba,
    pub border: Rgba,
    pub border_subtle: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_hover: Rgba,
    pub accent_fg: Rgba,
    pub accent_soft: Rgba,
    pub danger: Rgba,
    pub danger_soft: Rgba,
    pub success: Rgba,
    pub today_ring: Rgba,
    pub now_line: Rgba,
    pub weekend_bg: Rgba,
    pub other_month_bg: Rgba,
    pub overlay_bg: Rgba,
}

impl Win11Theme {
    pub fn light() -> Self {
        Self {
            is_dark: false,
            window_bg: rgb(0xF3F3F3),
            titlebar_bg: rgb(0xEAECEF),
            sidebar_bg: rgb(0xF7F8FA),
            card_bg: rgb(0xFFFFFF),
            card_hover_bg: rgb(0xEEF2F6),
            elevated_bg: rgb(0xFFFFFF),
            input_bg: rgb(0xFFFFFF),
            border: rgb(0xD8DEE6),
            border_subtle: rgb(0xE6EBF1),
            text_primary: rgb(0x181A1F),
            text_secondary: rgb(0x475569),
            text_muted: rgb(0x64748B),
            accent: rgb(0x0067C0),
            accent_hover: rgb(0x005A9E),
            accent_fg: rgb(0xFFFFFF),
            accent_soft: rgb(0xDCEEFF),
            danger: rgb(0xC42B1C),
            danger_soft: rgb(0xFDE7E9),
            success: rgb(0x107C10),
            today_ring: rgb(0x0067C0),
            now_line: rgb(0xD13438),
            weekend_bg: rgb(0xF8FAFC),
            other_month_bg: rgb(0xF0F2F5),
            overlay_bg: rgba(0x0F172A55),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            window_bg: rgb(0x18181B),
            titlebar_bg: rgb(0x121215),
            sidebar_bg: rgb(0x1F1F24),
            card_bg: rgb(0x27272D),
            card_hover_bg: rgb(0x32323A),
            elevated_bg: rgb(0x25252B),
            input_bg: rgb(0x16161A),
            border: rgb(0x3B3B45),
            border_subtle: rgb(0x2E2E36),
            text_primary: rgb(0xF4F4F5),
            text_secondary: rgb(0xC4C4CC),
            text_muted: rgb(0x8E8E98),
            accent: rgb(0x60CDFF),
            accent_hover: rgb(0x7CD6FF),
            accent_fg: rgb(0x0B1524),
            accent_soft: rgb(0x183B56),
            danger: rgb(0xFF7B7B),
            danger_soft: rgb(0x4C1D24),
            success: rgb(0x6CCB5F),
            today_ring: rgb(0x60CDFF),
            now_line: rgb(0xFF6B6B),
            weekend_bg: rgb(0x1C1C21),
            other_month_bg: rgb(0x131317),
            overlay_bg: rgba(0x00000088),
        }
    }

    pub fn from_appearance(appearance: WindowAppearance, mode: crate::models::ThemeMode) -> Self {
        match mode {
            crate::models::ThemeMode::Light => Self::light(),
            crate::models::ThemeMode::Dark => Self::dark(),
            crate::models::ThemeMode::System => {
                let win_dark = crate::win11::is_system_dark_mode();
                let gpui_dark = matches!(
                    appearance,
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                );
                if win_dark || gpui_dark {
                    Self::dark()
                } else {
                    Self::light()
                }
            }
        }
    }
}

pub fn parse_hex_color(hex: &str) -> Rgba {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let Ok(rgb_val) = u32::from_str_radix(clean, 16) {
            return rgba((rgb_val << 8) | 0xFF);
        }
    } else if clean.len() == 8 {
        if let Ok(rgba_val) = u32::from_str_radix(clean, 16) {
            return rgba(rgba_val);
        }
    }
    rgb(0x0067C0)
}

pub fn contrast_text_on(bg: Rgba) -> Rgba {
    let lum = 0.2126 * bg.r + 0.7152 * bg.g + 0.0722 * bg.b;
    if lum > 0.52 {
        rgb(0x111827)
    } else {
        rgb(0xFFFFFF)
    }
}

pub fn with_alpha(color: Rgba, alpha: f32) -> Hsla {
    let mut hsla: Hsla = color.into();
    hsla.a = alpha;
    hsla
}
