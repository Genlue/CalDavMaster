use gpui::{Context, Div, Entity, SharedString, Stateful, div, prelude::*, px};

use crate::models::{AppSettings, Calendar, ThemeMode};
use crate::ui::icons::{fluent_icon, glyph};
use crate::ui::input::TextInput;
use crate::ui::theme::{Win11Theme, parse_hex_color};
use crate::ui::widgets::{
    chip_button, danger_button, form_field, primary_button, secondary_button,
};

pub const CALENDAR_COLOR_PALETTE: &[(&str, &str)] = &[
    ("#0067C0", "Fluent 蓝"),
    ("#107C10", "森林绿"),
    ("#8764B8", "薰衣草紫"),
    ("#D83B01", "活力橙"),
    ("#038387", "青碧蓝"),
    ("#C239B3", "品红"),
    ("#CA5010", "琥珀"),
    ("#4F6BED", "靛青"),
];

#[derive(Clone)]
pub struct EventEditorState {
    pub editing_event_id: Option<String>,
    pub title_input: Entity<TextInput>,
    pub start_date_input: Entity<TextInput>,
    pub start_time_input: Entity<TextInput>,
    pub end_date_input: Entity<TextInput>,
    pub end_time_input: Entity<TextInput>,
    pub location_input: Entity<TextInput>,
    pub desc_input: Entity<TextInput>,
    pub calendar_id: String,
    pub all_day: bool,
    pub reminder_minutes: Option<i32>,
    pub rrule_preset: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone)]
pub struct AccountEditorState {
    pub editing_account_id: Option<String>,
    pub name_input: Entity<TextInput>,
    pub server_url_input: Entity<TextInput>,
    pub username_input: Entity<TextInput>,
    pub password_input: Entity<TextInput>,
    pub testing: bool,
    pub status_message: Option<(bool, String)>,
}

#[derive(Clone)]
pub struct CalendarEditorState {
    pub editing_calendar_id: Option<String>,
    pub is_local: bool,
    pub name_input: Entity<TextInput>,
    pub color: String,
}

#[derive(Clone, Copy)]
pub enum EventQuickAction {
    DateToday,
    DateTomorrow,
    DateDayAfter,
    DateNextMonday,
    ShiftDays(i64),
    DurationMins(i64),
    ShiftStartMins(i64),
    DuplicateAsNew,
}

