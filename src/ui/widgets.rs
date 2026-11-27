use gpui::{App, Div, ElementId, SharedString, Stateful, Window, div, prelude::*, px, rgb};

use crate::ui::icons::FLUENT_FONT;
use crate::ui::theme::Win11Theme;

pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: Win11Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(14.))
        .h(px(32.))
        .rounded(px(6.))
        .bg(theme.accent)
        .text_color(theme.accent_fg)
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.bg(theme.accent_hover))
        .active(|s| s.opacity(0.9))
        .child(label.into())
}

pub fn secondary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: Win11Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(12.))
        .h(px(32.))
        .rounded(px(6.))
        .bg(theme.card_bg)
        .border_1()
        .border_color(theme.border)
        .text_color(theme.text_primary)
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|s| s.bg(theme.card_hover_bg))
        .active(|s| s.opacity(0.85))
        .child(label.into())
}

pub fn danger_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: Win11Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .px(px(12.))
        .h(px(32.))
        .rounded(px(6.))
        .bg(theme.danger_soft)
        .border_1()
        .border_color(theme.danger)
        .text_color(theme.danger)
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(label.into())
}

pub fn chip_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: Win11Theme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px(px(10.))
        .h(px(28.))
        .rounded(px(6.))
        .bg(if selected {
            theme.accent_soft
        } else {
            theme.card_bg
        })
        .border_1()
        .border_color(if selected { theme.accent } else { theme.border })
        .text_color(if selected {
            theme.accent
        } else {
            theme.text_secondary
        })
        .text_size(px(12.))
        .font_weight(if selected {
            gpui::FontWeight::SEMIBOLD
        } else {
            gpui::FontWeight::NORMAL
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme.card_hover_bg))
        .child(label.into())
}

pub fn form_field(
    label: impl Into<SharedString>,
    theme: Win11Theme,
    child: impl IntoElement,
) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(5.))
        .w_full()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text_secondary)
                .child(label.into()),
        )
        .child(child)
}

pub fn win_caption_button(
    id: impl Into<ElementId>,
    glyph_code: &'static str,
    area: gpui::WindowControlArea,
    is_close: bool,
    theme: Win11Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .window_control_area(area)
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h(px(36.))
        .font_family(FLUENT_FONT)
        .text_size(px(10.))
        .text_color(theme.text_primary)
        .cursor_pointer()
        .hover(move |s| {
            if is_close {
                s.bg(rgb(0xC42B1C)).text_color(rgb(0xFFFFFF))
            } else {
                s.bg(theme.card_hover_bg)
            }
        })
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(glyph_code)
}
