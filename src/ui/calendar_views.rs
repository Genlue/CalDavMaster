use chrono::{Datelike, Duration, Local, NaiveDate, Timelike};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Pixels, Point, ScrollHandle, SharedString, div,
    prelude::*, px, relative,
};

use crate::models::{EventOccurrence, ScheduleEvent, SyncStatus};
use crate::ui::icons::{fluent_icon, glyph};
use crate::ui::theme::{Win11Theme, parse_hex_color, with_alpha};

pub fn weekday_names(first_day_of_week: u8) -> [&'static str; 7] {
    if first_day_of_week == 0 {
        ["周日", "周一", "周二", "周三", "周四", "周五", "周六"]
    } else {
        ["周一", "周二", "周三", "周四", "周五", "周六", "周日"]
    }
}

pub fn weekday_cn(date: NaiveDate) -> &'static str {
    match date.weekday() {
        chrono::Weekday::Mon => "周一",
        chrono::Weekday::Tue => "周二",
        chrono::Weekday::Wed => "周三",
        chrono::Weekday::Thu => "周四",
        chrono::Weekday::Fri => "周五",
        chrono::Weekday::Sat => "周六",
        chrono::Weekday::Sun => "周日",
    }
}

pub fn week_start_for(date: NaiveDate, first_day_of_week: u8) -> NaiveDate {
    let offset = if first_day_of_week == 0 {
        date.weekday().num_days_from_sunday() as i64
    } else {
        date.weekday().num_days_from_monday() as i64
    };
    date - Duration::days(offset)
}

pub fn month_grid_dates(anchor: NaiveDate, first_day_of_week: u8) -> Vec<NaiveDate> {
    let first_of_month = NaiveDate::from_ymd_opt(anchor.year(), anchor.month(), 1).unwrap();
    let grid_start = week_start_for(first_of_month, first_day_of_week);
    (0..42).map(|i| grid_start + Duration::days(i)).collect()
}

/// Assigns `(column_index, total_columns_in_cluster)` for concurrent events so they lay out cleanly side-by-side.
fn assign_overlap_columns(events: &[&EventOccurrence]) -> Vec<(usize, usize)> {
    if events.is_empty() {
        return Vec::new();
    }
    let n = events.len();
    let intervals: Vec<(i64, i64)> = events
        .iter()
        .map(|o| {
            let s = (o.occurrence_start.hour() * 60 + o.occurrence_start.minute()) as i64;
            let dur = (o.occurrence_end - o.occurrence_start)
                .num_minutes()
                .max(30);
            (s, s + dur)
        })
        .collect();

    let mut cols = vec![0usize; n];
    let mut cluster_ids = vec![0usize; n];
    let mut col_ends: Vec<i64> = Vec::new();
    let mut cluster_end: i64 = -1;
    let mut current_cluster = 0usize;

    for i in 0..n {
        let (s, e) = intervals[i];
        if i > 0 && s >= cluster_end {
            current_cluster += 1;
            col_ends.clear();
            cluster_end = e;
        } else {
            cluster_end = cluster_end.max(e);
        }
        cluster_ids[i] = current_cluster;

        if let Some(found_col) = col_ends.iter().position(|&end_t| end_t <= s) {
            cols[i] = found_col;
            col_ends[found_col] = e;
        } else {
            cols[i] = col_ends.len();
            col_ends.push(e);
        }
    }

    let mut cluster_max_cols = vec![1usize; current_cluster + 1];
    for i in 0..n {
        let c = cluster_ids[i];
        cluster_max_cols[c] = cluster_max_cols[c].max(cols[i] + 1);
    }

    (0..n)
        .map(|i| (cols[i], cluster_max_cols[cluster_ids[i]]))
        .collect()
}

fn event_occurs_on_date(occ: &EventOccurrence, date: NaiveDate) -> bool {
    let s = occ.occurrence_start.date_naive();
    let e = if occ.event.all_day {
        (occ.occurrence_end - Duration::seconds(1)).date_naive()
    } else {
        occ.occurrence_end.date_naive()
    };
    date >= s && date <= e
}