pub fn render_event_modal<V: 'static>(
    state: &EventEditorState,
    calendars: &[Calendar],
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_save: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_delete: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_toggle_all_day: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_pick_calendar: impl Fn(&mut V, String, &mut Context<V>) + Copy + 'static,
    on_pick_reminder: impl Fn(&mut V, Option<i32>, &mut Context<V>) + Copy + 'static,
    on_pick_rrule: impl Fn(&mut V, Option<String>, &mut Context<V>) + Copy + 'static,
    on_quick_action: impl Fn(&mut V, EventQuickAction, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let is_edit = state.editing_event_id.is_some();
    let reminder_options: &[(Option<i32>, &str)] = &[
        (None, "无提醒"),
        (Some(0), "准时"),
        (Some(5), "提前5分"),
        (Some(15), "提前15分"),
        (Some(30), "提前30分"),
        (Some(60), "提前1小时"),
        (Some(1440), "提前1天"),
    ];
    let rrule_options: &[(Option<&str>, &str)] = &[
        (None, "不重复"),
        (Some("FREQ=DAILY"), "每天"),
        (Some("FREQ=WEEKLY"), "每周"),
        (Some("FREQ=MONTHLY"), "每月"),
        (Some("FREQ=YEARLY"), "每年"),
    ];

    let quick_date_pills = [
        ("今天", EventQuickAction::DateToday),
        ("明天", EventQuickAction::DateTomorrow),
        ("后天", EventQuickAction::DateDayAfter),
        ("下周一", EventQuickAction::DateNextMonday),
        ("-1天", EventQuickAction::ShiftDays(-1)),
        ("+1天", EventQuickAction::ShiftDays(1)),
    ];

    let quick_dur_pills = [
        ("30分", EventQuickAction::DurationMins(30)),
        ("1小时", EventQuickAction::DurationMins(60)),
        ("2小时", EventQuickAction::DurationMins(120)),
        ("-30分", EventQuickAction::ShiftStartMins(-30)),
        ("+30分", EventQuickAction::ShiftStartMins(30)),
    ];

    let modal_card = div()
        .id("event-modal-card")
        .w(px(560.))
        .max_h(px(720.))
        .rounded(px(10.))
        .bg(theme.elevated_bg)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(if is_edit { "编辑日程" } else { "新建日程" }),
                )
                .child(
                    div()
                        .id("event-modal-x")
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(fluent_icon(glyph::WIN_CLOSE, 11.0, theme.text_muted)),
                ),
        )
        .child(
            div()
                .id("event-modal-scroll")
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(11.))
                .overflow_y_scroll()
                .child(form_field("日程标题", theme, state.title_input.clone()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("所属日历"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(calendars.iter().map(|cal| {
                                    let cid = cal.id.clone();
                                    let selected = state.calendar_id == cal.id;
                                    let dot_color = parse_hex_color(&cal.color);
                                    chip_button(
                                        SharedString::from(format!("pick-cal-{}", cal.id)),
                                        cal.name.clone(),
                                        selected,
                                        theme,
                                    )
                                    .gap(px(6.))
                                    .child(div().w(px(8.)).h(px(8.)).rounded(px(4.)).bg(dot_color))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        on_pick_calendar(this, cid.clone(), cx);
                                    }))
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("快捷日期与时间"),
                        )
                        .child(
                            chip_button("toggle-all-day", "全天日程", state.all_day, theme)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    on_toggle_all_day(this, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(5.))
                        .children(quick_date_pills.into_iter().map(|(label, act)| {
                            chip_button(
                                SharedString::from(format!("qd-{}", label)),
                                label,
                                false,
                                theme,
                            )
                            .h(px(24.))
                            .px(px(8.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_quick_action(this, act, cx);
                            }))
                        }))
                        .when(!state.all_day, |el| {
                            el.children(quick_dur_pills.into_iter().map(|(label, act)| {
                                chip_button(
                                    SharedString::from(format!("qt-{}", label)),
                                    label,
                                    false,
                                    theme,
                                )
                                .h(px(24.))
                                .px(px(8.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    on_quick_action(this, act, cx);
                                }))
                            }))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(div().flex_1().child(form_field(
                            "开始日期 (YYYY-MM-DD)",
                            theme,
                            state.start_date_input.clone(),
                        )))
                        .when(!state.all_day, |el| {
                            el.child(div().w(px(120.)).child(form_field(
                                "开始时间 (HH:MM)",
                                theme,
                                state.start_time_input.clone(),
                            )))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(div().flex_1().child(form_field(
                            "结束日期 (YYYY-MM-DD)",
                            theme,
                            state.end_date_input.clone(),
                        )))
                        .when(!state.all_day, |el| {
                            el.child(div().w(px(120.)).child(form_field(
                                "结束时间 (HH:MM)",
                                theme,
                                state.end_time_input.clone(),
                            )))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("Windows 通知提醒"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(reminder_options.iter().map(|&(val, label)| {
                                    let selected = state.reminder_minutes == val;
                                    chip_button(
                                        SharedString::from(format!("rem-opt-{}", label)),
                                        label,
                                        selected,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        on_pick_reminder(this, val, cx);
                                    }))
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("重复规则 (RRULE)"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .children(rrule_options.iter().map(|&(val, label)| {
                                    let selected = state.rrule_preset.as_deref() == val;
                                    let owned = val.map(str::to_string);
                                    chip_button(
                                        SharedString::from(format!("rrule-opt-{}", label)),
                                        label,
                                        selected,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        on_pick_rrule(this, owned.clone(), cx);
                                    }))
                                })),
                        ),
                )
                .child(form_field("地点", theme, state.location_input.clone()))
                .child(form_field("备注说明", theme, state.desc_input.clone()))
                .when_some(state.error_message.as_ref(), |el, err| {
                    el.child(
                        div()
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(theme.danger_soft)
                            .border_1()
                            .border_color(theme.danger)
                            .text_size(px(12.))
                            .text_color(theme.danger)
                            .child(err.clone()),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(6.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(
                    div().flex().gap(px(6.)).when(is_edit, |el| {
                        el.child(
                            danger_button("ev-delete-btn", "删除", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_delete(this, cx))),
                        )
                        .child(
                            secondary_button("ev-dup-btn", "复制一份", theme).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    on_quick_action(this, EventQuickAction::DuplicateAsNew, cx)
                                },
                            )),
                        )
                    }),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            secondary_button("ev-cancel-btn", "取消", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx))),
                        )
                        .child(
                            primary_button("ev-save-btn", "保存并同步", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_save(this, cx))),
                        ),
                ),
        );

    div()
        .id("event-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.overlay_bg)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(modal_card)
}

pub fn render_account_modal<V: 'static>(
    state: &AccountEditorState,
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_apply_preset: impl Fn(&mut V, &str, &str, &mut Context<V>) + Copy + 'static,
    on_test: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_save: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let presets = [
        ("Nextcloud", "https://cloud.example.com/remote.php/dav"),
        ("iCloud", "https://caldav.icloud.com"),
        ("Fastmail", "https://caldav.fastmail.com/dav/principals"),
        ("Radicale", "http://127.0.0.1:5232"),
        ("群晖", "https://nas.example.com:5001/caldav"),
    ];
    let is_edit = state.editing_account_id.is_some();

    let modal_card = div()
        .id("account-modal-card")
        .w(px(500.))
        .rounded(px(10.))
        .bg(theme.elevated_bg)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(if is_edit {
                            "编辑 CalDAV 账户"
                        } else {
                            "添加 CalDAV 日历账户"
                        }),
                )
                .child(
                    div()
                        .id("acc-modal-x")
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(fluent_icon(glyph::WIN_CLOSE, 11.0, theme.text_muted)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(presets.iter().map(|&(label, url)| {
                    chip_button(
                        SharedString::from(format!("preset-{}", label)),
                        label,
                        false,
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        on_apply_preset(this, label, url, cx);
                    }))
                })),
        )
        .child(form_field("账户名称", theme, state.name_input.clone()))
        .child(form_field(
            "CalDAV 服务器地址",
            theme,
            state.server_url_input.clone(),
        ))
        .child(form_field("用户名 / 邮箱", theme, state.username_input.clone()))
        .child(form_field(
            "密码 / 应用专用密码",
            theme,
            state.password_input.clone(),
        ))
        .when_some(state.status_message.as_ref(), |el, (ok, msg)| {
            el.child(
                div()
                    .p(px(8.))
                    .rounded(px(6.))
                    .bg(if *ok {
                        theme.accent_soft
                    } else {
                        theme.danger_soft
                    })
                    .border_1()
                    .border_color(if *ok { theme.accent } else { theme.danger })
                    .text_size(px(12.))
                    .text_color(if *ok {
                        theme.text_primary
                    } else {
                        theme.danger
                    })
                    .child(msg.clone()),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(6.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(
                    secondary_button(
                        "acc-test-btn",
                        if state.testing {
                            "正在测试连接..."
                        } else {
                            "测试连接"
                        },
                        theme,
                    )
                    .on_click(cx.listener({
                        let testing = state.testing;
                        move |this, _, _, cx| {
                            if !testing {
                                on_test(this, cx);
                            }
                        }
                    })),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            secondary_button("acc-cancel-btn", "取消", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx))),
                        )
                        .child(
                            primary_button("acc-save-btn", "保存并同步", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_save(this, cx))),
                        ),
                ),
        );

    div()
        .id("account-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.overlay_bg)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(modal_card)
}

