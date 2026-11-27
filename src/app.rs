use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Utc};
use directories::UserDirs;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Image, ImageFormat, KeyBinding, MouseButton,
    MouseDownEvent, PathPromptOptions, Pixels, Point, ScrollHandle, SharedString, Window,
    WindowControlArea, actions, div, img, point, prelude::*, px,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::caldav::{CalDavClient, SyncSummary};
use crate::db::Database;
use crate::ics::{
    expand_occurrences, export_events_to_ics, parse_ics_events, parse_quick_event_input,
};
use crate::models::{
    Account, AppSettings, Calendar, CalendarViewMode, EventOccurrence, ScheduleEvent, SyncState,
    SyncStatus, ThemeMode,
};
use crate::reminder;
use crate::ui::calendar_views::{
    month_grid_dates, render_day_and_agenda_view, render_month_view, render_week_view,
    week_start_for, weekday_names,
};
use crate::ui::context_menu::{
    ContextMenuAction, ContextMenuState, ContextMenuTarget, render_context_menu,
};
use crate::ui::icons::{fluent_icon, glyph};
use crate::ui::input::{TextInput, TextInputEvent, bind_text_input_keys};
use crate::ui::modals::{
    AccountEditorState, CalendarEditorState, EventEditorState, EventQuickAction,
    render_account_modal, render_calendar_modal, render_event_modal, render_settings_modal,
};
use crate::ui::theme::{Win11Theme, contrast_text_on, parse_hex_color};
use crate::ui::widgets::{primary_button, secondary_button, win_caption_button};
use crate::win11::{self, TrayCommand};

actions!(
    caldav_app,
    [QuickNewEvent, QuickSync, QuickSearch, JumpToday, DismissOverlay]
);

pub fn bind_app_keys(cx: &mut App) {
    bind_text_input_keys(cx);
    cx.bind_keys([
        KeyBinding::new("ctrl-n", QuickNewEvent, None),
        KeyBinding::new("ctrl-r", QuickSync, None),
        KeyBinding::new("f5", QuickSync, None),
        KeyBinding::new("ctrl-f", QuickSearch, None),
        KeyBinding::new("ctrl-t", JumpToday, None),
        KeyBinding::new("escape", DismissOverlay, None),
    ]);
}

pub enum AppSignal {
    SyncFinished(Result<SyncSummary, String>),
    TestConnectionResult {
        ok: bool,
        message: String,
    },
    AccountSavedAndSynced {
        ok: bool,
        message: String,
    },
    RemindersProcessed,
    ShowBanner(String),
    ClearBanner(u64),
    Tray(TrayCommand),
}

enum ActiveModal {
    Event(EventEditorState),
    Account(AccountEditorState),
    Calendar(CalendarEditorState),
    Settings,
}

pub struct CalDavMasterApp {
    db: Database,
    runtime: Arc<tokio::runtime::Runtime>,
    signal_tx: Sender<AppSignal>,
    focus_handle: FocusHandle,
    accounts: Vec<Account>,
    calendars: Vec<Calendar>,
    events: Vec<ScheduleEvent>,
    settings: AppSettings,
    view_mode: CalendarViewMode,
    anchor_date: NaiveDate,
    selected_date: NaiveDate,
    mini_month_date: NaiveDate,
    search_input: Entity<TextInput>,
    quick_add_input: Entity<TextInput>,
    sync_state: SyncState,
    sync_pending_again: bool,
    active_modal: Option<ActiveModal>,
    context_menu: Option<ContextMenuState>,
    week_scroll: ScrollHandle,
    day_scroll: ScrollHandle,
    test_toast_status: Option<String>,
    banner_message: Option<(u64, String)>,
    banner_seq: u64,
    last_theme_dark: Option<bool>,
    last_dwm_dark: Option<bool>,
    hwnd_registered: bool,
    app_icon_image: Arc<Image>,
}

