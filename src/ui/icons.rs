use gpui::{Div, Hsla, div, prelude::*, px};

pub const FLUENT_FONT: &str = "Segoe Fluent Icons";

pub mod glyph {
    pub const CALENDAR: &str = "\u{E787}";
    pub const ADD: &str = "\u{E710}";
    pub const SYNC: &str = "\u{E895}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const SEARCH: &str = "\u{E721}";
    pub const SUN: &str = "\u{E706}";
    pub const MOON: &str = "\u{E708}";
    pub const SYSTEM_THEME: &str = "\u{E7F4}";
    pub const BELL: &str = "\u{EA8F}";
    pub const REPEAT: &str = "\u{E8EE}";
    pub const LOCATION: &str = "\u{E707}";
    pub const EDIT: &str = "\u{E70F}";
    pub const DELETE: &str = "\u{E74D}";
    pub const CHECK: &str = "\u{E73E}";
    pub const CHEVRON_LEFT: &str = "\u{E76B}";
    pub const CHEVRON_RIGHT: &str = "\u{E76C}";
    pub const CHEVRON_DOWN: &str = "\u{E70D}";
    pub const WIN_MIN: &str = "\u{E921}";
    pub const WIN_MAX: &str = "\u{E922}";
    pub const WIN_RESTORE: &str = "\u{E923}";
    pub const WIN_CLOSE: &str = "\u{E8BB}";
    pub const WARNING: &str = "\u{E7BA}";
    pub const COPY: &str = "\u{E8C8}";
}

pub fn fluent_icon(code: &'static str, size_px: f32, color: impl Into<Hsla>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .font_family(FLUENT_FONT)
        .text_size(px(size_px))
        .line_height(px(size_px + 2.0))
        .text_color(color)
        .child(code)
}
