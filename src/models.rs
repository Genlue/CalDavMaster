use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStatus {
    Synced,
    PendingCreate,
    PendingUpdate,
    PendingDelete,
}

impl SyncStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SyncStatus::Synced => "synced",
            SyncStatus::PendingCreate => "pending_create",
            SyncStatus::PendingUpdate => "pending_update",
            SyncStatus::PendingDelete => "pending_delete",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "pending_create" => SyncStatus::PendingCreate,
            "pending_update" => SyncStatus::PendingUpdate,
            "pending_delete" => SyncStatus::PendingDelete,
            _ => SyncStatus::Synced,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub server_url: String,
    pub username: String,
    pub password: String,
    pub principal_url: Option<String>,
    pub calendar_home_url: Option<String>,
    pub is_local: bool,
    pub last_sync_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Calendar {
    pub id: String,
    pub account_id: String,
    pub name: String,
    pub remote_url: String,
    pub color: String,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
    pub visible: bool,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleEvent {
    pub id: String,
    pub calendar_id: String,
    pub uid: String,
    pub remote_href: Option<String>,
    pub etag: Option<String>,
    pub title: String,
    pub description: String,
    pub location: String,
    pub start_utc: DateTime<Utc>,
    pub end_utc: DateTime<Utc>,
    pub all_day: bool,
    pub rrule: Option<String>,
    pub exdates: Vec<DateTime<Utc>>,
    pub reminder_minutes: Option<i32>,
    pub raw_ics: Option<String>,
    pub sync_status: SyncStatus,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletedTombstone {
    pub id: String,
    pub calendar_id: String,
    pub uid: String,
    pub remote_href: Option<String>,
    pub etag: Option<String>,
    pub deleted_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct EventOccurrence {
    pub event: ScheduleEvent,
    pub calendar_color: String,
    pub calendar_name: String,
    pub occurrence_start: DateTime<Local>,
    pub occurrence_end: DateTime<Local>,
    pub is_recurring_instance: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub sync_interval_minutes: u32,
    pub notifications_enabled: bool,
    pub minimize_to_tray: bool,
    pub launch_at_startup: bool,
    pub default_reminder_minutes: Option<i32>,
    pub first_day_of_week: u8,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            sync_interval_minutes: 5,
            notifications_enabled: true,
            minimize_to_tray: true,
            launch_at_startup: false,
            default_reminder_minutes: Some(15),
            first_day_of_week: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalendarViewMode {
    Month,
    Week,
    Day,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncState {
    Idle,
    Syncing,
    Success(DateTime<Local>),
    Error(String),
}