impl Focusable for CalDavMasterApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CalDavMasterApp {
    pub fn new(
        db: Database,
        runtime: Arc<tokio::runtime::Runtime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (signal_tx, signal_rx) = mpsc::channel::<AppSignal>();
        let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();

        let accounts = db.list_accounts().unwrap_or_default();
        let calendars = db.list_calendars().unwrap_or_default();
        let events = db.list_events(false).unwrap_or_default();
        let mut settings = db.load_settings().unwrap_or_default();
        settings.launch_at_startup = win11::is_run_at_startup_enabled();
        win11::set_tray_flags(settings.minimize_to_tray, settings.launch_at_startup);
        let today = Local::now().date_naive();

        let search_input = cx.new(|cx| TextInput::new(cx, "搜索日程 (Ctrl+F)...", false));
        let quick_add_input =
            cx.new(|cx| TextInput::new(cx, "快速输入: 明天 15:00 周会 @A座 (Enter)", false));

        cx.subscribe(&quick_add_input, |this, _, ev: &TextInputEvent, cx| {
            if let TextInputEvent::Submit(text) = ev {
                this.handle_quick_add_submit(text, cx);
            }
        })
        .detach();

        let tray_forward_tx = signal_tx.clone();
        std::thread::spawn(move || {
            while let Ok(cmd) = tray_rx.recv() {
                if tray_forward_tx.send(AppSignal::Tray(cmd)).is_err() {
                    break;
                }
            }
        });
        win11::start_tray_thread(tray_tx);

        Self::start_background_workers(db.clone(), runtime.clone(), signal_tx.clone());

        let db_for_close = db.clone();
        window.on_window_should_close(cx, move |_window, _cx| {
            let minimize = db_for_close
                .load_settings()
                .map(|s| s.minimize_to_tray)
                .unwrap_or(true);
            if minimize {
                win11::hide_main_window();
                false
            } else {
                win11::remove_tray_icon();
                true
            }
        });

        let week_scroll = ScrollHandle::new();
        let day_scroll = ScrollHandle::new();
        week_scroll.set_offset(point(px(0.), px(-7.5 * 54.0)));
        day_scroll.set_offset(point(px(0.), px(-7.5 * 56.0)));

        let weak_self = cx.entity().downgrade();
        window
            .observe_window_appearance(move |_window, cx| {
                let _ = weak_self.update(cx, |app, cx| {
                    app.last_theme_dark = None;
                    cx.notify();
                });
            })
            .detach();

        let app_icon_image = Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../assets/app_icon.png").to_vec(),
        ));

        let mut app = Self {
            db,
            runtime,
            signal_tx,
            focus_handle: cx.focus_handle(),
            accounts,
            calendars,
            events,
            settings,
            view_mode: CalendarViewMode::Month,
            anchor_date: today,
            selected_date: today,
            mini_month_date: NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap(),
            search_input,
            quick_add_input,
            sync_state: SyncState::Idle,
            sync_pending_again: false,
            active_modal: None,
            context_menu: None,
            week_scroll,
            day_scroll,
            test_toast_status: None,
            banner_message: None,
            banner_seq: 0,
            last_theme_dark: None,
            last_dwm_dark: None,
            hwnd_registered: false,
            app_icon_image,
        };

        if app.accounts.iter().any(|a| !a.is_local) {
            app.trigger_sync(cx);
        }

        let init_theme = Win11Theme::from_appearance(window.appearance(), app.settings.theme);
        app.sync_window_handles(window, init_theme);
        app.refresh_tray_tooltip();
        window.focus(&app.focus_handle);
        Self::spawn_signal_pump(signal_rx, cx);

        app
    }

    fn show_banner(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.banner_seq += 1;
        let seq = self.banner_seq;
        self.banner_message = Some((seq, msg.into()));
        let tx = self.signal_tx.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            let _ = tx.send(AppSignal::ClearBanner(seq));
        });
        cx.notify();
    }

    fn spawn_signal_pump(rx: Receiver<AppSignal>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(160))
                    .await;

                let mut batch = Vec::new();
                while let Ok(sig) = rx.try_recv() {
                    batch.push(sig);
                }
                if batch.is_empty() {
                    continue;
                }

                let keep_running = this.update(cx, |app, cx| {
                    for sig in batch {
                        app.handle_signal(sig, cx);
                    }
                    cx.notify();
                });

                if keep_running.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_background_workers(
        db: Database,
        runtime: Arc<tokio::runtime::Runtime>,
        tx: Sender<AppSignal>,
    ) {
        runtime.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let mut tick_count: u64 = 0;

            loop {
                let db_rem = db.clone();
                let fired = tokio::task::spawn_blocking(move || {
                    reminder::process_due_reminders(&db_rem)
                })
                .await
                .unwrap_or(0);

                if fired > 0 {
                    let _ = tx.send(AppSignal::RemindersProcessed);
                }

                tick_count += 1;
                if let Ok(settings) = db.load_settings() {
                    let interval_mins = settings.sync_interval_minutes;
                    if interval_mins > 0 {
                        let ticks_needed = ((interval_mins as u64) * 60) / 20;
                        if ticks_needed > 0 && tick_count % ticks_needed == 0 {
                            let has_remote = db
                                .list_accounts()
                                .map(|accs| accs.iter().any(|a| !a.is_local))
                                .unwrap_or(false);
                            if has_remote {
                                if let Ok(client) = CalDavClient::new() {
                                    let res = client
                                        .sync_all(&db)
                                        .await
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(AppSignal::SyncFinished(res));
                                }
                            }
                        }
                    }
                }

                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            }
        });
    }

    fn handle_signal(&mut self, sig: AppSignal, cx: &mut Context<Self>) {
        match sig {
            AppSignal::SyncFinished(res) => {
                match res {
                    Ok(summary) => {
                        self.reload_from_db();
                        if summary.errors.is_empty() {
                            self.sync_state = SyncState::Success(Local::now());
                            if summary.pulled_events > 0 || summary.pushed_events > 0 {
                                self.show_banner(
                                    format!(
                                        "✓ 同步完成：拉取 {} 条，推送 {} 条",
                                        summary.pulled_events, summary.pushed_events
                                    ),
                                    cx,
                                );
                            }
                        } else {
                            self.sync_state = SyncState::Error(summary.errors.join("; "));
                        }
                        let db_clone = self.db.clone();
                        self.runtime.spawn(async move {
                            let _ = tokio::task::spawn_blocking(move || {
                                reminder::process_due_reminders(&db_clone)
                            })
                            .await;
                        });
                    }
                    Err(err) => {
                        self.sync_state = SyncState::Error(err);
                    }
                }
                if self.sync_pending_again {
                    self.sync_pending_again = false;
                    self.trigger_sync(cx);
                }
            }
            AppSignal::TestConnectionResult { ok, message } => {
                if let Some(ActiveModal::Account(ref mut modal)) = self.active_modal {
                    modal.testing = false;
                    modal.status_message = Some((ok, message));
                }
            }
            AppSignal::AccountSavedAndSynced { ok, message } => {
                self.reload_from_db();
                if ok {
                    self.active_modal = None;
                    self.sync_state = SyncState::Success(Local::now());
                    self.show_banner(format!("✓ {message}"), cx);
                } else if let Some(ActiveModal::Account(ref mut modal)) = self.active_modal {
                    modal.testing = false;
                    modal.status_message = Some((false, message));
                }
            }
            AppSignal::RemindersProcessed => {
                self.reload_from_db();
            }
            AppSignal::ShowBanner(msg) => {
                self.show_banner(msg, cx);
            }
            AppSignal::ClearBanner(seq) => {
                if let Some((cur, _)) = self.banner_message {
                    if cur == seq {
                        self.banner_message = None;
                    }
                }
            }
            AppSignal::Tray(cmd) => match cmd {
                TrayCommand::ShowWindow => {
                    win11::show_main_window();
                }
                TrayCommand::NewEvent => {
                    win11::show_main_window();
                    let d = self.selected_date;
                    self.open_new_event_modal(d, None, None, cx);
                }
                TrayCommand::SyncNow => {
                    self.trigger_sync(cx);
                }
                TrayCommand::TestNotification => {
                    let _ = win11::send_toast_notification(
                        "CalDavMaster 测试提醒",
                        "Windows 11 日程通知通道工作正常！",
                    );
                }
                TrayCommand::ToggleMinimizeToTray => {
                    self.settings.minimize_to_tray = !self.settings.minimize_to_tray;
                    let _ = self.db.save_settings(&self.settings);
                    win11::set_tray_flags(
                        self.settings.minimize_to_tray,
                        self.settings.launch_at_startup,
                    );
                    self.show_banner(
                        if self.settings.minimize_to_tray {
                            "✓ 已开启关闭时最小化到托盘"
                        } else {
                            "✓ 已切换为关闭窗口时直接退出"
                        },
                        cx,
                    );
                }
                TrayCommand::ToggleStartup => {
                    let next = !self.settings.launch_at_startup;
                    match win11::set_run_at_startup(next) {
                        Ok(()) => {
                            self.settings.launch_at_startup = next;
                            let _ = self.db.save_settings(&self.settings);
                            win11::set_tray_flags(
                                self.settings.minimize_to_tray,
                                self.settings.launch_at_startup,
                            );
                            let _ = win11::send_toast_notification(
                                "CalDavMaster 开机自启动",
                                if next {
                                    "已开启开机自启动（登录后将静默驻留系统托盘）。"
                                } else {
                                    "已关闭开机自动启动。"
                                },
                            );
                            self.show_banner(
                                if next {
                                    "✓ 已开启开机自启动（静默驻留托盘）"
                                } else {
                                    "✓ 已关闭开机自启动"
                                },
                                cx,
                            );
                        }
                        Err(e) => {
                            self.show_banner(format!("✕ 设置自启动失败: {e}"), cx);
                        }
                    }
                }
                TrayCommand::Quit => {
                    win11::remove_tray_icon();
                    cx.quit();
                }
            },
        }
    }

    fn refresh_tray_tooltip(&self) {
        let today = Local::now().date_naive();
        let start_naive = today.and_hms_opt(0, 0, 0).unwrap();
        let end_naive = today.and_hms_opt(23, 59, 59).unwrap();
        let start = Local
            .from_local_datetime(&start_naive)
            .single()
            .unwrap_or_else(Local::now);
        let end = Local
            .from_local_datetime(&end_naive)
            .single()
            .unwrap_or_else(Local::now);
        let today_count = expand_occurrences(&self.events, &self.calendars, start, end).len();
        let startup_tag = if self.settings.launch_at_startup {
            " · 自启已开"
        } else {
            ""
        };
        let tip = if today_count > 0 {
            format!("CalDavMaster · 今日 {today_count} 项日程{startup_tag}")
        } else {
            format!("CalDavMaster · 今日暂无日程{startup_tag}")
        };
        win11::update_tray_tooltip(&tip);
    }

    fn reload_from_db(&mut self) {
        self.accounts = self.db.list_accounts().unwrap_or_default();
        self.calendars = self.db.list_calendars().unwrap_or_default();
        self.events = self.db.list_events(false).unwrap_or_default();
        let mut settings = self.db.load_settings().unwrap_or_default();
        settings.launch_at_startup = win11::is_run_at_startup_enabled();
        self.settings = settings;
        win11::set_tray_flags(
            self.settings.minimize_to_tray,
            self.settings.launch_at_startup,
        );
        self.refresh_tray_tooltip();
    }

    fn trigger_sync(&mut self, cx: &mut Context<Self>) {
        if matches!(self.sync_state, SyncState::Syncing) {
            self.sync_pending_again = true;
            return;
        }
        if !self.accounts.iter().any(|a| !a.is_local) {
            self.show_banner("提示：当前仅有本地日历，可点击左下角添加 CalDAV 账户。", cx);
            return;
        }
        self.sync_state = SyncState::Syncing;
        cx.notify();

        let db = self.db.clone();
        let tx = self.signal_tx.clone();
        self.runtime.spawn(async move {
            let result = match CalDavClient::new() {
                Ok(client) => client.sync_all(&db).await.map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AppSignal::SyncFinished(result));
        });
    }

    fn sync_window_handles(&mut self, window: &Window, theme: Win11Theme) {
        if !self.hwnd_registered || self.last_dwm_dark != Some(theme.is_dark) {
            if let Ok(wh) = HasWindowHandle::window_handle(window) {
                if let RawWindowHandle::Win32(h) = wh.as_raw() {
                    let hwnd = h.hwnd.get();
                    win11::set_main_hwnd(hwnd);
                    win11::apply_win11_dwm_style(hwnd, theme.is_dark);
                    self.hwnd_registered = true;
                    self.last_dwm_dark = Some(theme.is_dark);
                }
            }
        }
    }

    fn filtered_occurrences(&self, cx: &App) -> Vec<EventOccurrence> {
        let query = self.search_input.read(cx).text().trim().to_lowercase();
        let range_start_naive = (self.anchor_date - Duration::days(45))
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let range_end_naive = (self.anchor_date + Duration::days(45))
            .and_hms_opt(23, 59, 59)
            .unwrap();
        let range_start = Local
            .from_local_datetime(&range_start_naive)
            .single()
            .unwrap_or_else(Local::now);
        let range_end = Local
            .from_local_datetime(&range_end_naive)
            .single()
            .unwrap_or_else(Local::now);

        let mut occs = expand_occurrences(&self.events, &self.calendars, range_start, range_end);
        if !query.is_empty() {
            occs.retain(|o| {
                o.event.title.to_lowercase().contains(&query)
                    || o.event.location.to_lowercase().contains(&query)
                    || o.event.description.to_lowercase().contains(&query)
            });
        }
        occs
    }

    fn default_writable_calendar_id(&self) -> String {
        self.calendars
            .iter()
            .find(|c| c.visible && !c.read_only)
            .or_else(|| self.calendars.first())
            .map(|c| c.id.clone())
            .unwrap_or_else(|| "local-default".to_string())
    }

    fn handle_quick_add_submit(&mut self, raw: &str, cx: &mut Context<Self>) {
        let Some(parsed) = parse_quick_event_input(
            raw,
            self.selected_date,
            self.settings.default_reminder_minutes,
        ) else {
            return;
        };

        let cal_id = self.default_writable_calendar_id();
        let is_remote_cal = self
            .calendars
            .iter()
            .find(|c| c.id == cal_id)
            .map(|c| !c.remote_url.is_empty())
            .unwrap_or(false);

        let (start_utc, end_utc) = if parsed.all_day {
            let s_naive = parsed.date.and_hms_opt(0, 0, 0).unwrap();
            let e_naive = (parsed.date + Duration::days(1))
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let s = Local
                .from_local_datetime(&s_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let e = Local
                .from_local_datetime(&e_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(s + Duration::days(1));
            (s, e)
        } else {
            let st = parsed
                .start_time
                .unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap());
            let s_naive = parsed.date.and_time(st);
            let s = Local
                .from_local_datetime(&s_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let e = s + Duration::minutes(parsed.duration_minutes);
            (s, e)
        };

        let ev = ScheduleEvent {
            id: uuid::Uuid::new_v4().to_string(),
            calendar_id: cal_id,
            uid: uuid::Uuid::new_v4().to_string(),
            remote_href: None,
            etag: None,
            title: parsed.title.clone(),
            description: String::new(),
            location: parsed.location.clone(),
            start_utc,
            end_utc,
            all_day: parsed.all_day,
            rrule: None,
            exdates: vec![],
            reminder_minutes: parsed.reminder_minutes,
            raw_ics: None,
            sync_status: if is_remote_cal {
                SyncStatus::PendingCreate
            } else {
                SyncStatus::Synced
            },
            updated_at: Utc::now(),
        };

        if self.db.upsert_event(&ev).is_ok() {
            self.quick_add_input.update(cx, |i, cx| i.set_text("", cx));
            self.selected_date = parsed.date;
            self.anchor_date = parsed.date;
            self.mini_month_date =
                NaiveDate::from_ymd_opt(parsed.date.year(), parsed.date.month(), 1).unwrap();
            self.reload_from_db();

            let time_desc = if parsed.all_day {
                "全天".to_string()
            } else {
                start_utc
                    .with_timezone(&Local)
                    .format("%m-%d %H:%M")
                    .to_string()
            };
            self.show_banner(format!("✓ 已快速创建「{}」({})", parsed.title, time_desc), cx);

            let db_rem = self.db.clone();
            self.runtime.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    reminder::process_due_reminders(&db_rem)
                })
                .await;
            });

            if is_remote_cal {
                self.trigger_sync(cx);
            }
        }
    }

    fn open_new_event_modal(
        &mut self,
        date: NaiveDate,
        hour: Option<u32>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let start_hour = hour.unwrap_or(9);
        let end_hour = (start_hour + 1).min(23);
        let default_cal = self.default_writable_calendar_id();

        let title_input = cx.new(|cx| TextInput::new(cx, "例如：项目需求评审会", false));
        let start_date_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "YYYY-MM-DD", false);
            inp.set_text(date.format("%Y-%m-%d").to_string(), cx);
            inp
        });
        let start_time_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "HH:MM", false);
            inp.set_text(format!("{:02}:00", start_hour), cx);
            inp
        });
        let end_date_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "YYYY-MM-DD", false);
            inp.set_text(date.format("%Y-%m-%d").to_string(), cx);
            inp
        });
        let end_time_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "HH:MM", false);
            inp.set_text(format!("{:02}:00", end_hour), cx);
            inp
        });
        let location_input = cx.new(|cx| TextInput::new(cx, "会议室 / 线上会议链接", false));
        let desc_input = cx.new(|cx| TextInput::new(cx, "日程备注...", false));

        if let Some(w) = window {
            w.focus(&title_input.focus_handle(cx));
        }

        self.active_modal = Some(ActiveModal::Event(EventEditorState {
            editing_event_id: None,
            title_input,
            start_date_input,
            start_time_input,
            end_date_input,
            end_time_input,
            location_input,
            desc_input,
            calendar_id: default_cal,
            all_day: false,
            reminder_minutes: self.settings.default_reminder_minutes,
            rrule_preset: None,
            error_message: None,
        }));
        self.last_theme_dark = None;
        cx.notify();
    }

    fn open_edit_event_modal(
        &mut self,
        ev: ScheduleEvent,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let start_local = ev.start_utc.with_timezone(&Local);
        let end_local = if ev.all_day {
            (ev.end_utc - Duration::seconds(1)).with_timezone(&Local)
        } else {
            ev.end_utc.with_timezone(&Local)
        };

        let title_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "日程标题", false);
            inp.set_text(ev.title.clone(), cx);
            inp
        });
        let start_date_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "YYYY-MM-DD", false);
            inp.set_text(start_local.format("%Y-%m-%d").to_string(), cx);
            inp
        });
        let start_time_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "HH:MM", false);
            inp.set_text(start_local.format("%H:%M").to_string(), cx);
            inp
        });
        let end_date_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "YYYY-MM-DD", false);
            inp.set_text(end_local.format("%Y-%m-%d").to_string(), cx);
            inp
        });
        let end_time_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "HH:MM", false);
            inp.set_text(end_local.format("%H:%M").to_string(), cx);
            inp
        });
        let location_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "地点", false);
            inp.set_text(ev.location.clone(), cx);
            inp
        });
        let desc_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "备注说明", false);
            inp.set_text(ev.description.clone(), cx);
            inp
        });

        let rrule_preset = ev.rrule.as_deref().and_then(|r| {
            if r.contains("FREQ=DAILY") {
                Some("FREQ=DAILY".to_string())
            } else if r.contains("FREQ=WEEKLY") {
                Some("FREQ=WEEKLY".to_string())
            } else if r.contains("FREQ=MONTHLY") {
                Some("FREQ=MONTHLY".to_string())
            } else if r.contains("FREQ=YEARLY") {
                Some("FREQ=YEARLY".to_string())
            } else {
                None
            }
        });

        if let Some(w) = window {
            w.focus(&title_input.focus_handle(cx));
        }

        self.active_modal = Some(ActiveModal::Event(EventEditorState {
            editing_event_id: Some(ev.id),
            title_input,
            start_date_input,
            start_time_input,
            end_date_input,
            end_time_input,
            location_input,
            desc_input,
            calendar_id: ev.calendar_id,
            all_day: ev.all_day,
            reminder_minutes: ev.reminder_minutes,
            rrule_preset,
            error_message: None,
        }));
        self.last_theme_dark = None;
        cx.notify();
    }

    fn handle_event_quick_action(&mut self, action: EventQuickAction, cx: &mut Context<Self>) {
        let Some(ActiveModal::Event(ref mut modal)) = self.active_modal else {
            return;
        };
        let today = Local::now().date_naive();
        match action {
            EventQuickAction::DateToday
            | EventQuickAction::DateTomorrow
            | EventQuickAction::DateDayAfter
            | EventQuickAction::DateNextMonday => {
                let d = match action {
                    EventQuickAction::DateToday => today,
                    EventQuickAction::DateTomorrow => today + Duration::days(1),
                    EventQuickAction::DateDayAfter => today + Duration::days(2),
                    EventQuickAction::DateNextMonday => {
                        let cur = today.weekday().num_days_from_monday() as i64;
                        today + Duration::days(7 - cur)
                    }
                    _ => today,
                };
                let s = d.format("%Y-%m-%d").to_string();
                modal.start_date_input.update(cx, |i, cx| i.set_text(s.clone(), cx));
                modal.end_date_input.update(cx, |i, cx| i.set_text(s, cx));
            }
            EventQuickAction::ShiftDays(delta) => {
                let sd = NaiveDate::parse_from_str(modal.start_date_input.read(cx).text().trim(), "%Y-%m-%d")
                    .unwrap_or(today)
                    + Duration::days(delta);
                let ed = NaiveDate::parse_from_str(modal.end_date_input.read(cx).text().trim(), "%Y-%m-%d")
                    .unwrap_or(sd)
                    + Duration::days(delta);
                modal.start_date_input.update(cx, |i, cx| i.set_text(sd.format("%Y-%m-%d").to_string(), cx));
                modal.end_date_input.update(cx, |i, cx| i.set_text(ed.format("%Y-%m-%d").to_string(), cx));
            }
            EventQuickAction::DurationMins(mins) => {
                let sd = NaiveDate::parse_from_str(modal.start_date_input.read(cx).text().trim(), "%Y-%m-%d")
                    .unwrap_or(today);
                let st = NaiveTime::parse_from_str(modal.start_time_input.read(cx).text().trim(), "%H:%M")
                    .unwrap_or_else(|_| NaiveTime::from_hms_opt(9, 0, 0).unwrap());
                let end_dt = sd.and_time(st) + Duration::minutes(mins);
                modal.end_date_input.update(cx, |i, cx| i.set_text(end_dt.date().format("%Y-%m-%d").to_string(), cx));
                modal.end_time_input.update(cx, |i, cx| i.set_text(end_dt.time().format("%H:%M").to_string(), cx));
            }
            EventQuickAction::ShiftStartMins(mins) => {
                let sd = NaiveDate::parse_from_str(modal.start_date_input.read(cx).text().trim(), "%Y-%m-%d")
                    .unwrap_or(today);
                let st = NaiveTime::parse_from_str(modal.start_time_input.read(cx).text().trim(), "%H:%M")
                    .unwrap_or_else(|_| NaiveTime::from_hms_opt(9, 0, 0).unwrap());
                let ed = NaiveDate::parse_from_str(modal.end_date_input.read(cx).text().trim(), "%Y-%m-%d")
                    .unwrap_or(sd);
                let et = NaiveTime::parse_from_str(modal.end_time_input.read(cx).text().trim(), "%H:%M")
                    .unwrap_or_else(|_| NaiveTime::from_hms_opt(10, 0, 0).unwrap());
                let dur = (ed.and_time(et) - sd.and_time(st)).max(Duration::minutes(30));
                let new_start = sd.and_time(st) + Duration::minutes(mins);
                let new_end = new_start + dur;
                modal.start_date_input.update(cx, |i, cx| i.set_text(new_start.date().format("%Y-%m-%d").to_string(), cx));
                modal.start_time_input.update(cx, |i, cx| i.set_text(new_start.time().format("%H:%M").to_string(), cx));
                modal.end_date_input.update(cx, |i, cx| i.set_text(new_end.date().format("%Y-%m-%d").to_string(), cx));
                modal.end_time_input.update(cx, |i, cx| i.set_text(new_end.time().format("%H:%M").to_string(), cx));
            }
            EventQuickAction::DuplicateAsNew => {
                modal.editing_event_id = None;
                let cur_title = modal.title_input.read(cx).text();
                modal
                    .title_input
                    .update(cx, |i, cx| i.set_text(format!("{cur_title} (副本)"), cx));
            }
        }
        cx.notify();
    }

    fn save_event_modal(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Event(ref mut modal)) = self.active_modal else {
            return;
        };

        let title = modal.title_input.read(cx).text().trim().to_string();
        if title.is_empty() {
            modal.error_message = Some("请输入日程标题".to_string());
            cx.notify();
            return;
        }

        let start_date_str = modal.start_date_input.read(cx).text();
        let end_date_str = modal.end_date_input.read(cx).text();
        let Ok(sd) = NaiveDate::parse_from_str(start_date_str.trim(), "%Y-%m-%d") else {
            modal.error_message = Some("开始日期格式错误，请使用 YYYY-MM-DD".to_string());
            cx.notify();
            return;
        };
        let Ok(ed) = NaiveDate::parse_from_str(end_date_str.trim(), "%Y-%m-%d") else {
            modal.error_message = Some("结束日期格式错误，请使用 YYYY-MM-DD".to_string());
            cx.notify();
            return;
        };

        let (start_utc, end_utc) = if modal.all_day {
            let s_naive = sd.and_hms_opt(0, 0, 0).unwrap();
            let e_naive = (ed.max(sd) + Duration::days(1))
                .and_hms_opt(0, 0, 0)
                .unwrap();
            let s = Local
                .from_local_datetime(&s_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let e = Local
                .from_local_datetime(&e_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(s + Duration::days(1));
            (s, e)
        } else {
            let st_str = modal.start_time_input.read(cx).text();
            let et_str = modal.end_time_input.read(cx).text();
            let Ok(st) = NaiveTime::parse_from_str(st_str.trim(), "%H:%M") else {
                modal.error_message = Some("开始时间格式错误，请使用 HH:MM (如 09:30)".to_string());
                cx.notify();
                return;
            };
            let Ok(et) = NaiveTime::parse_from_str(et_str.trim(), "%H:%M") else {
                modal.error_message = Some("结束时间格式错误，请使用 HH:MM (如 10:30)".to_string());
                cx.notify();
                return;
            };
            let s_naive = sd.and_time(st);
            let e_naive = ed.and_time(et);
            let s = Local
                .from_local_datetime(&s_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let mut e = Local
                .from_local_datetime(&e_naive)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or(s + Duration::hours(1));
            if e <= s {
                e = s + Duration::hours(1);
            }
            (s, e)
        };

        let existing = modal
            .editing_event_id
            .as_ref()
            .and_then(|id| self.events.iter().find(|e| &e.id == id))
            .cloned();

        let is_remote_cal = self
            .calendars
            .iter()
            .find(|c| c.id == modal.calendar_id)
            .map(|c| !c.remote_url.is_empty())
            .unwrap_or(false);

        let sync_status = if !is_remote_cal {
            SyncStatus::Synced
        } else if let Some(ref ex) = existing {
            if ex.remote_href.is_some() {
                SyncStatus::PendingUpdate
            } else {
                SyncStatus::PendingCreate
            }
        } else {
            SyncStatus::PendingCreate
        };

        let event = ScheduleEvent {
            id: existing
                .as_ref()
                .map(|e| e.id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            calendar_id: modal.calendar_id.clone(),
            uid: existing
                .as_ref()
                .map(|e| e.uid.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            remote_href: existing.as_ref().and_then(|e| e.remote_href.clone()),
            etag: existing.as_ref().and_then(|e| e.etag.clone()),
            title: title.clone(),
            description: modal.desc_input.read(cx).text(),
            location: modal.location_input.read(cx).text(),
            start_utc,
            end_utc,
            all_day: modal.all_day,
            rrule: modal.rrule_preset.clone(),
            exdates: existing.map(|e| e.exdates).unwrap_or_default(),
            reminder_minutes: modal.reminder_minutes,
            raw_ics: None,
            sync_status,
            updated_at: Utc::now(),
        };

        if let Err(e) = self.db.upsert_event(&event) {
            modal.error_message = Some(format!("保存失败: {e}"));
            cx.notify();
            return;
        }

        self.active_modal = None;
        self.reload_from_db();
        self.show_banner(format!("✓ 已保存日程「{title}」"), cx);

        let db_rem = self.db.clone();
        self.runtime.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || {
                reminder::process_due_reminders(&db_rem)
            })
            .await;
        });

        if is_remote_cal {
            self.trigger_sync(cx);
        }
        cx.notify();
    }

    fn delete_event_by_id(&mut self, ev_id: &str, cx: &mut Context<Self>) {
        let ev_title = self
            .events
            .iter()
            .find(|e| e.id == ev_id)
            .map(|e| e.title.clone())
            .unwrap_or_else(|| "日程".to_string());
        let is_remote = self
            .events
            .iter()
            .find(|e| e.id == ev_id)
            .and_then(|e| self.calendars.iter().find(|c| c.id == e.calendar_id))
            .map(|c| !c.remote_url.is_empty())
            .unwrap_or(false);

        let _ = self.db.mark_event_deleted(ev_id);
        self.reload_from_db();
        self.show_banner(format!("✓ 已删除「{ev_title}」"), cx);
        if is_remote {
            self.trigger_sync(cx);
        }
        cx.notify();
    }

    fn delete_event_modal(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Event(ref modal)) = self.active_modal else {
            return;
        };
        let Some(ev_id) = modal.editing_event_id.clone() else {
            return;
        };
        self.active_modal = None;
        self.delete_event_by_id(&ev_id, cx);
    }

    fn open_context_menu(
        &mut self,
        position: Point<Pixels>,
        target: ContextMenuTarget,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = Some(ContextMenuState { position, target });
        cx.notify();
    }

    fn handle_context_menu_action(&mut self, action: ContextMenuAction, cx: &mut Context<Self>) {
        self.context_menu = None;
        let is_cal_remote = |calendars: &[Calendar], cal_id: &str| -> bool {
            calendars
                .iter()
                .find(|c| c.id == cal_id)
                .map(|c| !c.remote_url.is_empty())
                .unwrap_or(false)
        };

        match action {
            ContextMenuAction::EditEvent(ev) => {
                self.open_edit_event_modal(ev, None, cx);
            }
            ContextMenuAction::DuplicateEvent(ev) => {
                let is_remote = is_cal_remote(&self.calendars, &ev.calendar_id);
                let new_id = uuid::Uuid::new_v4().to_string();
                let mut copy = ev.clone();
                copy.id = new_id.clone();
                copy.uid = format!("{new_id}@caldavmaster");
                copy.remote_href = None;
                copy.etag = None;
                copy.title = format!("{} (副本)", ev.title);
                copy.sync_status = if is_remote {
                    SyncStatus::PendingCreate
                } else {
                    SyncStatus::Synced
                };
                copy.updated_at = Utc::now();
                let _ = self.db.upsert_event(&copy);
                self.reload_from_db();
                self.show_banner(format!("✓ 已复制日程「{}」", copy.title), cx);
                if is_remote {
                    self.trigger_sync(cx);
                }
                cx.notify();
            }
            ContextMenuAction::PostponeEventHours(mut ev, hours) => {
                let is_remote = is_cal_remote(&self.calendars, &ev.calendar_id);
                ev.start_utc += Duration::hours(hours);
                ev.end_utc += Duration::hours(hours);
                if is_remote && ev.sync_status == SyncStatus::Synced {
                    ev.sync_status = SyncStatus::PendingUpdate;
                }
                ev.updated_at = Utc::now();
                let _ = self.db.upsert_event(&ev);
                self.reload_from_db();
                self.show_banner(format!("✓ 已将「{}」推迟 {} 小时", ev.title, hours), cx);
                if is_remote {
                    self.trigger_sync(cx);
                }
                cx.notify();
            }
            ContextMenuAction::PostponeEventDays(mut ev, days) => {
                let is_remote = is_cal_remote(&self.calendars, &ev.calendar_id);
                ev.start_utc += Duration::days(days);
                ev.end_utc += Duration::days(days);
                if is_remote && ev.sync_status == SyncStatus::Synced {
                    ev.sync_status = SyncStatus::PendingUpdate;
                }
                ev.updated_at = Utc::now();
                let _ = self.db.upsert_event(&ev);
                self.reload_from_db();
                self.show_banner(format!("✓ 已将「{}」顺延 {} 天", ev.title, days), cx);
                if is_remote {
                    self.trigger_sync(cx);
                }
                cx.notify();
            }
            ContextMenuAction::ToggleEventReminder(mut ev) => {
                let is_remote = is_cal_remote(&self.calendars, &ev.calendar_id);
                let enabled = if ev.reminder_minutes.is_some() {
                    ev.reminder_minutes = None;
                    false
                } else {
                    ev.reminder_minutes = Some(self.settings.default_reminder_minutes.unwrap_or(15));
                    true
                };
                if is_remote && ev.sync_status == SyncStatus::Synced {
                    ev.sync_status = SyncStatus::PendingUpdate;
                }
                ev.updated_at = Utc::now();
                let _ = self.db.upsert_event(&ev);
                self.reload_from_db();
                self.show_banner(
                    if enabled {
                        format!("✓ 已开启「{}」提醒", ev.title)
                    } else {
                        format!("✓ 已关闭「{}」提醒", ev.title)
                    },
                    cx,
                );
                if is_remote {
                    self.trigger_sync(cx);
                }
                cx.notify();
            }
            ContextMenuAction::DeleteEvent(ev) => {
                self.delete_event_by_id(&ev.id, cx);
            }
            ContextMenuAction::CreateEventAt(date, hour, all_day) => {
                self.selected_date = date;
                self.open_new_event_modal(date, hour, None, cx);
                if all_day {
                    if let Some(ActiveModal::Event(ref mut m)) = self.active_modal {
                        m.all_day = true;
                    }
                }
                cx.notify();
            }
            ContextMenuAction::OpenDayView(date) => {
                self.selected_date = date;
                self.anchor_date = date;
                self.view_mode = CalendarViewMode::Day;
                cx.notify();
            }
            ContextMenuAction::SyncNow => {
                self.trigger_sync(cx);
            }
            ContextMenuAction::SoloCalendar(cal_id) => {
                for cal in &self.calendars {
                    let _ = self.db.set_calendar_visible(&cal.id, cal.id == cal_id);
                }
                self.reload_from_db();
                self.show_banner("✓ 已仅显示所选日历", cx);
                cx.notify();
            }
            ContextMenuAction::ShowAllCalendars => {
                for cal in &self.calendars {
                    let _ = self.db.set_calendar_visible(&cal.id, true);
                }
                self.reload_from_db();
                self.show_banner("✓ 已显示全部日历", cx);
                cx.notify();
            }
            ContextMenuAction::EditCalendar(cal) => {
                self.open_calendar_modal(Some(cal), cx);
            }
            ContextMenuAction::ExportCalendar(cal_id) => {
                self.export_ics_to_disk(Some(cal_id), cx);
            }
            ContextMenuAction::DeleteLocalCalendar(cal_id) => {
                let _ = self.db.delete_local_calendar(&cal_id);
                self.reload_from_db();
                self.show_banner("✓ 已删除本地日历", cx);
                cx.notify();
            }
        }
    }

    fn open_account_modal(&mut self, existing: Option<Account>, cx: &mut Context<Self>) {
        let editing_id = existing.as_ref().map(|a| a.id.clone());
        let name_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "例如：我的 Nextcloud 日历", false);
            if let Some(ref a) = existing {
                inp.set_text(a.name.clone(), cx);
            }
            inp
        });
        let server_url_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "https://cloud.example.com/remote.php/dav", false);
            if let Some(ref a) = existing {
                inp.set_text(a.server_url.clone(), cx);
            }
            inp
        });
        let username_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "user@example.com", false);
            if let Some(ref a) = existing {
                inp.set_text(a.username.clone(), cx);
            }
            inp
        });
        let password_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "密码或应用专用密码", true);
            if let Some(ref a) = existing {
                inp.set_text(a.password.clone(), cx);
            }
            inp
        });

        self.active_modal = Some(ActiveModal::Account(AccountEditorState {
            editing_account_id: editing_id,
            name_input,
            server_url_input,
            username_input,
            password_input,
            testing: false,
            status_message: None,
        }));
        self.last_theme_dark = None;
        cx.notify();
    }

    fn open_calendar_modal(&mut self, existing: Option<Calendar>, cx: &mut Context<Self>) {
        let is_local = existing
            .as_ref()
            .map(|c| c.account_id == "local")
            .unwrap_or(true);
        let color = existing
            .as_ref()
            .map(|c| c.color.clone())
            .unwrap_or_else(|| "#107C10".to_string());
        let editing_calendar_id = existing.as_ref().map(|c| c.id.clone());
        let name_input = cx.new(|cx| {
            let mut inp = TextInput::new(cx, "例如：工作安排 / 健身计划", false);
            if let Some(ref c) = existing {
                inp.set_text(c.name.clone(), cx);
            }
            inp
        });

        self.active_modal = Some(ActiveModal::Calendar(CalendarEditorState {
            editing_calendar_id,
            is_local,
            name_input,
            color,
        }));
        self.last_theme_dark = None;
        cx.notify();
    }

    fn save_calendar_modal(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Calendar(ref modal)) = self.active_modal else {
            return;
        };
        let raw_name = modal.name_input.read(cx).text().trim().to_string();
        let name = if raw_name.is_empty() {
            "新建日历".to_string()
        } else {
            raw_name
        };
        let color = modal.color.clone();

        if let Some(ref cid) = modal.editing_calendar_id {
            let _ = self.db.update_calendar_meta(cid, &name, &color);
            self.show_banner(format!("✓ 已更新日历「{name}」"), cx);
        } else {
            let cal = Calendar {
                id: uuid::Uuid::new_v4().to_string(),
                account_id: "local".to_string(),
                name: name.clone(),
                remote_url: String::new(),
                color,
                ctag: None,
                sync_token: None,
                visible: true,
                read_only: false,
            };
            let _ = self.db.upsert_calendar(&cal);
            self.show_banner(format!("✓ 已创建本地日历「{name}」"), cx);
        }
        self.active_modal = None;
        self.reload_from_db();
        cx.notify();
    }

    fn import_ics_from_disk(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择要导入的 .ics 日历文件".into()),
        });
        let db = self.db.clone();
        let target_cal_id = self.default_writable_calendar_id();
        let is_remote = self
            .calendars
            .iter()
            .find(|c| c.id == target_cal_id)
            .map(|c| !c.remote_url.is_empty())
            .unwrap_or(false);
        let tx = self.signal_tx.clone();

        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(path) = paths.into_iter().next() {
                    let msg = match std::fs::read_to_string(&path) {
                        Ok(content) => match parse_ics_events(&content, &target_cal_id, None, None) {
                            Ok(mut evs) => {
                                let count = evs.len();
                                for ev in &mut evs {
                                    ev.id = uuid::Uuid::new_v4().to_string();
                                    ev.sync_status = if is_remote {
                                        SyncStatus::PendingCreate
                                    } else {
                                        SyncStatus::Synced
                                    };
                                    let _ = db.upsert_event(ev);
                                }
                                format!("✓ 已成功导入 {count} 条日程")
                            }
                            Err(e) => format!("✕ ICS 解析失败: {e}"),
                        },
                        Err(e) => format!("✕ 读取文件失败: {e}"),
                    };
                    let _ = this.update(cx, |app, cx| {
                        app.reload_from_db();
                        app.show_banner(msg, cx);
                        if is_remote {
                            app.trigger_sync(cx);
                        }
                    });
                }
            }
            let _ = tx;
        })
        .detach();
    }

    fn export_ics_to_disk(&mut self, calendar_id: Option<String>, cx: &mut Context<Self>) {
        let (cal_name, events_to_export): (String, Vec<ScheduleEvent>) =
            if let Some(ref cid) = calendar_id {
                let name = self
                    .calendars
                    .iter()
                    .find(|c| &c.id == cid)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "CalDavMaster".into());
                let evs = self
                    .events
                    .iter()
                    .filter(|e| &e.calendar_id == cid)
                    .cloned()
                    .collect();
                (name, evs)
            } else {
                ("CalDavMaster-Backup".into(), self.events.clone())
            };

        let suggested = format!("{cal_name}.ics");
        let start_dir = UserDirs::new()
            .and_then(|u| u.desktop_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let rx = cx.prompt_for_new_path(&start_dir, Some(&suggested));
        let ics_content = export_events_to_ics(&events_to_export, &cal_name);
        let count = events_to_export.len();

        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(dest))) = rx.await {
                let msg = match std::fs::write(&dest, ics_content.as_bytes()) {
                    Ok(()) => format!("✓ 已导出 {count} 条日程至 {}", dest.display()),
                    Err(e) => format!("✕ 导出失败: {e}"),
                };
                let _ = this.update(cx, |app, cx| {
                    app.show_banner(msg, cx);
                });
            }
        })
        .detach();
    }

    fn test_account_connection(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Account(ref mut modal)) = self.active_modal else {
            return;
        };
        let url = modal.server_url_input.read(cx).text();
        let user = modal.username_input.read(cx).text();
        let pass = modal.password_input.read(cx).text();

        modal.testing = true;
        modal.status_message = None;
        cx.notify();

        let tx = self.signal_tx.clone();
        self.runtime.spawn(async move {
            let res = match CalDavClient::new() {
                Ok(client) => client.discover_calendars(&url, &user, &pass).await,
                Err(e) => Err(e),
            };
            let msg = match res {
                Ok((_, _, cals)) => {
                    let names: Vec<String> = cals.iter().map(|c| c.name.clone()).collect();
                    AppSignal::TestConnectionResult {
                        ok: true,
                        message: if names.is_empty() {
                            "连接成功！但未在该地址下发现日历集合，请检查 CalDAV 路径。".into()
                        } else {
                            format!("连接成功！发现 {} 个日历: {}", names.len(), names.join("、"))
                        },
                    }
                }
                Err(e) => AppSignal::TestConnectionResult {
                    ok: false,
                    message: format!("连接失败: {e}"),
                },
            };
            let _ = tx.send(msg);
        });
    }

    fn save_account_modal(&mut self, cx: &mut Context<Self>) {
        let Some(ActiveModal::Account(ref mut modal)) = self.active_modal else {
            return;
        };
        let name = modal.name_input.read(cx).text().trim().to_string();
        let url = modal.server_url_input.read(cx).text().trim().to_string();
        let user = modal.username_input.read(cx).text().trim().to_string();
        let pass = modal.password_input.read(cx).text();

        if url.is_empty() || user.is_empty() {
            modal.status_message = Some((false, "请填写服务器地址和用户名".to_string()));
            cx.notify();
            return;
        }

        let is_editing = modal.editing_account_id.is_some();
        let account_id = modal
            .editing_account_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

        modal.testing = true;
        modal.status_message = Some((true, "正在连接并同步日历...".to_string()));
        cx.notify();

        let account_name = if name.is_empty() {
            user.clone()
        } else {
            name
        };
        let mut account = Account {
            id: account_id.clone(),
            name: account_name,
            server_url: url,
            username: user,
            password: pass,
            principal_url: None,
            calendar_home_url: None,
            is_local: false,
            last_sync_at: None,
            last_error: None,
        };

        let db = self.db.clone();
        let tx = self.signal_tx.clone();
        self.runtime.spawn(async move {
            let res = async {
                let client = CalDavClient::new()?;
                db.upsert_account(&account)?;
                let (pulled, pushed) = client.sync_account(&db, &mut account).await?;
                account.last_sync_at = Some(Utc::now());
                account.last_error = None;
                db.upsert_account(&account)?;
                Ok::<_, anyhow::Error>((pulled, pushed))
            }
            .await;

            match res {
                Ok((pulled, pushed)) => {
                    let _ = tx.send(AppSignal::AccountSavedAndSynced {
                        ok: true,
                        message: format!("同步完成（拉取 {pulled}，推送 {pushed}）"),
                    });
                }
                Err(e) => {
                    if !is_editing {
                        let _ = db.delete_account(&account.id);
                    }
                    let _ = tx.send(AppSignal::AccountSavedAndSynced {
                        ok: false,
                        message: format!("同步失败: {e}"),
                    });
                }
            }
        });
    }

    fn step_period(&mut self, forward: bool, cx: &mut Context<Self>) {
        let dir = if forward { 1 } else { -1 };
        match self.view_mode {
            CalendarViewMode::Month => {
                let mut y = self.anchor_date.year();
                let mut m = self.anchor_date.month() as i32 + dir;
                if m > 12 {
                    m = 1;
                    y += 1;
                } else if m < 1 {
                    m = 12;
                    y -= 1;
                }
                self.anchor_date = NaiveDate::from_ymd_opt(y, m as u32, 1).unwrap();
                self.mini_month_date = self.anchor_date;
            }
            CalendarViewMode::Week => {
                self.anchor_date += Duration::days(dir as i64 * 7);
                self.selected_date = self.anchor_date;
            }
            CalendarViewMode::Day => {
                self.anchor_date += Duration::days(dir as i64);
                self.selected_date = self.anchor_date;
            }
        }
        cx.notify();
    }

    fn jump_today(&mut self, cx: &mut Context<Self>) {
        let today = Local::now().date_naive();
        self.anchor_date = today;
        self.selected_date = today;
        self.mini_month_date = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap();
        cx.notify();
    }

    fn apply_theme_to_inputs(&self, theme: Win11Theme, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |inp, cx| inp.apply_theme(theme, cx));
        self.quick_add_input
            .update(cx, |inp, cx| inp.apply_theme(theme, cx));
        if let Some(ref modal) = self.active_modal {
            match modal {
                ActiveModal::Event(m) => {
                    m.title_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.start_date_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.start_time_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.end_date_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.end_time_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.location_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.desc_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                }
                ActiveModal::Account(m) => {
                    m.name_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.server_url_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.username_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                    m.password_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                }
                ActiveModal::Calendar(m) => {
                    m.name_input.update(cx, |i, cx| i.apply_theme(theme, cx));
                }
                ActiveModal::Settings => {}
            }
        }
    }

    fn render_titlebar(&self, theme: Win11Theme, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sync_badge_text: String = match &self.sync_state {
            SyncState::Idle => {
                if self.accounts.iter().any(|a| !a.is_local) {
                    "CalDAV 就绪".into()
                } else {
                    "本地模式".into()
                }
            }
            SyncState::Syncing => "正在同步...".into(),
            SyncState::Success(dt) => format!("已同步 · {}", dt.format("%H:%M")),
            SyncState::Error(_) => "同步失败".into(),
        };
        let sync_dot_color = match &self.sync_state {
            SyncState::Syncing => theme.accent,
            SyncState::Success(_) => theme.success,
            SyncState::Error(_) => theme.danger,
            SyncState::Idle => theme.text_muted,
        };

        let period_title = match self.view_mode {
            CalendarViewMode::Month => format!("{}年 {}月", self.anchor_date.year(), self.anchor_date.month()),
            CalendarViewMode::Week => {
                let ws = week_start_for(self.anchor_date, self.settings.first_day_of_week);
                let we = ws + Duration::days(6);
                format!("{}/{} - {}/{}", ws.month(), ws.day(), we.month(), we.day())
            }
            CalendarViewMode::Day => format!(
                "{}年{}月{}日",
                self.selected_date.year(),
                self.selected_date.month(),
                self.selected_date.day()
            ),
        };

        let (theme_icon, theme_label) = match self.settings.theme {
            ThemeMode::System => (glyph::SYSTEM_THEME, "跟随系统"),
            ThemeMode::Light => (glyph::SUN, "浅色"),
            ThemeMode::Dark => (glyph::MOON, "深色"),
        };

        let is_maximized = window.is_maximized();

        let top_chrome = div()
            .flex()
            .items_center()
            .w_full()
            .h(px(36.))
            .pl(px(14.))
            .bg(theme.titlebar_bg)
            .border_b_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .window_control_area(WindowControlArea::Drag)
                    .flex()
                    .items_center()
                    .h_full()
                    .gap(px(8.))
                    .child(
                        img(self.app_icon_image.clone())
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(4.)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child("CalDavMaster"),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.text_muted)
                            .child("Win11 日程与同步"),
                    ),
            )
            // Wide central drag region covering all empty space in the titlebar
            .child(
                div()
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .h_full(),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("sync-status-pill")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .px(px(9.))
                            .h(px(22.))
                            .rounded(px(11.))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| this.trigger_sync(cx)))
                            .child(div().w(px(7.)).h(px(7.)).rounded(px(4.)).bg(sync_dot_color))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .child(sync_badge_text),
                            ),
                    )
                    .child(
                        div()
                            .id("btn-theme-cycle")
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(9.))
                            .h(px(22.))
                            .rounded(px(11.))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings.theme = match this.settings.theme {
                                    ThemeMode::System => ThemeMode::Light,
                                    ThemeMode::Light => ThemeMode::Dark,
                                    ThemeMode::Dark => ThemeMode::System,
                                };
                                let _ = this.db.save_settings(&this.settings);
                                this.last_theme_dark = None;
                                cx.notify();
                            }))
                            .child(fluent_icon(theme_icon, 11.0, theme.text_primary))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .child(theme_label),
                            ),
                    )
                    .child(
                        div()
                            .id("btn-hide-to-tray")
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .px(px(9.))
                            .h(px(22.))
                            .rounded(px(11.))
                            .bg(theme.card_bg)
                            .border_1()
                            .border_color(theme.border)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_hover_bg))
                            .on_click(cx.listener(|_this, _, _, _cx| {
                                win11::hide_main_window();
                            }))
                            .child(fluent_icon(glyph::CHEVRON_DOWN, 10.5, theme.text_primary))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .child("收起托盘"),
                            ),
                    )
                    .child(
                        div()
                            .window_control_area(WindowControlArea::Drag)
                            .w(px(12.))
                            .h_full(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h_full()
                            .child(win_caption_button(
                                "win-min",
                                glyph::WIN_MIN,
                                WindowControlArea::Min,
                                false,
                                theme,
                                |window, _| window.minimize_window(),
                            ))
                            .child(win_caption_button(
                                "win-max",
                                if is_maximized {
                                    glyph::WIN_RESTORE
                                } else {
                                    glyph::WIN_MAX
                                },
                                WindowControlArea::Max,
                                false,
                                theme,
                                |window, _| window.zoom_window(),
                            ))
                            .child(win_caption_button(
                                "win-close",
                                glyph::WIN_CLOSE,
                                WindowControlArea::Close,
                                true,
                                theme,
                                {
                                    let db_close = self.db.clone();
                                    move |_window, cx| {
                                        let minimize = db_close
                                            .load_settings()
                                            .map(|s| s.minimize_to_tray)
                                            .unwrap_or(true);
                                        if minimize {
                                            win11::hide_main_window();
                                        } else {
                                            win11::remove_tray_icon();
                                            cx.quit();
                                        }
                                    }
                                },
                            )),
                    ),
            );

        let action_toolbar = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(46.))
            .px(px(14.))
            .bg(theme.sidebar_bg)
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        secondary_button("nav-today", "今天", theme)
                            .h(px(30.))
                            .px(px(12.))
                            .text_size(px(12.))
                            .on_click(cx.listener(|this, _, _, cx| this.jump_today(cx))),
                    )
                    .child(
                        secondary_button("nav-prev", "", theme)
                            .h(px(30.))
                            .w(px(30.))
                            .px_0()
                            .child(fluent_icon(glyph::CHEVRON_LEFT, 11.0, theme.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_period(false, cx)
                            })),
                    )
                    .child(
                        secondary_button("nav-next", "", theme)
                            .h(px(30.))
                            .w(px(30.))
                            .px_0()
                            .child(fluent_icon(glyph::CHEVRON_RIGHT, 11.0, theme.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step_period(true, cx)
                            })),
                    )
                    .child(
                        div()
                            .px(px(8.))
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(period_title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .p(px(2.))
                    .rounded(px(6.))
                    .bg(theme.window_bg)
                    .border_1()
                    .border_color(theme.border)
                    .children(
                        [
                            (CalendarViewMode::Month, "月视图"),
                            (CalendarViewMode::Week, "周视图"),
                            (CalendarViewMode::Day, "日视图"),
                        ]
                        .into_iter()
                        .map(|(mode, label)| {
                            let active = self.view_mode == mode;
                            div()
                                .id(SharedString::from(format!("view-mode-{:?}", mode)))
                                .px(px(14.))
                                .h(px(26.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.))
                                .font_weight(if active {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .bg(if active {
                                    gpui::Hsla::from(theme.accent)
                                } else {
                                    gpui::transparent_black()
                                })
                                .text_color(if active {
                                    theme.accent_fg
                                } else {
                                    theme.text_secondary
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.view_mode = mode;
                                    if mode == CalendarViewMode::Week {
                                        this.week_scroll.set_offset(point(px(0.), px(-7.5 * 54.0)));
                                    } else if mode == CalendarViewMode::Day {
                                        this.day_scroll.set_offset(point(px(0.), px(-7.5 * 56.0)));
                                    }
                                    cx.notify();
                                }))
                                .child(label)
                        }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w(px(205.))
                            .child(self.search_input.clone()),
                    )
                    .child(
                        secondary_button("btn-sync-now", "同步", theme)
                            .h(px(30.))
                            .px(px(10.))
                            .text_size(px(12.))
                            .child(fluent_icon(glyph::SYNC, 11.5, theme.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| this.trigger_sync(cx))),
                    )
                    .child(
                        secondary_button("btn-settings", "设置", theme)
                            .h(px(30.))
                            .px(px(10.))
                            .text_size(px(12.))
                            .child(fluent_icon(glyph::SETTINGS, 11.5, theme.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.test_toast_status = None;
                                this.active_modal = Some(ActiveModal::Settings);
                                cx.notify();
                            })),
                    ),
            );

        div()
            .flex()
            .flex_col()
            .w_full()
            .child(top_chrome)
            .child(action_toolbar)
    }

    fn render_sidebar(&self, theme: Win11Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let today = Local::now().date_naive();
        let mini_dates = month_grid_dates(self.mini_month_date, self.settings.first_day_of_week);
        let mini_headers = weekday_names(self.settings.first_day_of_week);

        let mini_calendar = div()
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme.card_bg)
            .border_1()
            .border_color(theme.border_subtle)
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(format!(
                                "{}年{}月",
                                self.mini_month_date.year(),
                                self.mini_month_date.month()
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .id("mini-prev")
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.card_hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let mut y = this.mini_month_date.year();
                                        let mut m = this.mini_month_date.month() as i32 - 1;
                                        if m < 1 {
                                            m = 12;
                                            y -= 1;
                                        }
                                        this.mini_month_date =
                                            NaiveDate::from_ymd_opt(y, m as u32, 1).unwrap();
                                        cx.notify();
                                    }))
                                    .child(fluent_icon(glyph::CHEVRON_LEFT, 10.0, theme.text_secondary)),
                            )
                            .child(
                                div()
                                    .id("mini-next")
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.card_hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let mut y = this.mini_month_date.year();
                                        let mut m = this.mini_month_date.month() as i32 + 1;
                                        if m > 12 {
                                            m = 1;
                                            y += 1;
                                        }
                                        this.mini_month_date =
                                            NaiveDate::from_ymd_opt(y, m as u32, 1).unwrap();
                                        cx.notify();
                                    }))
                                    .child(fluent_icon(glyph::CHEVRON_RIGHT, 10.0, theme.text_secondary)),
                            ),
                    ),
            )
            .child(div().flex().w_full().children(mini_headers.iter().map(|h| {
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .text_size(px(10.))
                    .text_color(theme.text_muted)
                    .child(h.trim_start_matches('周'))
            })))
            .children((0..6).map(|row| {
                div().flex().w_full().children((0..7).map(|col| {
                    let d = mini_dates[row * 7 + col];
                    let in_month = d.month() == self.mini_month_date.month();
                    let is_today = d == today;
                    let is_sel = d == self.selected_date;
                    div()
                        .id(SharedString::from(format!("mini-d-{}", d)))
                        .flex_1()
                        .h(px(23.))
                        .rounded(px(11.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.))
                        .bg(if is_today {
                            gpui::Hsla::from(theme.accent)
                        } else if is_sel {
                            gpui::Hsla::from(theme.accent_soft)
                        } else {
                            gpui::transparent_black()
                        })
                        .text_color(if is_today {
                            theme.accent_fg
                        } else if in_month {
                            theme.text_primary
                        } else {
                            theme.text_muted
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.card_hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_date = d;
                            this.anchor_date = d;
                            cx.notify();
                        }))
                        .child(format!("{}", d.day()))
                }))
            }));

        let accounts_section = div()
            .id("sidebar-accounts-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(8.))
            .overflow_y_scroll()
            .children(self.accounts.iter().map(|acc| {
                let acc_cals: Vec<&Calendar> = self
                    .calendars
                    .iter()
                    .filter(|c| c.account_id == acc.id)
                    .collect();
                let acc_id = acc.id.clone();
                let acc_clone = acc.clone();
                let is_local = acc.is_local;

                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(theme.card_bg)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_secondary)
                                            .child(acc.name.clone()),
                                    )
                                    .when(acc.last_error.is_some(), |el| {
                                        el.child(fluent_icon(glyph::WARNING, 10.5, theme.danger))
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .when(is_local, |el| {
                                        el.child(
                                            div()
                                                .id("add-local-cal")
                                                .px(px(5.))
                                                .rounded(px(4.))
                                                .text_size(px(11.))
                                                .text_color(theme.accent)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.accent_soft))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_calendar_modal(None, cx);
                                                }))
                                                .child("+ 日历"),
                                        )
                                    })
                                    .when(!is_local, |el| {
                                        el.child(
                                            div()
                                                .id(SharedString::from(format!("edit-acc-{}", acc.id)))
                                                .px(px(5.))
                                                .rounded(px(4.))
                                                .text_size(px(11.))
                                                .text_color(theme.text_secondary)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.card_hover_bg))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_account_modal(Some(acc_clone.clone()), cx);
                                                }))
                                                .child("编辑"),
                                        )
                                        .child(
                                            div()
                                                .id(SharedString::from(format!("del-acc-{}", acc.id)))
                                                .px(px(5.))
                                                .rounded(px(4.))
                                                .text_size(px(11.))
                                                .text_color(theme.text_muted)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.danger_soft).text_color(theme.danger))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let _ = this.db.delete_account(&acc_id);
                                                    this.reload_from_db();
                                                    cx.notify();
                                                }))
                                                .child("移除"),
                                        )
                                    }),
                            ),
                    )
                    .children(acc_cals.into_iter().map(|cal| {
                        let cid = cal.id.clone();
                        let cal_clone = cal.clone();
                        let cal_ctx = cal.clone();
                        let vis = cal.visible;
                        let col = parse_hex_color(&cal.color);
                        div()
                            .id(SharedString::from(format!("cal-toggle-{}", cal.id)))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(6.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.card_hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.db.set_calendar_visible(&cid, !vis);
                                this.reload_from_db();
                                cx.notify();
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.open_context_menu(
                                        ev.position,
                                        ContextMenuTarget::Calendar(cal_ctx.clone()),
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                div()
                                    .w(px(14.))
                                    .h(px(14.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(col)
                                    .bg(if vis { gpui::Hsla::from(col) } else { gpui::transparent_black() })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(vis, |el| {
                                        el.child(fluent_icon(
                                            glyph::CHECK,
                                            9.5,
                                            contrast_text_on(col),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(if vis {
                                        theme.text_primary
                                    } else {
                                        theme.text_muted
                                    })
                                    .truncate()
                                    .child(cal.name.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("cal-edit-{}", cal.id)))
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(theme.card_hover_bg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_calendar_modal(Some(cal_clone.clone()), cx);
                                    }))
                                    .child(fluent_icon(glyph::EDIT, 10.5, theme.text_muted)),
                            )
                    }))
            }));

        div()
            .w(px(258.))
            .h_full()
            .p(px(12.))
            .gap(px(10.))
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar_bg)
            .child(
                primary_button("btn-new-event", "+ 新建日程 (Ctrl+N)", theme)
                    .w_full()
                    .h(px(34.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let d = this.selected_date;
                        this.open_new_event_modal(d, None, Some(window), cx);
                    })),
            )
            .child(self.quick_add_input.clone())
            .child(mini_calendar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child("我的日历与 CalDAV"),
                    ),
            )
            .child(accounts_section)
            .child(
                secondary_button("btn-add-caldav", "+ 添加 CalDAV 账户", theme)
                    .w_full()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_account_modal(None, cx);
                    })),
            )
    }
}