pub fn render_calendar_modal<V: 'static>(
    state: &CalendarEditorState,
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_pick_color: impl Fn(&mut V, String, &mut Context<V>) + Copy + 'static,
    on_save: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_export_ics: impl Fn(&mut V, &mut Context<V>) + 'static,
    on_delete: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let is_edit = state.editing_calendar_id.is_some();
    let can_delete = state.is_local
        && state
            .editing_calendar_id
            .as_deref()
            .map(|id| id != "local-default")
            .unwrap_or(false);

    let card = div()
        .id("calendar-modal-card")
        .w(px(440.))
        .rounded(px(10.))
        .bg(theme.elevated_bg)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(14.))
        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(if is_edit {
                            "日历属性与颜色"
                        } else {
                            "新建本地日历"
                        }),
                )
                .child(
                    div()
                        .id("cal-modal-x")
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(fluent_icon(glyph::WIN_CLOSE, 11.0, theme.text_muted)),
                ),
        )
        .child(form_field("日历名称", theme, state.name_input.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text_secondary)
                        .child("主题颜色"),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.))
                        .children(CALENDAR_COLOR_PALETTE.iter().map(|&(hex, label)| {
                            let c = parse_hex_color(hex);
                            let selected = state.color.eq_ignore_ascii_case(hex);
                            let hex_owned = hex.to_string();
                            div()
                                .id(SharedString::from(format!("cal-col-{}", hex)))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(9.))
                                .h(px(28.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(if selected { theme.accent } else { theme.border })
                                .bg(if selected {
                                    theme.accent_soft
                                } else {
                                    theme.card_bg
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    on_pick_color(this, hex_owned.clone(), cx);
                                }))
                                .child(div().w(px(12.)).h(px(12.)).rounded(px(6.)).bg(c))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_primary)
                                        .child(label),
                                )
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(8.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .when(is_edit, |el| {
                            el.child(
                                secondary_button("cal-export-ics", "导出 .ics", theme).on_click(
                                    cx.listener(move |this, _, _, cx| on_export_ics(this, cx)),
                                ),
                            )
                        })
                        .when(can_delete, |el| {
                            el.child(
                                danger_button("cal-delete-btn", "删除", theme).on_click(
                                    cx.listener(move |this, _, _, cx| on_delete(this, cx)),
                                ),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            secondary_button("cal-cancel-btn", "取消", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx))),
                        )
                        .child(
                            primary_button("cal-save-btn", "保存", theme)
                                .on_click(cx.listener(move |this, _, _, cx| on_save(this, cx))),
                        ),
                ),
        );

    div()
        .id("calendar-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.overlay_bg)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(card)
}

