use chrono::{DateTime, Duration, Local, Utc};

use crate::db::Database;
use crate::ics::expand_occurrences;
use crate::models::EventOccurrence;

#[derive(Debug, Clone)]
pub struct DueReminder {
    pub event_id: String,
    pub title: String,
    pub body: String,
    pub occurrence_start_utc: DateTime<Utc>,
    pub reminder_minutes: i32,
}

/// Scans all events in `db` and returns reminders that should fire at `now_utc`
/// (and have not yet been marked fired in `fired_reminders`).
pub fn collect_due_reminders(db: &Database, now_utc: DateTime<Utc>) -> Vec<DueReminder> {
    let Ok(settings) = db.load_settings() else {
        return Vec::new();
    };
    if !settings.notifications_enabled {
        return Vec::new();
    }

    let Ok(events) = db.list_events(false) else {
        return Vec::new();
    };
    let Ok(mut calendars) = db.list_calendars() else {
        return Vec::new();
    };
    // Reminders should fire even if a calendar is temporarily toggled hidden in the UI
    for cal in &mut calendars {
        cal.visible = true;
    }

    let now_local = now_utc.with_timezone(&Local);
    let range_start = now_local - Duration::hours(1);
    let range_end = now_local + Duration::days(2);

    let occurrences = expand_occurrences(&events, &calendars, range_start, range_end);
    let mut due = Vec::new();

    for occ in occurrences {
        let Some(rem_mins) = occ.event.reminder_minutes else {
            continue;
        };
        if rem_mins < 0 {
            continue;
        }
        let occ_start_utc = occ.occurrence_start.with_timezone(&Utc);
        let trigger_utc = occ_start_utc - Duration::minutes(rem_mins as i64);
        // Fire if we have reached trigger time and the event hasn't already been long past (> 15 mins after start)
        let grace_end_utc = occ_start_utc + Duration::minutes(15);

        if now_utc >= trigger_utc && now_utc <= grace_end_utc {
            if let Ok(false) = db.is_reminder_fired(&occ.event.id, occ_start_utc, rem_mins) {
                let body = format_reminder_body(&occ, rem_mins);
                due.push(DueReminder {
                    event_id: occ.event.id.clone(),
                    title: occ.event.title.clone(),
                    body,
                    occurrence_start_utc: occ_start_utc,
                    reminder_minutes: rem_mins,
                });
            }
        }
    }

    due
}

fn format_reminder_body(occ: &EventOccurrence, rem_mins: i32) -> String {
    let time_str = if occ.event.all_day {
        occ.occurrence_start.format("%m月%d日 全天").to_string()
    } else {
        format!(
            "{} - {}",
            occ.occurrence_start.format("%H:%M"),
            occ.occurrence_end.format("%H:%M")
        )
    };
    let lead_str = match rem_mins {
        0 => "日程即将开始".to_string(),
        m if m < 60 => format!("{m} 分钟后开始"),
        60 => "1 小时后开始".to_string(),
        m if m % 1440 == 0 => format!("{} 天后开始", m / 1440),
        m if m % 60 == 0 => format!("{} 小时后开始", m / 60),
        m => format!("{m} 分钟后开始"),
    };

    if occ.event.location.trim().is_empty() {
        format!("{lead_str} · {time_str} ({})", occ.calendar_name)
    } else {
        format!(
            "{lead_str} · {time_str} · 📍 {}",
            occ.event.location.trim()
        )
    }
}

pub fn process_due_reminders(db: &Database) -> usize {
    let now = Utc::now();
    let due = collect_due_reminders(db, now);
    let mut fired = 0usize;
    for item in due {
        if crate::win11::send_toast_notification(&item.title, &item.body).is_ok() {
            let _ = db.mark_reminder_fired(
                &item.event_id,
                item.occurrence_start_utc,
                item.reminder_minutes,
            );
            fired += 1;
        }
    }
    fired
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ScheduleEvent, SyncStatus};

    #[test]
    fn collects_and_deduplicates_due_reminder() {
        let db = Database::open_in_memory().unwrap();
        let now = Utc::now();
        let start = now + Duration::minutes(10);
        let ev = ScheduleEvent {
            id: "ev-rem-1".into(),
            calendar_id: "local-default".into(),
            uid: "uid-rem-1".into(),
            remote_href: None,
            etag: None,
            title: "项目评审会".into(),
            description: "".into(),
            location: "3楼会议室".into(),
            start_utc: start,
            end_utc: start + Duration::hours(1),
            all_day: false,
            rrule: None,
            exdates: vec![],
            reminder_minutes: Some(15),
            raw_ics: None,
            sync_status: SyncStatus::Synced,
            updated_at: now,
        };
        db.upsert_event(&ev).unwrap();

        let due = collect_due_reminders(&db, now);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].title, "项目评审会");
        assert!(due[0].body.contains("3楼会议室"));

        db.mark_reminder_fired(&due[0].event_id, due[0].occurrence_start_utc, 15)
            .unwrap();
        let due_again = collect_due_reminders(&db, now);
        assert!(due_again.is_empty());
    }
}