impl Render for CalDavMasterApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Win11Theme::from_appearance(window.appearance(), self.settings.theme);
        self.sync_window_handles(window, theme);
        if self.last_theme_dark != Some(theme.is_dark) {
            self.last_theme_dark = Some(theme.is_dark);
            self.apply_theme_to_inputs(theme, cx);
        }

        let occurrences = self.filtered_occurrences(cx);

        let main_content = match self.view_mode {
            CalendarViewMode::Month => render_month_view(
                self.anchor_date,
                self.selected_date,
                self.settings.first_day_of_week,
                &occurrences,
                theme,
                cx,
                |this, date, cx| {
                    this.selected_date = date;
                    cx.notify();
                },
                |this, date, cx| {
                    this.selected_date = date;
                    this.open_new_event_modal(date, None, None, cx);
                },
                |this, ev, cx| {
                    this.open_edit_event_modal(ev, None, cx);
                },
                |this, date, hour, pos, cx| {
                    this.selected_date = date;
                    this.open_context_menu(pos, ContextMenuTarget::DateSlot { date, hour }, cx);
                },
                |this, ev, pos, cx| {
                    this.open_context_menu(pos, ContextMenuTarget::Event(ev), cx);
                },
            ),
            CalendarViewMode::Week => render_week_view(
                self.anchor_date,
                self.settings.first_day_of_week,
                &occurrences,
                &self.week_scroll,
                theme,
                cx,
                |this, date, hour, cx| {
                    this.selected_date = date;
                    this.open_new_event_modal(date, Some(hour), None, cx);
                },
                |this, ev, cx| {
                    this.open_edit_event_modal(ev, None, cx);
                },
                |this, date, hour, pos, cx| {
                    this.selected_date = date;
                    this.open_context_menu(pos, ContextMenuTarget::DateSlot { date, hour }, cx);
                },
                |this, ev, pos, cx| {
                    this.open_context_menu(pos, ContextMenuTarget::Event(ev), cx);
                },
            ),
            CalendarViewMode::Day => render_day_and_agenda_view(
                self.selected_date,
                &occurrences,
                &self.day_scroll,
                theme,
                cx,
                |this, date, hour, cx| {
                    this.open_new_event_modal(date, Some(hour), None, cx);
                },
                |this, ev, cx| {
                    this.open_edit_event_modal(ev, None, cx);
                },
                |this, date, hour, pos, cx| {
                    this.open_context_menu(pos, ContextMenuTarget::DateSlot { date, hour }, cx);
                },
                |this, ev, pos, cx| {
                    this.open_context_menu(pos, ContextMenuTarget::Event(ev), cx);
                },
            ),
        };

        let error_banner = match &self.sync_state {
            SyncState::Error(err) => Some(err.clone()),
            _ => None,
        };

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme.window_bg)
            .text_color(theme.text_primary)
            .font_family("Microsoft YaHei UI")
            .on_action(cx.listener(|this, _: &QuickNewEvent, window, cx| {
                let d = this.selected_date;
                this.open_new_event_modal(d, None, Some(window), cx);
            }))
            .on_action(cx.listener(|this, _: &QuickSync, _, cx| {
                this.trigger_sync(cx);
            }))
            .on_action(cx.listener(|this, _: &QuickSearch, window, cx| {
                window.focus(&this.search_input.focus_handle(cx));
            }))
            .on_action(cx.listener(|this, _: &JumpToday, _, cx| {
                this.jump_today(cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, _, cx| {
                if this.context_menu.is_some() {
                    this.context_menu = None;
                } else if this.active_modal.is_some() {
                    this.active_modal = None;
                } else {
                    this.search_input.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.notify();
            }))
            .child(self.render_titlebar(theme, window, cx))
            .when_some(error_banner, |el, err| {
                el.child(
                    div()
                        .px(px(14.))
                        .py(px(6.))
                        .bg(theme.danger_soft)
                        .border_b_1()
                        .border_color(theme.danger)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.danger)
                                .child(format!("CalDAV 同步提示: {err}")),
                        )
                        .child(
                            div()
                                .id("dismiss-sync-err")
                                .text_size(px(11.))
                                .text_color(theme.danger)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.sync_state = SyncState::Idle;
                                    cx.notify();
                                }))
                                .child("关闭"),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .track_focus(&self.focus_handle)
                    .child(self.render_sidebar(theme, cx))
                    .child(div().flex_1().h_full().overflow_hidden().child(main_content)),
            )
            .when_some(self.banner_message.as_ref(), |el, (_, msg)| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(16.))
                        .right(px(16.))
                        .px(px(14.))
                        .py(px(9.))
                        .rounded(px(8.))
                        .bg(theme.elevated_bg)
                        .border_1()
                        .border_color(theme.accent)
                        .shadow_lg()
                        .text_size(px(12.))
                        .text_color(theme.text_primary)
                        .child(msg.clone()),
                )
            });

        if let Some(ref modal) = self.active_modal {
            match modal {
                ActiveModal::Event(ev_state) => {
                    root = root.child(render_event_modal(
                        ev_state,
                        &self.calendars,
                        theme,
                        cx,
                        |this, cx| {
                            this.active_modal = None;
                            cx.notify();
                        },
                        |this, cx| this.save_event_modal(cx),
                        |this, cx| this.delete_event_modal(cx),
                        |this, cx| {
                            if let Some(ActiveModal::Event(ref mut m)) = this.active_modal {
                                m.all_day = !m.all_day;
                                cx.notify();
                            }
                        },
                        |this, cid, cx| {
                            if let Some(ActiveModal::Event(ref mut m)) = this.active_modal {
                                m.calendar_id = cid;
                                cx.notify();
                            }
                        },
                        |this, rem, cx| {
                            if let Some(ActiveModal::Event(ref mut m)) = this.active_modal {
                                m.reminder_minutes = rem;
                                cx.notify();
                            }
                        },
                        |this, rr, cx| {
                            if let Some(ActiveModal::Event(ref mut m)) = this.active_modal {
                                m.rrule_preset = rr;
                                cx.notify();
                            }
                        },
                        |this, act, cx| this.handle_event_quick_action(act, cx),
                    ));
                }
                ActiveModal::Account(acc_state) => {
                    root = root.child(render_account_modal(
                        acc_state,
                        theme,
                        cx,
                        |this, cx| {
                            this.active_modal = None;
                            cx.notify();
                        },
                        |this, name, url, cx| {
                            if let Some(ActiveModal::Account(ref m)) = this.active_modal {
                                m.name_input.update(cx, |i, cx| i.set_text(name, cx));
                                m.server_url_input.update(cx, |i, cx| i.set_text(url, cx));
                                cx.notify();
                            }
                        },
                        |this, cx| this.test_account_connection(cx),
                        |this, cx| this.save_account_modal(cx),
                    ));
                }
                ActiveModal::Calendar(cal_state) => {
                    let cal_id_opt = cal_state.editing_calendar_id.clone();
                    root = root.child(render_calendar_modal(
                        cal_state,
                        theme,
                        cx,
                        |this, cx| {
                            this.active_modal = None;
                            cx.notify();
                        },
                        |this, hex, cx| {
                            if let Some(ActiveModal::Calendar(ref mut m)) = this.active_modal {
                                m.color = hex;
                                cx.notify();
                            }
                        },
                        |this, cx| this.save_calendar_modal(cx),
                        move |this, cx| {
                            this.export_ics_to_disk(cal_id_opt.clone(), cx);
                        },
                        |this, cx| {
                            if let Some(ActiveModal::Calendar(ref m)) = this.active_modal {
                                if let Some(ref cid) = m.editing_calendar_id {
                                    let _ = this.db.delete_local_calendar(cid);
                                }
                            }
                            this.active_modal = None;
                            this.reload_from_db();
                            this.show_banner("✓ 已删除本地日历", cx);
                            cx.notify();
                        },
                    ));
                }
                ActiveModal::Settings => {
                    root = root.child(render_settings_modal(
                        &self.settings,
                        theme,
                        self.test_toast_status.as_ref(),
                        cx,
                        |this, cx| {
                            this.active_modal = None;
                            cx.notify();
                        },
                        |this, next, cx| {
                            let _ = this.db.save_settings(&next);
                            this.settings = next;
                            win11::set_tray_flags(
                                this.settings.minimize_to_tray,
                                this.settings.launch_at_startup,
                            );
                            this.refresh_tray_tooltip();
                            this.last_theme_dark = None;
                            cx.notify();
                        },
                        |this, enabled, cx| match win11::set_run_at_startup(enabled) {
                            Ok(()) => {
                                this.settings.launch_at_startup = enabled;
                                let _ = this.db.save_settings(&this.settings);
                                win11::set_tray_flags(
                                    this.settings.minimize_to_tray,
                                    this.settings.launch_at_startup,
                                );
                                this.refresh_tray_tooltip();
                                this.test_toast_status = Some(if enabled {
                                    "✓ 已开启 Windows 11 开机自启动（静默驻留托盘）。".into()
                                } else {
                                    "✓ 已关闭开机自启动。".into()
                                });
                                cx.notify();
                            }
                            Err(e) => {
                                this.test_toast_status = Some(format!("✕ 设置自启动失败: {e}"));
                                cx.notify();
                            }
                        },
                        |this, cx| {
                            match win11::send_toast_notification(
                                "CalDavMaster 日程提醒测试",
                                "如果您看到这条通知，说明 Windows 11 桌面提醒已就绪！",
                            ) {
                                Ok(()) => {
                                    this.test_toast_status =
                                        Some("✓ 已发送 Windows 11 通知，请查看右下角通知中心。".into());
                                }
                                Err(e) => {
                                    this.test_toast_status =
                                        Some(format!("✕ 发送失败: {e}"));
                                }
                            }
                            cx.notify();
                        },
                        |this, cx| {
                            this.active_modal = None;
                            this.import_ics_from_disk(cx);
                        },
                        |this, cx| {
                            this.export_ics_to_disk(None, cx);
                        },
                        |this, cx| {
                            this.active_modal = None;
                            win11::hide_main_window();
                            cx.notify();
                        },
                    ));
                }
            }
        }

        if let Some(ref ctx_menu) = self.context_menu {
            root = root.child(render_context_menu(
                ctx_menu,
                window,
                theme,
                cx,
                |this, cx| {
                    this.context_menu = None;
                    cx.notify();
                },
                |this, action, cx| this.handle_context_menu_action(action, cx),
            ));
        }

        root
    }
}