pub fn render_month_view<V: 'static>(
    anchor_date: NaiveDate,
    selected_date: NaiveDate,
    first_day_of_week: u8,
    occurrences: &[EventOccurrence],
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_select_date: impl Fn(&mut V, NaiveDate, &mut Context<V>) + Copy + 'static,
    on_create_on_date: impl Fn(&mut V, NaiveDate, &mut Context<V>) + Copy + 'static,
    on_edit_event: impl Fn(&mut V, ScheduleEvent, &mut Context<V>) + Copy + 'static,
    on_context_slot: impl Fn(&mut V, NaiveDate, Option<u32>, Point<Pixels>, &mut Context<V>) + Copy + 'static,
    on_context_event: impl Fn(&mut V, ScheduleEvent, Point<Pixels>, &mut Context<V>) + Copy + 'static,
) -> Div {
    let today = Local::now().date_naive();
    let dates = month_grid_dates(anchor_date, first_day_of_week);
    let headers = weekday_names(first_day_of_week);

    let header_row = div()
        .flex()
        .w_full()
        .h(px(30.))
        .border_b_1()
        .border_color(theme.border)
        .children(headers.iter().enumerate().map(|(idx, name)| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(if idx >= 5 {
                    theme.text_muted
                } else {
                    theme.text_secondary
                })
                .child(*name)
        }));

    let mut rows = Vec::new();
    for week_idx in 0..6 {
        let mut cells = Vec::new();
        for day_idx in 0..7 {
            let date = dates[week_idx * 7 + day_idx];
            let is_today = date == today;
            let is_selected = date == selected_date;
            let is_current_month = date.month() == anchor_date.month();
            let is_weekend = matches!(date.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun);

            let day_events: Vec<&EventOccurrence> = occurrences
                .iter()
                .filter(|occ| event_occurs_on_date(occ, date))
                .collect();

            let visible_count = 3usize;
            let extra = day_events.len().saturating_sub(visible_count);

            let cell_bg = if is_selected {
                with_alpha(theme.accent_soft, if theme.is_dark { 0.48 } else { 0.65 })
            } else if !is_current_month {
                theme.other_month_bg.into()
            } else if is_weekend {
                theme.weekend_bg.into()
            } else {
                with_alpha(theme.card_bg, 0.35)
            };

            let day_label = if date.day() == 1 {
                format!("{}月1日", date.month())
            } else {
                format!("{}", date.day())
            };

            let cell_id = SharedString::from(format!("month-cell-{}", date));
            let add_id = SharedString::from(format!("month-add-{}", date));

            let mut cell = div()
                .id(cell_id)
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .p(px(5.))
                .gap(px(3.))
                .bg(cell_bg)
                .border_r_1()
                .border_b_1()
                .border_color(if is_selected {
                    theme.accent
                } else {
                    theme.border_subtle
                })
                .overflow_hidden()
                .cursor_pointer()
                .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                    if ev.click_count() >= 2 {
                        on_create_on_date(this, date, cx);
                    } else {
                        on_select_date(this, date, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        on_select_date(this, date, cx);
                        on_context_slot(this, date, None, ev.position, cx);
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .px(px(6.))
                                .h(px(22.))
                                .rounded(px(11.))
                                .bg(if is_today {
                                    gpui::Hsla::from(theme.accent)
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_color(if is_today {
                                    theme.accent_fg
                                } else if is_current_month {
                                    theme.text_primary
                                } else {
                                    theme.text_muted
                                })
                                .text_size(px(12.))
                                .font_weight(if is_today || is_selected {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .child(day_label),
                        )
                        .child(
                            div()
                                .id(add_id)
                                .flex()
                                .items_center()
                                .justify_center()
                                .w(px(18.))
                                .h(px(18.))
                                .rounded(px(4.))
                                .text_size(px(13.))
                                .text_color(theme.text_muted)
                                .hover(|s| s.bg(theme.card_hover_bg).text_color(theme.accent))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    on_create_on_date(this, date, cx);
                                }))
                                .child("+"),
                        ),
                );

            for (ev_i, occ) in day_events.iter().take(visible_count).enumerate() {
                let cal_color = parse_hex_color(&occ.calendar_color);
                let ev_clone = occ.event.clone();
                let ev_ctx = occ.event.clone();
                let pill_id = SharedString::from(format!("m-ev-{}-{}-{}", date, ev_i, occ.event.id));
                let time_prefix = if occ.event.all_day {
                    "全天".to_string()
                } else {
                    occ.occurrence_start.format("%H:%M").to_string()
                };
                let has_reminder = occ.event.reminder_minutes.is_some();

                cell = cell.child(
                    div()
                        .id(pill_id)
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .px(px(5.))
                        .h(px(20.))
                        .rounded(px(4.))
                        .bg(with_alpha(cal_color, if theme.is_dark { 0.25 } else { 0.14 }))
                        .border_l_2()
                        .border_color(cal_color)
                        .text_size(px(11.))
                        .text_color(theme.text_primary)
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on_edit_event(this, ev_clone.clone(), cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                on_context_event(this, ev_ctx.clone(), ev.position, cx);
                            }),
                        )
                        .child(
                            div()
                                .text_color(theme.text_muted)
                                .text_size(px(10.))
                                .child(time_prefix),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .child(occ.event.title.clone()),
                        )
                        .when(has_reminder, |el| {
                            el.child(fluent_icon(glyph::BELL, 9.5, theme.text_secondary))
                        }),
                );
            }

            if extra > 0 {
                cell = cell.child(
                    div()
                        .px(px(4.))
                        .text_size(px(10.))
                        .text_color(theme.accent)
                        .child(format!("+{} 项日程 (点击查看)", extra)),
                );
            }

            cells.push(cell);
        }

        rows.push(
            div()
                .flex()
                .flex_1()
                .w_full()
                .min_h(px(90.))
                .children(cells),
        );
    }

    // Selected Day Detail Panel on the right side of Month View
    let selected_day_events: Vec<&EventOccurrence> = occurrences
        .iter()
        .filter(|occ| event_occurs_on_date(occ, selected_date))
        .collect();
    let is_sel_today = selected_date == today;

    let day_detail_panel = div()
        .w(px(276.))
        .h_full()
        .border_l_1()
        .border_color(theme.border)
        .bg(with_alpha(theme.sidebar_bg, 0.72))
        .p(px(14.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(format!(
                                    "{}月{}日 · {}{}",
                                    selected_date.month(),
                                    selected_date.day(),
                                    weekday_cn(selected_date),
                                    if is_sel_today { " (今天)" } else { "" }
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.text_muted)
                                .child(format!("共 {} 项日程安排", selected_day_events.len())),
                        ),
                )
                .child(
                    div()
                        .id("sel-day-add-btn")
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .bg(theme.accent_soft)
                        .text_color(theme.accent)
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_create_on_date(this, selected_date, cx);
                        }))
                        .child("+ 新建"),
                ),
        )
        .child(
            div()
                .id("sel-day-events-scroll")
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(8.))
                .overflow_y_scroll()
                .when(selected_day_events.is_empty(), |el| {
                    el.child(
                        div()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .child("这一天暂时没有安排"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.text_muted)
                                    .child("双击日历格、点击上方「+ 新建」，或在左侧输入框直接输入如「明天 15:00 周会」即可创建。"),
                            ),
                    )
                })
                .children(selected_day_events.into_iter().enumerate().map(|(i, occ)| {
                    let c = parse_hex_color(&occ.calendar_color);
                    let ev_clone = occ.event.clone();
                    let ev_ctx = occ.event.clone();
                    let time_str = if occ.event.all_day {
                        "全天日程".to_string()
                    } else {
                        format!(
                            "{} - {}",
                            occ.occurrence_start.format("%H:%M"),
                            occ.occurrence_end.format("%H:%M")
                        )
                    };
                    let sync_tag = match occ.event.sync_status {
                        SyncStatus::Synced => None,
                        SyncStatus::PendingCreate | SyncStatus::PendingUpdate => Some("待同步"),
                        SyncStatus::PendingDelete => Some("待删除"),
                    };

                    div()
                        .id(SharedString::from(format!(
                            "sel-ev-{}-{}",
                            i, occ.event.id
                        )))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .border_l_4()
                        .border_color(c)
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_edit_event(this, ev_clone.clone(), cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                on_context_event(this, ev_ctx.clone(), ev.position, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .child(time_str),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .when(occ.event.rrule.is_some(), |el| {
                                            el.child(fluent_icon(
                                                glyph::REPEAT,
                                                10.0,
                                                theme.text_muted,
                                            ))
                                        })
                                        .when(occ.event.reminder_minutes.is_some(), |el| {
                                            el.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(3.))
                                                    .child(fluent_icon(
                                                        glyph::BELL,
                                                        10.0,
                                                        theme.text_muted,
                                                    ))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.))
                                                            .text_color(theme.text_muted)
                                                            .child(format!(
                                                                "{}分",
                                                                occ.event
                                                                    .reminder_minutes
                                                                    .unwrap_or(0)
                                                            )),
                                                    ),
                                            )
                                        })
                                        .when_some(sync_tag, |el, tag| {
                                            el.child(
                                                div()
                                                    .px(px(4.))
                                                    .rounded(px(3.))
                                                    .bg(theme.accent_soft)
                                                    .text_size(px(9.))
                                                    .text_color(theme.accent)
                                                    .child(tag),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .child(occ.event.title.clone()),
                        )
                        .when(!occ.event.location.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(fluent_icon(glyph::LOCATION, 10.5, theme.text_secondary))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.text_secondary)
                                            .truncate()
                                            .child(occ.event.location.clone()),
                                    ),
                            )
                        })
                        .when(!occ.event.description.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.text_muted)
                                    .truncate()
                                    .child(occ.event.description.clone()),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(10.))
                                .text_color(theme.text_muted)
                                .child(occ.calendar_name.clone()),
                        )
                })),
        )
        .child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(theme.border_subtle)
                .text_size(px(10.))
                .text_color(theme.text_muted)
                .child("快捷键: Ctrl+N 新建 · Ctrl+R 同步 · Ctrl+F 搜索 · Esc 关闭弹窗"),
        );

    div()
        .flex()
        .size_full()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .h_full()
                .child(header_row)
                .child(div().flex().flex_col().flex_1().w_full().children(rows)),
        )
        .child(day_detail_panel)
}

