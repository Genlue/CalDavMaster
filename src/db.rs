use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone, Utc};
use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, params};

use crate::models::{
    Account, AppSettings, Calendar, DeletedTombstone, ScheduleEvent, SyncStatus, ThemeMode,
};

#[derive(Clone)]
pub struct Database {
    conn: Arc<Mutex<Connection>>,
}

impl Database {
    pub fn open_default() -> Result<Self> {
        let proj = ProjectDirs::from("com", "CalDavMaster", "CalDavMaster")
            .context("unable to resolve application data directory")?;
        let data_dir = proj.data_local_dir();
        std::fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join("caldav_master.db");
        Self::open_path(&db_path)
    }

    pub fn open_path(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.init_schema()?;
        db.ensure_default_local_account()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.init_schema()?;
        db.ensure_default_local_account()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;

            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                server_url TEXT NOT NULL,
                username TEXT NOT NULL,
                password TEXT NOT NULL,
                principal_url TEXT,
                calendar_home_url TEXT,
                is_local INTEGER NOT NULL DEFAULT 0,
                last_sync_at TEXT,
                last_error TEXT
            );

            CREATE TABLE IF NOT EXISTS calendars (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                remote_url TEXT NOT NULL,
                color TEXT NOT NULL,
                ctag TEXT,
                sync_token TEXT,
                visible INTEGER NOT NULL DEFAULT 1,
                read_only INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS events (
                id TEXT PRIMARY KEY,
                calendar_id TEXT NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
                uid TEXT NOT NULL,
                remote_href TEXT,
                etag TEXT,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                location TEXT NOT NULL DEFAULT '',
                start_utc TEXT NOT NULL,
                end_utc TEXT NOT NULL,
                all_day INTEGER NOT NULL DEFAULT 0,
                rrule TEXT,
                exdates_json TEXT NOT NULL DEFAULT '[]',
                reminder_minutes INTEGER,
                raw_ics TEXT,
                sync_status TEXT NOT NULL DEFAULT 'synced',
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_events_calendar ON events(calendar_id);
            CREATE INDEX IF NOT EXISTS idx_events_uid ON events(uid);

            CREATE TABLE IF NOT EXISTS deleted_tombstones (
                id TEXT PRIMARY KEY,
                calendar_id TEXT NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
                uid TEXT NOT NULL,
                remote_href TEXT,
                etag TEXT,
                deleted_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_tombstones_calendar ON deleted_tombstones(calendar_id);

            CREATE TABLE IF NOT EXISTS fired_reminders (
                event_id TEXT NOT NULL,
                occurrence_start TEXT NOT NULL,
                reminder_minutes INTEGER NOT NULL,
                fired_at TEXT NOT NULL,
                PRIMARY KEY (event_id, occurrence_start, reminder_minutes)
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            "#,
        )?;
        Ok(())
    }

    fn ensure_default_local_account(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))?;
        if count == 0 {
            conn.execute(
                "INSERT INTO accounts (id, name, server_url, username, password, is_local) VALUES (?1, ?2, '', '', '', 1)",
                params!["local", "本地日历"],
            )?;
            conn.execute(
                "INSERT INTO calendars (id, account_id, name, remote_url, color, visible, read_only) VALUES (?1, ?2, ?3, '', ?4, 1, 0)",
                params!["local-default", "local", "我的日程", "#0067C0"],
            )?;

            // Seed one friendly welcome event on today's date
            let now_local = Local::now();
            let start_local = now_local
                .date_naive()
                .and_hms_opt(10, 0, 0)
                .unwrap();
            let start_utc = Local
                .from_local_datetime(&start_local)
                .single()
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);
            let end_utc = start_utc + chrono::Duration::hours(1);
            let uid = uuid::Uuid::new_v4().to_string();
            let now_str = Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO events (id, calendar_id, uid, title, description, location, start_utc, end_utc, all_day, reminder_minutes, sync_status, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 15, 'synced', ?9)",
                params![
                    uuid::Uuid::new_v4().to_string(),
                    "local-default",
                    uid,
                    "欢迎使用 CalDavMaster",
                    "点击左侧「添加账户」即可连接 Nextcloud / iCloud / Radicale 等 CalDAV 日历，并开启 Windows 11 桌面提醒。",
                    "Windows 11",
                    start_utc.to_rfc3339(),
                    end_utc.to_rfc3339(),
                    now_str
                ],
            )?;
        }
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, server_url, username, password, principal_url, calendar_home_url, is_local, last_sync_at, last_error
             FROM accounts ORDER BY is_local DESC, name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let last_sync_str: Option<String> = row.get(8)?;
            let last_sync_at = last_sync_str
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            Ok(Account {
                id: row.get(0)?,
                name: row.get(1)?,
                server_url: row.get(2)?,
                username: row.get(3)?,
                password: row.get(4)?,
                principal_url: row.get(5)?,
                calendar_home_url: row.get(6)?,
                is_local: row.get::<_, i64>(7)? != 0,
                last_sync_at,
                last_error: row.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_account(&self, account: &Account) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO accounts (id, name, server_url, username, password, principal_url, calendar_home_url, is_local, last_sync_at, last_error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               server_url = excluded.server_url,
               username = excluded.username,
               password = excluded.password,
               principal_url = excluded.principal_url,
               calendar_home_url = excluded.calendar_home_url,
               last_sync_at = excluded.last_sync_at,
               last_error = excluded.last_error",
            params![
                account.id,
                account.name,
                account.server_url,
                account.username,
                account.password,
                account.principal_url,
                account.calendar_home_url,
                if account.is_local { 1 } else { 0 },
                account.last_sync_at.map(|d| d.to_rfc3339()),
                account.last_error,
            ],
        )?;
        Ok(())
    }

    pub fn delete_account(&self, account_id: &str) -> Result<()> {
        if account_id == "local" {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
        Ok(())
    }

    pub fn list_calendars(&self) -> Result<Vec<Calendar>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, account_id, name, remote_url, color, ctag, sync_token, visible, read_only
             FROM calendars ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Calendar {
                id: row.get(0)?,
                account_id: row.get(1)?,
                name: row.get(2)?,
                remote_url: row.get(3)?,
                color: row.get(4)?,
                ctag: row.get(5)?,
                sync_token: row.get(6)?,
                visible: row.get::<_, i64>(7)? != 0,
                read_only: row.get::<_, i64>(8)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_calendars_for_account(&self, account_id: &str) -> Result<Vec<Calendar>> {
        Ok(self
            .list_calendars()?
            .into_iter()
            .filter(|c| c.account_id == account_id)
            .collect())
    }

    pub fn upsert_calendar(&self, cal: &Calendar) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO calendars (id, account_id, name, remote_url, color, ctag, sync_token, visible, read_only)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               remote_url = excluded.remote_url,
               color = excluded.color,
               ctag = excluded.ctag,
               sync_token = excluded.sync_token,
               visible = excluded.visible,
               read_only = excluded.read_only",
            params![
                cal.id,
                cal.account_id,
                cal.name,
                cal.remote_url,
                cal.color,
                cal.ctag,
                cal.sync_token,
                if cal.visible { 1 } else { 0 },
                if cal.read_only { 1 } else { 0 },
            ],
        )?;
        Ok(())
    }

    pub fn set_calendar_visible(&self, calendar_id: &str, visible: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE calendars SET visible = ?1 WHERE id = ?2",
            params![if visible { 1 } else { 0 }, calendar_id],
        )?;
        Ok(())
    }

    pub fn update_calendar_meta(&self, calendar_id: &str, name: &str, color: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE calendars SET name = ?1, color = ?2 WHERE id = ?3",
            params![name, color, calendar_id],
        )?;
        Ok(())
    }

    pub fn delete_local_calendar(&self, calendar_id: &str) -> Result<()> {
        if calendar_id == "local-default" {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM calendars WHERE id = ?1 AND account_id = 'local'",
            params![calendar_id],
        )?;
        Ok(())
    }

    pub fn list_events(&self, include_pending_delete: bool) -> Result<Vec<ScheduleEvent>> {
        let conn = self.conn.lock().unwrap();
        let sql = if include_pending_delete {
            "SELECT id, calendar_id, uid, remote_href, etag, title, description, location, start_utc, end_utc, all_day, rrule, exdates_json, reminder_minutes, raw_ics, sync_status, updated_at FROM events"
        } else {
            "SELECT id, calendar_id, uid, remote_href, etag, title, description, location, start_utc, end_utc, all_day, rrule, exdates_json, reminder_minutes, raw_ics, sync_status, updated_at FROM events WHERE sync_status != 'pending_delete'"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], Self::row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn list_events_for_calendar(&self, calendar_id: &str, include_pending_delete: bool) -> Result<Vec<ScheduleEvent>> {
        let conn = self.conn.lock().unwrap();
        let sql = if include_pending_delete {
            "SELECT id, calendar_id, uid, remote_href, etag, title, description, location, start_utc, end_utc, all_day, rrule, exdates_json, reminder_minutes, raw_ics, sync_status, updated_at FROM events WHERE calendar_id = ?1"
        } else {
            "SELECT id, calendar_id, uid, remote_href, etag, title, description, location, start_utc, end_utc, all_day, rrule, exdates_json, reminder_minutes, raw_ics, sync_status, updated_at FROM events WHERE calendar_id = ?1 AND sync_status != 'pending_delete'"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![calendar_id], Self::row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleEvent> {
        let start_str: String = row.get(8)?;
        let end_str: String = row.get(9)?;
        let exdates_json: String = row.get(12)?;
        let sync_str: String = row.get(15)?;
        let updated_str: String = row.get(16)?;

        let start_utc = DateTime::parse_from_rfc3339(&start_str)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let end_utc = DateTime::parse_from_rfc3339(&end_str)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or(start_utc);
        let updated_at = DateTime::parse_from_rfc3339(&updated_str)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let exdates: Vec<DateTime<Utc>> = serde_json::from_str(&exdates_json).unwrap_or_default();

        Ok(ScheduleEvent {
            id: row.get(0)?,
            calendar_id: row.get(1)?,
            uid: row.get(2)?,
            remote_href: row.get(3)?,
            etag: row.get(4)?,
            title: row.get(5)?,
            description: row.get(6)?,
            location: row.get(7)?,
            start_utc,
            end_utc,
            all_day: row.get::<_, i64>(10)? != 0,
            rrule: row.get(11)?,
            exdates,
            reminder_minutes: row.get(13)?,
            raw_ics: row.get(14)?,
            sync_status: SyncStatus::from_str(&sync_str),
            updated_at,
        })
    }

    pub fn upsert_event(&self, ev: &ScheduleEvent) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let exdates_json = serde_json::to_string(&ev.exdates)?;
        conn.execute(
            "INSERT INTO events (id, calendar_id, uid, remote_href, etag, title, description, location, start_utc, end_utc, all_day, rrule, exdates_json, reminder_minutes, raw_ics, sync_status, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(id) DO UPDATE SET
               calendar_id = excluded.calendar_id,
               uid = excluded.uid,
               remote_href = excluded.remote_href,
               etag = excluded.etag,
               title = excluded.title,
               description = excluded.description,
               location = excluded.location,
               start_utc = excluded.start_utc,
               end_utc = excluded.end_utc,
               all_day = excluded.all_day,
               rrule = excluded.rrule,
               exdates_json = excluded.exdates_json,
               reminder_minutes = excluded.reminder_minutes,
               raw_ics = excluded.raw_ics,
               sync_status = excluded.sync_status,
               updated_at = excluded.updated_at",
            params![
                ev.id,
                ev.calendar_id,
                ev.uid,
                ev.remote_href,
                ev.etag,
                ev.title,
                ev.description,
                ev.location,
                ev.start_utc.to_rfc3339(),
                ev.end_utc.to_rfc3339(),
                if ev.all_day { 1 } else { 0 },
                ev.rrule,
                exdates_json,
                ev.reminder_minutes,
                ev.raw_ics,
                ev.sync_status.as_str(),
                ev.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_event_hard(&self, event_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM events WHERE id = ?1", params![event_id])?;
        Ok(())
    }

    pub fn mark_event_deleted(&self, event_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let row: Option<(String, String, Option<String>, Option<String>, String)> = conn
            .query_row(
                "SELECT e.calendar_id, e.uid, e.remote_href, e.etag, c.remote_url
                 FROM events e
                 JOIN calendars c ON e.calendar_id = c.id
                 WHERE e.id = ?1",
                params![event_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;

        if let Some((calendar_id, uid, remote_href, etag, cal_remote_url)) = row {
            if !cal_remote_url.is_empty() {
                conn.execute(
                    "INSERT INTO deleted_tombstones (id, calendar_id, uid, remote_href, etag, deleted_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(id) DO UPDATE SET
                       remote_href = excluded.remote_href,
                       etag = excluded.etag,
                       deleted_at = excluded.deleted_at",
                    params![
                        uuid::Uuid::new_v4().to_string(),
                        calendar_id,
                        uid,
                        remote_href,
                        etag,
                        Utc::now().to_rfc3339(),
                    ],
                )?;
            }
            conn.execute("DELETE FROM events WHERE id = ?1", params![event_id])?;
        }
        Ok(())
    }

    pub fn list_tombstones_for_calendar(&self, calendar_id: &str) -> Result<Vec<DeletedTombstone>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, calendar_id, uid, remote_href, etag, deleted_at
             FROM deleted_tombstones WHERE calendar_id = ?1",
        )?;
        let rows = stmt.query_map(params![calendar_id], |row| {
            let deleted_str: String = row.get(5)?;
            let deleted_at = DateTime::parse_from_rfc3339(&deleted_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            Ok(DeletedTombstone {
                id: row.get(0)?,
                calendar_id: row.get(1)?,
                uid: row.get(2)?,
                remote_href: row.get(3)?,
                etag: row.get(4)?,
                deleted_at,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_tombstone(&self, tombstone_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM deleted_tombstones WHERE id = ?1",
            params![tombstone_id],
        )?;
        Ok(())
    }

    pub fn is_reminder_fired(
        &self,
        event_id: &str,
        occurrence_start: DateTime<Utc>,
        reminder_minutes: i32,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM fired_reminders WHERE event_id = ?1 AND occurrence_start = ?2 AND reminder_minutes = ?3",
                params![event_id, occurrence_start.to_rfc3339(), reminder_minutes],
                |r| r.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    pub fn mark_reminder_fired(
        &self,
        event_id: &str,
        occurrence_start: DateTime<Utc>,
        reminder_minutes: i32,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO fired_reminders (event_id, occurrence_start, reminder_minutes, fired_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                event_id,
                occurrence_start.to_rfc3339(),
                reminder_minutes,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let conn = self.conn.lock().unwrap();
        let mut settings = AppSettings::default();
        let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (k, v) = row?;
            match k.as_str() {
                "theme" => settings.theme = ThemeMode::from_str(&v),
                "sync_interval_minutes" => {
                    if let Ok(n) = v.parse() {
                        settings.sync_interval_minutes = n;
                    }
                }
                "notifications_enabled" => {
                    settings.notifications_enabled = v == "true" || v == "1";
                }
                "minimize_to_tray" => {
                    settings.minimize_to_tray = v == "true" || v == "1";
                }
                "launch_at_startup" => {
                    settings.launch_at_startup = v == "true" || v == "1";
                }
                "default_reminder_minutes" => {
                    settings.default_reminder_minutes = if v == "none" {
                        None
                    } else {
                        v.parse().ok()
                    };
                }
                "first_day_of_week" => {
                    if let Ok(n) = v.parse() {
                        settings.first_day_of_week = n;
                    }
                }
                _ => {}
            }
        }
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &AppSettings) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let pairs = [
            ("theme", settings.theme.as_str().to_string()),
            (
                "sync_interval_minutes",
                settings.sync_interval_minutes.to_string(),
            ),
            (
                "notifications_enabled",
                settings.notifications_enabled.to_string(),
            ),
            ("minimize_to_tray", settings.minimize_to_tray.to_string()),
            ("launch_at_startup", settings.launch_at_startup.to_string()),
            (
                "default_reminder_minutes",
                settings
                    .default_reminder_minutes
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "none".to_string()),
            ),
            ("first_day_of_week", settings.first_day_of_week.to_string()),
        ];
        for (k, v) in pairs {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )?;
        }
        Ok(())
    }
}
