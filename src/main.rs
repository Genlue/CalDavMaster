#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use gpui::{
    App, Application, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, prelude::*, px, size,
};

use caldav_master::app::{CalDavMasterApp, bind_app_keys};
use caldav_master::db::Database;
use caldav_master::win11;

fn main() {
    win11::ensure_win11_app_identity();

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    if win11::try_activate_existing_instance(start_minimized) {
        return;
    }

    let db = Database::open_default().expect("failed to initialize local SQLite database");
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("failed to initialize Tokio runtime"),
    );

    Application::new().run(move |cx: &mut App| {
        bind_app_keys(cx);

        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        let db_clone = db.clone();
        let rt_clone = runtime.clone();

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("CalDavMaster".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                show: !start_minimized,
                window_background: WindowBackgroundAppearance::Opaque,
                window_min_size: Some(size(px(940.0), px(620.0))),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| CalDavMasterApp::new(db_clone, rt_clone, window, cx))
            },
        )
        .expect("failed to open main window");

        if !start_minimized {
            cx.activate(true);
        }
    });
}