pub fn render_week_view<V: 'static>(
    anchor_date: NaiveDate,
    first_day_of_week: u8,
    occurrences: &[EventOccurrence],
    scroll_handle: &ScrollHandle,
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_create_on_datetime: impl Fn(&mut V, NaiveDate, u32, &mut Context<V>) + Copy + 'static,
    on_edit_event: impl Fn(&mut V, ScheduleEvent, &mut Context<V>) + Copy + 'static,
    on_context_slot: impl Fn(&mut V, NaiveDate, Option<u32>, Point<Pixels>, &mut Context<V>) + Copy + 'static,
    on_context_event: impl Fn(&mut V, ScheduleEvent, Point<Pixels>, &mut Context<V>) + Copy + 'static,
) -> Div {
    let today = Local::now().date_naive();
    let now_time = Local::now().time();
    let start = week_start_for(anchor_date, first_day_of_week);
    let week_days: Vec<NaiveDate> = (0..7).map(|i| start + Duration::days(i)).collect();
    let headers = weekday_names(first_day_of_week);
    let hour_height = 54.0f32;

    let header_row = div()
        .flex()
        .w_full()
        .h(px(48.))
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .w(px(56.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .text_color(theme.text_muted)
                .child("本地时间"),
        )
        .children(week_days.iter().enumerate().map(|(i, &day)| {
            let is_today = day == today;
            div()
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .border_l_1()
                .border_color(theme.border_subtle)
                .bg(if is_today {
                    with_alpha(theme.accent_soft, 0.35)
                } else {
                    gpui::transparent_black()
                })
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(if is_today {
                            theme.accent
                        } else {
                            theme.text_muted
                        })
                        .child(headers[i]),
                )
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(if is_today {
                            gpui::FontWeight::BOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .text_color(if is_today {
                            theme.accent
                        } else {
                            theme.text_primary
                        })
                        .child(format!("{}/{}", day.month(), day.day())),
                )
        }));

    let allday_row = div()
        .flex()
        .w_full()
        .min_h(px(28.))
        .border_b_1()
        .border_color(theme.border)
        .bg(with_alpha(theme.card_bg, 0.45))
        .child(
            div()
                .w(px(56.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(theme.text_muted)
                .child("全天"),
        )
        .children(week_days.iter().map(|&day| {
            let alldays: Vec<&EventOccurrence> = occurrences
                .iter()
                .filter(|o| o.event.all_day && event_occurs_on_date(o, day))
                .collect();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .p(px(3.))
                .border_l_1()
                .border_color(theme.border_subtle)
                .children(alldays.into_iter().enumerate().map(|(idx, occ)| {
                    let c = parse_hex_color(&occ.calendar_color);
                    let ev_clone = occ.event.clone();
                    let ev_ctx = occ.event.clone();
                    div()
                        .id(SharedString::from(format!(
                            "wk-all-{}-{}-{}",
                            day, idx, occ.event.id
                        )))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(with_alpha(c, 0.22))
                        .border_l_2()
                        .border_color(c)
                        .text_size(px(11.))
                        .text_color(theme.text_primary)
                        .truncate()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_edit_event(this, ev_clone.clone(), cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                on_context_event(this, ev_ctx.clone(), ev.position, cx);
                            }),
                        )
                        .child(occ.event.title.clone())
                }))
        }));

    let time_labels_col = div()
        .w(px(56.))
        .h(px(hour_height * 24.0))
        .flex()
        .flex_col()
        .children((0..24).map(|h| {
            div()
                .h(px(hour_height))
                .pr(px(8.))
                .flex()
                .justify_end()
                .items_start()
                .text_size(px(11.))
                .text_color(theme.text_muted)
                .child(format!("{:02}:00", h))
        }));

    let day_columns = week_days.iter().map(|&day| {
        let is_today = day == today;
        let timed_events: Vec<&EventOccurrence> = occurrences
            .iter()
            .filter(|o| !o.event.all_day && o.occurrence_start.date_naive() == day)
            .collect();
        let layout_cols = assign_overlap_columns(&timed_events);

        let hour_slots = (0..24).map(|h| {
            div()
                .id(SharedString::from(format!("wk-slot-{}-{}", day, h)))
                .w_full()
                .h(px(hour_height))
                .border_b_1()
                .border_color(theme.border_subtle)
                .cursor_pointer()
                .hover(|s| s.bg(with_alpha(theme.accent_soft, 0.22)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    on_create_on_datetime(this, day, h, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        on_context_slot(this, day, Some(h), ev.position, cx);
                    }),
                )
        });

        let mut col = div()
            .relative()
            .flex_1()
            .h(px(hour_height * 24.0))
            .border_l_1()
            .border_color(theme.border_subtle)
            .bg(if is_today {
                with_alpha(theme.accent_soft, 0.12)
            } else {
                gpui::transparent_black()
            })
            .children(hour_slots);

        for (idx, occ) in timed_events.into_iter().enumerate() {
            let (col_idx, total_cols) = layout_cols[idx];
            let start_mins =
                (occ.occurrence_start.hour() * 60 + occ.occurrence_start.minute()) as f32;
            let dur_mins = (occ.occurrence_end - occ.occurrence_start)
                .num_minutes()
                .max(30) as f32;
            let top_px = (start_mins / 60.0) * hour_height;
            let height_px = ((dur_mins / 60.0) * hour_height).max(24.0);
            let cal_color = parse_hex_color(&occ.calendar_color);
            let ev_clone = occ.event.clone();
            let ev_ctx = occ.event.clone();
            let left_frac = col_idx as f32 / total_cols as f32;
            let width_frac = 1.0 / total_cols as f32;

            col = col.child(
                div()
                    .id(SharedString::from(format!(
                        "wk-ev-{}-{}-{}",
                        day, idx, occ.event.id
                    )))
                    .absolute()
                    .top(px(top_px))
                    .left(relative(left_frac))
                    .w(relative(width_frac))
                    .h(px(height_px))
                    .px(px(2.))
                    .child(
                        div()
                            .size_full()
                            .p(px(5.))
                            .rounded(px(5.))
                            .bg(with_alpha(cal_color, if theme.is_dark { 0.34 } else { 0.20 }))
                            .border_l_3()
                            .border_color(cal_color)
                            .overflow_hidden()
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.88))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(11.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .truncate()
                                            .child(occ.event.title.clone()),
                                    )
                                    .when(occ.event.reminder_minutes.is_some(), |el| {
                                        el.child(fluent_icon(glyph::BELL, 9.5, theme.text_secondary))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(theme.text_secondary)
                                    .truncate()
                                    .child(format!(
                                        "{}-{}",
                                        occ.occurrence_start.format("%H:%M"),
                                        occ.occurrence_end.format("%H:%M")
                                    )),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        on_edit_event(this, ev_clone.clone(), cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            on_context_event(this, ev_ctx.clone(), ev.position, cx);
                        }),
                    ),
            );
        }

        if is_today {
            let now_mins = (now_time.hour() * 60 + now_time.minute()) as f32;
            let now_top = (now_mins / 60.0) * hour_height;
            col = col.child(
                div()
                    .absolute()
                    .top(px(now_top))
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .bg(theme.now_line),
            );
        }

        col
    });

    div()
        .flex()
        .flex_col()
        .size_full()
        .child(header_row)
        .child(allday_row)
        .child(
            div()
                .id("week-scroll-area")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .child(
                    div()
                        .flex()
                        .w_full()
                        .h(px(hour_height * 24.0))
                        .child(time_labels_col)
                        .children(day_columns),
                ),
        )
}