pub fn render_settings_modal<V: 'static>(
    settings: &AppSettings,
    theme: Win11Theme,
    test_toast_status: Option<&String>,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_update: impl Fn(&mut V, AppSettings, &mut Context<V>) + Copy + 'static,
    on_toggle_startup: impl Fn(&mut V, bool, &mut Context<V>) + Copy + 'static,
    on_test_notification: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_import_ics: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_export_all_ics: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_hide_to_tray: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let intervals = [
        (1u32, "1分钟"),
        (5, "5分钟"),
        (15, "15分钟"),
        (30, "30分钟"),
        (0, "仅手动"),
    ];
    let themes = [
        (ThemeMode::System, "跟随 Win11"),
        (ThemeMode::Light, "浅色"),
        (ThemeMode::Dark, "深色"),
    ];

    let card = div()
        .id("settings-modal-card")
        .w(px(520.))
        .max_h(px(700.))
        .rounded(px(10.))
        .bg(theme.elevated_bg)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .p(px(20.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child("应用设置与数据管理"),
                )
                .child(
                    div()
                        .id("set-modal-x")
                        .w(px(26.))
                        .h(px(26.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
                        .child(fluent_icon(glyph::WIN_CLOSE, 11.0, theme.text_muted)),
                ),
        )
        .child(
            div()
                .id("settings-scroll-body")
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(12.))
                .overflow_y_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("外观主题"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .children(themes.iter().map(|&(m, label)| {
                                    let s_clone = settings.clone();
                                    chip_button(
                                        SharedString::from(format!("theme-{:?}", m)),
                                        label,
                                        settings.theme == m,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = s_clone.clone();
                                        next.theme = m;
                                        on_update(this, next, cx);
                                    }))
                                })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("CalDAV 自动同步频率"),
                        )
                        .child(
                            div().flex().flex_wrap().gap(px(6.)).children(
                                intervals.iter().map(|&(mins, label)| {
                                    let s_clone = settings.clone();
                                    chip_button(
                                        SharedString::from(format!("sync-int-{}", mins)),
                                        label,
                                        settings.sync_interval_minutes == mins,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = s_clone.clone();
                                        next.sync_interval_minutes = mins;
                                        on_update(this, next, cx);
                                    }))
                                }),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child("Windows 11 桌面通知提醒"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_muted)
                                        .child("日程到期前通过 Windows 通知中心弹窗并播放提醒音效"),
                                ),
                        )
                        .child({
                            let s_clone = settings.clone();
                            chip_button(
                                "toggle-notify",
                                if settings.notifications_enabled {
                                    "已开启"
                                } else {
                                    "已关闭"
                                },
                                settings.notifications_enabled,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut next = s_clone.clone();
                                next.notifications_enabled = !next.notifications_enabled;
                                on_update(this, next, cx);
                            }))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child("关闭窗口时最小化到系统托盘"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_muted)
                                        .child("保持后台运行以持续同步 CalDAV 并触发定时通知"),
                                ),
                        )
                        .child({
                            let s_clone = settings.clone();
                            chip_button(
                                "toggle-tray",
                                if settings.minimize_to_tray {
                                    "已开启"
                                } else {
                                    "直接退出"
                                },
                                settings.minimize_to_tray,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut next = s_clone.clone();
                                next.minimize_to_tray = !next.minimize_to_tray;
                                on_update(this, next, cx);
                            }))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.text_primary)
                                        .child("开机自动启动（静默驻留托盘）"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_muted)
                                        .child("登录 Windows 11 后自动后台启动，确保日程通知不遗漏"),
                                ),
                        )
                        .child({
                            let next_val = !settings.launch_at_startup;
                            chip_button(
                                "toggle-startup",
                                if settings.launch_at_startup {
                                    "已启用"
                                } else {
                                    "未启用"
                                },
                                settings.launch_at_startup,
                                theme,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_toggle_startup(this, next_val, cx);
                            }))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child("每周起始日"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child({
                                    let s_clone = settings.clone();
                                    chip_button(
                                        "fdow-1",
                                        "周一",
                                        settings.first_day_of_week == 1,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = s_clone.clone();
                                        next.first_day_of_week = 1;
                                        on_update(this, next, cx);
                                    }))
                                })
                                .child({
                                    let s_clone = settings.clone();
                                    chip_button(
                                        "fdow-0",
                                        "周日",
                                        settings.first_day_of_week == 0,
                                        theme,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = s_clone.clone();
                                        next.first_day_of_week = 0;
                                        on_update(this, next, cx);
                                    }))
                                }),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text_secondary)
                                .child("iCalendar (.ics) 导入与备份"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    secondary_button("btn-import-ics", "导入 .ics", theme)
                                        .h(px(28.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            on_import_ics(this, cx);
                                        })),
                                )
                                .child(
                                    secondary_button("btn-export-all-ics", "导出备份", theme)
                                        .h(px(28.))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            on_export_all_ics(this, cx);
                                        })),
                                ),
                        ),
                )
                .when_some(test_toast_status, |el, msg| {
                    el.child(
                        div()
                            .p(px(8.))
                            .rounded(px(6.))
                            .bg(theme.accent_soft)
                            .text_size(px(12.))
                            .text_color(theme.text_primary)
                            .child(msg.clone()),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(6.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            secondary_button("test-win11-toast", "发送测试通知", theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    on_test_notification(this, cx);
                                }),
                            ),
                        )
                        .child(
                            secondary_button("settings-hide-tray", "收起至托盘", theme).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    on_hide_to_tray(this, cx);
                                }),
                            ),
                        ),
                )
                .child(
                    primary_button("set-done-btn", "完成", theme)
                        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx))),
                ),
        );

    div()
        .id("settings-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme.overlay_bg)
        .flex()
        .items_center()
        .justify_center()
        .on_click(cx.listener(move |this, _, _, cx| on_close(this, cx)))
        .child(card)
}
