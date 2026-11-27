use chrono::NaiveDate;
use gpui::{
    Context, Div, MouseButton, Pixels, Point, SharedString, Stateful, Window, div, point,
    prelude::*, px,
};

use crate::models::{Calendar, ScheduleEvent};
use crate::ui::icons::{fluent_icon, glyph};
use crate::ui::theme::Win11Theme;

#[derive(Clone)]
pub enum ContextMenuTarget {
    Event(ScheduleEvent),
    DateSlot { date: NaiveDate, hour: Option<u32> },
    Calendar(Calendar),
}

#[derive(Clone)]
pub struct ContextMenuState {
    pub position: Point<Pixels>,
    pub target: ContextMenuTarget,
}

#[derive(Clone)]
pub enum ContextMenuAction {
    EditEvent(ScheduleEvent),
    DuplicateEvent(ScheduleEvent),
    PostponeEventHours(ScheduleEvent, i64),
    PostponeEventDays(ScheduleEvent, i64),
    ToggleEventReminder(ScheduleEvent),
    DeleteEvent(ScheduleEvent),
    CreateEventAt(NaiveDate, Option<u32>, bool),
    OpenDayView(NaiveDate),
    SyncNow,
    SoloCalendar(String),
    ShowAllCalendars,
    EditCalendar(Calendar),
    ExportCalendar(String),
    DeleteLocalCalendar(String),
}

pub fn render_context_menu<V: 'static>(
    state: &ContextMenuState,
    window: &Window,
    theme: Win11Theme,
    cx: &mut Context<V>,
    on_close: impl Fn(&mut V, &mut Context<V>) + Copy + 'static,
    on_action: impl Fn(&mut V, ContextMenuAction, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let vp = window.viewport_size();
    let menu_w = px(214.);
    let est_h = match &state.target {
        ContextMenuTarget::Event(_) => px(228.),
        ContextMenuTarget::DateSlot { .. } => px(152.),
        ContextMenuTarget::Calendar(_) => px(190.),
    };
    let mut left = state.position.x;
    let mut top = state.position.y;
    if left + menu_w + px(10.) > vp.width {
        left = (vp.width - menu_w - px(10.)).max(px(8.));
    }
    if top + est_h + px(10.) > vp.height {
        top = (vp.height - est_h - px(10.)).max(px(8.));
    }
    let clamped = point(left, top);

    let mut items: Vec<(&'static str, String, bool, ContextMenuAction)> = Vec::new();
    match &state.target {
        ContextMenuTarget::Event(ev) => {
            items.push((
                glyph::EDIT,
                "编辑日程详情".into(),
                false,
                ContextMenuAction::EditEvent(ev.clone()),
            ));
            items.push((
                glyph::COPY,
                "复制一份日程".into(),
                false,
                ContextMenuAction::DuplicateEvent(ev.clone()),
            ));
            if !ev.all_day {
                items.push((
                    glyph::CHEVRON_RIGHT,
                    "推迟 1 小时".into(),
                    false,
                    ContextMenuAction::PostponeEventHours(ev.clone(), 1),
                ));
            }
            items.push((
                glyph::CALENDAR,
                "推迟到明天 (+1天)".into(),
                false,
                ContextMenuAction::PostponeEventDays(ev.clone(), 1),
            ));
            items.push((
                glyph::BELL,
                if ev.reminder_minutes.is_some() {
                    "关闭通知提醒".into()
                } else {
                    "开启提前15分钟提醒".into()
                },
                false,
                ContextMenuAction::ToggleEventReminder(ev.clone()),
            ));
            items.push((
                glyph::DELETE,
                "删除此日程".into(),
                true,
                ContextMenuAction::DeleteEvent(ev.clone()),
            ));
        }
        ContextMenuTarget::DateSlot { date, hour } => {
            let label = match hour {
                Some(h) => format!("在 {:02}:00 新建日程", h),
                None => format!("在 {} 新建日程", date.format("%m月%d日")),
            };
            items.push((
                glyph::ADD,
                label,
                false,
                ContextMenuAction::CreateEventAt(*date, *hour, false),
            ));
            items.push((
                glyph::CALENDAR,
                "新建全天日程".into(),
                false,
                ContextMenuAction::CreateEventAt(*date, None, true),
            ));
            items.push((
                glyph::SEARCH,
                "切换到日视图查看".into(),
                false,
                ContextMenuAction::OpenDayView(*date),
            ));
            items.push((
                glyph::SYNC,
                "立即同步 CalDAV".into(),
                false,
                ContextMenuAction::SyncNow,
            ));
        }
        ContextMenuTarget::Calendar(cal) => {
            items.push((
                glyph::CHECK,
                "仅显示此日历".into(),
                false,
                ContextMenuAction::SoloCalendar(cal.id.clone()),
            ));
            items.push((
                glyph::CALENDAR,
                "显示全部日历".into(),
                false,
                ContextMenuAction::ShowAllCalendars,
            ));
            items.push((
                glyph::EDIT,
                "重命名与修改颜色".into(),
                false,
                ContextMenuAction::EditCalendar(cal.clone()),
            ));
            items.push((
                glyph::COPY,
                "导出为 .ics 文件".into(),
                false,
                ContextMenuAction::ExportCalendar(cal.id.clone()),
            ));
            if cal.account_id == "local" && cal.id != "local-default" {
                items.push((
                    glyph::DELETE,
                    "删除此本地日历".into(),
                    true,
                    ContextMenuAction::DeleteLocalCalendar(cal.id.clone()),
                ));
            }
        }
    }

    let menu_card = div()
        .id("fluent-context-menu")
        .absolute()
        .left(clamped.x)
        .top(clamped.y)
        .w(menu_w)
        .p(px(5.))
        .rounded(px(8.))
        .bg(theme.elevated_bg)
        .border_1()
        .border_color(theme.border)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(2.))
        .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .on_mouse_down(MouseButton::Right, cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .children(items.into_iter().enumerate().map(|(idx, (icon, text, is_danger, action))| {
            let fg = if is_danger {
                theme.danger
            } else {
                theme.text_primary
            };
            div()
                .id(SharedString::from(format!("ctx-item-{}", idx)))
                .flex()
                .items_center()
                .gap(px(9.))
                .px(px(10.))
                .h(px(30.))
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| {
                    if is_danger {
                        s.bg(theme.danger_soft)
                    } else {
                        s.bg(theme.card_hover_bg)
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    on_action(this, action.clone(), cx);
                }))
                .child(fluent_icon(icon, 11.5, fg))
                .child(div().flex_1().truncate().child(text))
        }));

    div()
        .id("context-menu-backdrop")
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| on_close(this, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, _, cx| on_close(this, cx)),
        )
        .child(menu_card)
}