pub fn render_day_and_agenda_view<V: 'static>(
    selected_date: NaiveDate,
    occurrences: &[EventOccurrence],
    scroll_handle: &ScrollHandle,
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_create_on_datetime: impl Fn(&mut V, NaiveDate, u32, &mut Context<V>) + Copy + 'static,
    on_edit_event: impl Fn(&mut V, ScheduleEvent, &mut Context<V>) + Copy + 'static,
    on_context_slot: impl Fn(&mut V, NaiveDate, Option<u32>, Point<Pixels>, &mut Context<V>) + Copy + 'static,
    on_context_event: impl Fn(&mut V, ScheduleEvent, Point<Pixels>, &mut Context<V>) + Copy + 'static,
) -> Div {
    let today = Local::now().date_naive();
    let hour_height = 56.0f32;
    let is_today = selected_date == today;

    let day_allday: Vec<&EventOccurrence> = occurrences
        .iter()
        .filter(|o| o.event.all_day && event_occurs_on_date(o, selected_date))
        .collect();

    let day_timed: Vec<&EventOccurrence> = occurrences
        .iter()
        .filter(|o| !o.event.all_day && o.occurrence_start.date_naive() == selected_date)
        .collect();
    let layout_cols = assign_overlap_columns(&day_timed);

    let upcoming_end = today + Duration::days(7);
    let upcoming: Vec<&EventOccurrence> = occurrences
        .iter()
        .filter(|o| {
            let d = o.occurrence_start.date_naive();
            d >= today && d <= upcoming_end
        })
        .take(30)
        .collect();

    let time_col = div()
        .w(px(58.))
        .h(px(hour_height * 24.0))
        .flex()
        .flex_col()
        .children((0..24).map(|h| {
            div()
                .h(px(hour_height))
                .pr(px(10.))
                .flex()
                .justify_end()
                .text_size(px(11.))
                .text_color(theme.text_muted)
                .child(format!("{:02}:00", h))
        }));

    let mut day_grid = div()
        .relative()
        .flex_1()
        .h(px(hour_height * 24.0))
        .border_l_1()
        .border_color(theme.border_subtle)
        .children((0..24).map(|h| {
            div()
                .id(SharedString::from(format!("day-slot-{}", h)))
                .w_full()
                .h(px(hour_height))
                .border_b_1()
                .border_color(theme.border_subtle)
                .cursor_pointer()
                .hover(|s| s.bg(with_alpha(theme.accent_soft, 0.22)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    on_create_on_datetime(this, selected_date, h, cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        on_context_slot(this, selected_date, Some(h), ev.position, cx);
                    }),
                )
        }));

    for (idx, occ) in day_timed.into_iter().enumerate() {
        let (col_idx, total_cols) = layout_cols[idx];
        let start_mins = (occ.occurrence_start.hour() * 60 + occ.occurrence_start.minute()) as f32;
        let dur_mins = (occ.occurrence_end - occ.occurrence_start)
            .num_minutes()
            .max(30) as f32;
        let top_px = (start_mins / 60.0) * hour_height;
        let height_px = ((dur_mins / 60.0) * hour_height).max(34.0);
        let c = parse_hex_color(&occ.calendar_color);
        let ev_clone = occ.event.clone();
        let ev_ctx = occ.event.clone();
        let left_frac = col_idx as f32 / total_cols as f32;
        let width_frac = 1.0 / total_cols as f32;

        day_grid = day_grid.child(
            div()
                .id(SharedString::from(format!("day-ev-{}-{}", idx, occ.event.id)))
                .absolute()
                .top(px(top_px))
                .left(relative(left_frac))
                .w(relative(width_frac))
                .h(px(height_px))
                .px(px(6.))
                .child(
                    div()
                        .size_full()
                        .p(px(8.))
                        .rounded(px(6.))
                        .bg(with_alpha(c, if theme.is_dark { 0.34 } else { 0.18 }))
                        .border_l_4()
                        .border_color(c)
                        .overflow_hidden()
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .truncate()
                                        .child(occ.event.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_secondary)
                                        .child(format!(
                                            "{} - {}",
                                            occ.occurrence_start.format("%H:%M"),
                                            occ.occurrence_end.format("%H:%M")
                                        )),
                                ),
                        )
                        .when(!occ.event.location.is_empty(), |el| {
                            el.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(fluent_icon(glyph::LOCATION, 10.5, theme.text_muted))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.text_muted)
                                            .truncate()
                                            .child(occ.event.location.clone()),
                                    ),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    on_edit_event(this, ev_clone.clone(), cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        on_context_event(this, ev_ctx.clone(), ev.position, cx);
                    }),
                ),
        );
    }

    if is_today {
        let now_time = Local::now().time();
        let now_top = ((now_time.hour() * 60 + now_time.minute()) as f32 / 60.0) * hour_height;
        day_grid = day_grid.child(
            div()
                .absolute()
                .top(px(now_top))
                .left_0()
                .right_0()
                .h(px(2.))
                .bg(theme.now_line),
        );
    }

    let left_panel = div()
        .flex_1()
        .h_full()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(16.))
                .py(px(10.))
                .border_b_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(format!(
                            "{}年{}月{}日 · {}{}",
                            selected_date.year(),
                            selected_date.month(),
                            selected_date.day(),
                            weekday_cn(selected_date),
                            if is_today { " (今天)" } else { "" }
                        )),
                )
                .child(
                    div()
                        .id("day-quick-add")
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .bg(theme.accent_soft)
                        .text_color(theme.accent)
                        .text_size(px(12.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_create_on_datetime(this, selected_date, 9, cx);
                        }))
                        .child("+ 在此日新建"),
                ),
        )
        .when(!day_allday.is_empty(), |el| {
            el.child(
                div()
                    .px(px(16.))
                    .py(px(6.))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(day_allday.into_iter().enumerate().map(|(i, occ)| {
                        let c = parse_hex_color(&occ.calendar_color);
                        let ev_clone = occ.event.clone();
                        let ev_ctx = occ.event.clone();
                        div()
                            .id(SharedString::from(format!(
                                "day-all-{}-{}",
                                i, occ.event.id
                            )))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(4.))
                            .bg(with_alpha(c, 0.2))
                            .border_l_2()
                            .border_color(c)
                            .text_size(px(12.))
                            .text_color(theme.text_primary)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                on_edit_event(this, ev_clone.clone(), cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    on_context_event(this, ev_ctx.clone(), ev.position, cx);
                                }),
                            )
                            .child(format!("全天 · {}", occ.event.title))
                    })),
            )
        })
        .child(
            div()
                .id("day-scroll-area")
                .flex_1()
                .w_full()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .child(
                    div()
                        .flex()
                        .w_full()
                        .h(px(hour_height * 24.0))
                        .child(time_col)
                        .child(day_grid),
                ),
        );

    let right_agenda = div()
        .w(px(300.))
        .h_full()
        .border_l_1()
        .border_color(theme.border)
        .bg(with_alpha(theme.sidebar_bg, 0.75))
        .flex()
        .flex_col()
        .p(px(14.))
        .gap(px(10.))
        .child(
            div()
                .text_size(px(14.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child("未来 7 天日程看板"),
        )
        .child(
            div()
                .id("agenda-list-scroll")
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(8.))
                .overflow_y_scroll()
                .when(upcoming.is_empty(), |el| {
                    el.child(
                        div()
                            .p(px(16.))
                            .rounded(px(8.))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .text_size(px(12.))
                            .text_color(theme.text_muted)
                            .child("未来 7 天暂无安排，点击左上角「+ 新建日程」添加。"),
                    )
                })
                .children(upcoming.into_iter().enumerate().map(|(i, occ)| {
                    let c = parse_hex_color(&occ.calendar_color);
                    let ev_clone = occ.event.clone();
                    let ev_ctx = occ.event.clone();
                    let date_label = if occ.occurrence_start.date_naive() == today {
                        "今天".to_string()
                    } else if occ.occurrence_start.date_naive() == today + Duration::days(1) {
                        "明天".to_string()
                    } else {
                        occ.occurrence_start.format("%m/%d").to_string()
                    };
                    let time_str = if occ.event.all_day {
                        "全天".to_string()
                    } else {
                        format!(
                            "{} - {}",
                            occ.occurrence_start.format("%H:%M"),
                            occ.occurrence_end.format("%H:%M")
                        )
                    };

                    div()
                        .id(SharedString::from(format!(
                            "ag-card-{}-{}",
                            i, occ.event.id
                        )))
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(theme.card_bg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .border_l_4()
                        .border_color(c)
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_edit_event(this, ev_clone.clone(), cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                on_context_event(this, ev_ctx.clone(), ev.position, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .child(format!("{} · {}", date_label, time_str)),
                                )
                                .when(occ.event.reminder_minutes.is_some(), |el| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(3.))
                                            .child(fluent_icon(
                                                glyph::BELL,
                                                10.0,
                                                theme.text_muted,
                                            ))
                                            .child(
                                                div()
                                                    .text_size(px(10.))
                                                    .text_color(theme.text_muted)
                                                    .child(format!(
                                                        "提前{}分",
                                                        occ.event.reminder_minutes.unwrap_or(0)
                                                    )),
                                            ),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text_primary)
                                .truncate()
                                .child(occ.event.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.text_muted)
                                        .truncate()
                                        .child(occ.calendar_name.clone()),
                                )
                                .when(!occ.event.location.is_empty(), |el| {
                                    el.child(fluent_icon(glyph::LOCATION, 10.0, theme.text_muted))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(theme.text_muted)
                                                .truncate()
                                                .child(occ.event.location.clone()),
                                        )
                                }),
                        )
                })),
        );

    div()
        .flex()
        .size_full()
        .child(left_panel)
        .child(right_agenda)
}
