use std::str::FromStr;

use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use icalendar::{
    Alarm, Calendar, CalendarComponent, CalendarDateTime, Component, DatePerhapsTime, Event,
    EventLike, Property, ValueType,
};
use rrule::RRuleSet;

use crate::models::{Calendar as AppCalendar, EventOccurrence, ScheduleEvent, SyncStatus};

/// Parses a `VCALENDAR` string into zero or more `ScheduleEvent` records.
pub fn parse_ics_events(
    ics_text: &str,
    calendar_id: &str,
    remote_href: Option<String>,
    etag: Option<String>,
) -> Result<Vec<ScheduleEvent>> {
    let cal: Calendar = ics_text
        .parse()
        .map_err(|e: String| anyhow::anyhow!("ICS parse error: {e}"))?;

    let mut events = Vec::new();
    for component in &cal.components {
        if let CalendarComponent::Event(ev) = component {
            if let Some(parsed) = convert_ical_event(
                ev,
                calendar_id,
                remote_href.clone(),
                etag.clone(),
                Some(ics_text.to_string()),
            ) {
                events.push(parsed);
            }
        }
    }
    Ok(events)
}

fn convert_ical_event(
    ev: &Event,
    calendar_id: &str,
    remote_href: Option<String>,
    etag: Option<String>,
    raw_ics: Option<String>,
) -> Option<ScheduleEvent> {
    let uid = ev
        .get_uid()
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let title = ev.get_summary().unwrap_or("(无标题日程)").to_string();
    let description = ev.get_description().unwrap_or("").to_string();
    let location = ev.get_location().unwrap_or("").to_string();

    let start_prop = ev.get_start()?;
    let (start_utc, all_day) = date_perhaps_time_to_utc(&start_prop, false);

    let end_utc = if let Some(end_prop) = ev.get_end() {
        let (end_dt, _) = date_perhaps_time_to_utc(&end_prop, all_day);
        if end_dt <= start_utc && all_day {
            start_utc + Duration::days(1)
        } else if end_dt < start_utc {
            start_utc + Duration::hours(1)
        } else {
            end_dt
        }
    } else if let Some(dur_str) = ev.property_value("DURATION") {
        let dur = parse_iso_duration(dur_str).unwrap_or_else(|| {
            if all_day {
                Duration::days(1)
            } else {
                Duration::hours(1)
            }
        });
        start_utc + dur
    } else if all_day {
        start_utc + Duration::days(1)
    } else {
        start_utc + Duration::hours(1)
    };

    let rrule = ev.property_value("RRULE").map(str::to_string);
    let exdates = parse_exdates(ev);
    let reminder_minutes = extract_reminder_minutes(ev);

    Some(ScheduleEvent {
        id: format!("{calendar_id}::{uid}"),
        calendar_id: calendar_id.to_string(),
        uid,
        remote_href,
        etag,
        title,
        description,
        location,
        start_utc,
        end_utc,
        all_day,
        rrule,
        exdates,
        reminder_minutes,
        raw_ics,
        sync_status: SyncStatus::Synced,
        updated_at: Utc::now(),
    })
}

fn resolve_tzid(tzid: &str) -> Option<Tz> {
    if let Ok(tz) = Tz::from_str(tzid) {
        return Some(tz);
    }
    let mapped = match tzid {
        "China Standard Time" => "Asia/Shanghai",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "Taipei Standard Time" => "Asia/Taipei",
        "Singapore Standard Time" => "Asia/Singapore",
        "Pacific Standard Time" => "America/Los_Angeles",
        "Eastern Standard Time" => "America/New_York",
        "GMT Standard Time" => "Europe/London",
        "W. Europe Standard Time" => "Europe/Berlin",
        "UTC" | "Coordinated Universal Time" => "UTC",
        _ => return None,
    };
    Tz::from_str(mapped).ok()
}

fn date_perhaps_time_to_utc(dpt: &DatePerhapsTime, _hint_all_day: bool) -> (DateTime<Utc>, bool) {
    match dpt {
        DatePerhapsTime::Date(naive_date) => {
            let naive_dt = naive_date.and_hms_opt(0, 0, 0).unwrap();
            let dt = Local
                .from_local_datetime(&naive_dt)
                .single()
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|| Utc.from_utc_datetime(&naive_dt));
            (dt, true)
        }
        DatePerhapsTime::DateTime(cdt) => {
            let dt = match cdt {
                CalendarDateTime::Utc(u) => *u,
                CalendarDateTime::Floating(naive) => Local
                    .from_local_datetime(naive)
                    .single()
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|| Utc.from_utc_datetime(naive)),
                CalendarDateTime::WithTimezone { date_time, tzid } => {
                    if let Some(tz) = resolve_tzid(tzid) {
                        tz.from_local_datetime(date_time)
                            .single()
                            .or_else(|| tz.from_local_datetime(date_time).earliest())
                            .map(|d| d.with_timezone(&Utc))
                            .unwrap_or_else(|| Utc.from_utc_datetime(date_time))
                    } else {
                        Local
                            .from_local_datetime(date_time)
                            .single()
                            .map(|d| d.with_timezone(&Utc))
                            .unwrap_or_else(|| Utc.from_utc_datetime(date_time))
                    }
                }
            };
            (dt, false)
        }
    }
}

fn parse_exdates(ev: &Event) -> Vec<DateTime<Utc>> {
    let mut out = Vec::new();
    let mut props: Vec<&Property> = Vec::new();
    if let Some(p) = ev.properties().get("EXDATE") {
        props.push(p);
    }
    if let Some(list) = ev.multi_properties().get("EXDATE") {
        props.extend(list.iter());
    }
    for prop in props {
        let tzid = prop.params().get("TZID").map(|p| p.value().to_string());
        for part in prop.value().split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Ok(dt) = DateTime::parse_from_str(part, "%Y%m%dT%H%M%SZ") {
                out.push(dt.with_timezone(&Utc));
            } else if let Ok(naive) = NaiveDateTime::parse_from_str(part, "%Y%m%dT%H%M%S") {
                if let Some(ref tz_name) = tzid {
                    if let Some(tz) = resolve_tzid(tz_name) {
                        if let Some(local_dt) = tz.from_local_datetime(&naive).single() {
                            out.push(local_dt.with_timezone(&Utc));
                            continue;
                        }
                    }
                }
                if let Some(local_dt) = Local.from_local_datetime(&naive).single() {
                    out.push(local_dt.with_timezone(&Utc));
                }
            } else if let Ok(date) = NaiveDate::parse_from_str(part, "%Y%m%d") {
                let naive = date.and_hms_opt(0, 0, 0).unwrap();
                if let Some(local_dt) = Local.from_local_datetime(&naive).single() {
                    out.push(local_dt.with_timezone(&Utc));
                }
            }
        }
    }
    out
}

fn extract_reminder_minutes(ev: &Event) -> Option<i32> {
    for comp in ev.components() {
        if comp.component_kind() == "VALARM" {
            if let Some(trigger) = comp.property_value("TRIGGER") {
                if let Some(mins) = parse_trigger_minutes(trigger) {
                    return Some(mins);
                }
            }
        }
    }
    None
}

/// Parses an RFC 5545 TRIGGER value such as `-PT15M`, `-PT1H`, `-P1D`, `PT0S` into minutes before start.
pub fn parse_trigger_minutes(trigger: &str) -> Option<i32> {
    let trimmed = trigger.trim();
    if trimmed == "PT0S" || trimmed == "P0D" || trimmed == "-PT0S" || trimmed == "PT0M" {
        return Some(0);
    }
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let dur = parse_iso_duration(unsigned)?;
    let mins = dur.num_minutes();
    if mins >= 0 {
        Some(mins as i32)
    } else {
        None
    }
}

fn parse_iso_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let rest = s.strip_prefix('P')?;
    let (date_part, time_part) = match rest.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (rest, None),
    };

    let mut total_secs: i64 = 0;
    let mut num_buf = String::new();
    for ch in date_part.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else {
            let val: i64 = num_buf.parse().ok()?;
            num_buf.clear();
            match ch {
                'W' => total_secs += val * 7 * 86400,
                'D' => total_secs += val * 86400,
                _ => return None,
            }
        }
    }
    if let Some(t) = time_part {
        for ch in t.chars() {
            if ch.is_ascii_digit() {
                num_buf.push(ch);
            } else {
                let val: i64 = num_buf.parse().ok()?;
                num_buf.clear();
                match ch {
                    'H' => total_secs += val * 3600,
                    'M' => total_secs += val * 60,
                    'S' => total_secs += val,
                    _ => return None,
                }
            }
        }
    }
    Some(Duration::seconds(total_secs))
}

/// Serializes a `ScheduleEvent` into a complete RFC 5545 `VCALENDAR` string.
pub fn event_to_ics(ev: &ScheduleEvent) -> String {
    let mut ical_ev = Event::new();
    ical_ev.uid(&ev.uid);
    ical_ev.summary(&ev.title);
    if !ev.description.is_empty() {
        ical_ev.description(&ev.description);
    }
    if !ev.location.is_empty() {
        ical_ev.location(&ev.location);
    }

    if ev.all_day {
        let start_date = ev.start_utc.with_timezone(&Local).date_naive();
        let mut end_date = ev.end_utc.with_timezone(&Local).date_naive();
        if end_date <= start_date {
            end_date = start_date + Duration::days(1);
        }
        ical_ev.append_property(
            Property::new("DTSTART", start_date.format("%Y%m%d").to_string())
                .append_parameter(ValueType::Date)
                .done(),
        );
        ical_ev.append_property(
            Property::new("DTEND", end_date.format("%Y%m%d").to_string())
                .append_parameter(ValueType::Date)
                .done(),
        );
    } else {
        ical_ev.starts(ev.start_utc);
        ical_ev.ends(ev.end_utc);
    }

    if let Some(ref rrule) = ev.rrule {
        let trimmed = rrule.trim().trim_start_matches("RRULE:");
        if !trimmed.is_empty() {
            ical_ev.add_property("RRULE", trimmed);
        }
    }

    if let Some(mins) = ev.reminder_minutes {
        let trigger_dur = -Duration::minutes(mins as i64);
        let alarm = Alarm::display(&ev.title, trigger_dur).done();
        ical_ev.alarm(alarm);
    }

    let mut cal = Calendar::new();
    cal.name("CalDavMaster");
    cal.push(ical_ev.done());
    cal.to_string()
}

/// Exports multiple events into a single RFC 5545 `VCALENDAR` backup string.
pub fn export_events_to_ics(events: &[ScheduleEvent], calendar_name: &str) -> String {
    let mut cal = Calendar::new();
    cal.name(calendar_name);
    for ev in events {
        let mut ical_ev = Event::new();
        ical_ev.uid(&ev.uid);
        ical_ev.summary(&ev.title);
        if !ev.description.is_empty() {
            ical_ev.description(&ev.description);
        }
        if !ev.location.is_empty() {
            ical_ev.location(&ev.location);
        }
        if ev.all_day {
            let start_date = ev.start_utc.with_timezone(&Local).date_naive();
            let mut end_date = ev.end_utc.with_timezone(&Local).date_naive();
            if end_date <= start_date {
                end_date = start_date + Duration::days(1);
            }
            ical_ev.append_property(
                Property::new("DTSTART", start_date.format("%Y%m%d").to_string())
                    .append_parameter(ValueType::Date)
                    .done(),
            );
            ical_ev.append_property(
                Property::new("DTEND", end_date.format("%Y%m%d").to_string())
                    .append_parameter(ValueType::Date)
                    .done(),
            );
        } else {
            ical_ev.starts(ev.start_utc);
            ical_ev.ends(ev.end_utc);
        }
        if let Some(ref rrule) = ev.rrule {
            let trimmed = rrule.trim().trim_start_matches("RRULE:");
            if !trimmed.is_empty() {
                ical_ev.add_property("RRULE", trimmed);
            }
        }
        if let Some(mins) = ev.reminder_minutes {
            let alarm = Alarm::display(&ev.title, -Duration::minutes(mins as i64)).done();
            ical_ev.alarm(alarm);
        }
        cal.push(ical_ev.done());
    }
    cal.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickParsedEvent {
    pub title: String,
    pub location: String,
    pub date: NaiveDate,
    pub start_time: Option<NaiveTime>,
    pub duration_minutes: i64,
    pub all_day: bool,
    pub reminder_minutes: Option<i32>,
}

/// Parses human-friendly quick schedule input such as:
/// - `"明天 14:30 产品评审 @3楼会议室 1h"`
/// - `"今天 9:00 晨会 30m"`
/// - `"下周一 下午3点半 看牙 !30m"`
/// - `"12月5日 全天 团建"`
pub fn parse_quick_event_input(
    raw: &str,
    anchor_date: NaiveDate,
    default_reminder: Option<i32>,
) -> Option<QuickParsedEvent> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let today = Local::now().date_naive();
    let mut target_date = anchor_date;
    let mut start_time: Option<NaiveTime> = None;
    let mut duration_minutes: i64 = 60;
    let mut all_day = false;
    let mut reminder_minutes = default_reminder;
    let mut location = String::new();
    let mut title_tokens: Vec<String> = Vec::new();

    for token in trimmed.split_whitespace() {
        // @location
        if let Some(loc) = token.strip_prefix('@') {
            if !loc.is_empty() {
                location = loc.to_string();
                continue;
            }
        }
        // !15m / !1h / !0m reminder override
        if let Some(rem) = token.strip_prefix('!') {
            if let Some(mins) = parse_duration_token(rem) {
                reminder_minutes = Some(mins as i32);
                continue;
            }
        }
        if token == "全天" {
            all_day = true;
            continue;
        }
        if let Some(d) = parse_quick_date_token(token, today) {
            target_date = d;
            continue;
        }
        if let Some(t) = parse_quick_time_token(token) {
            start_time = Some(t);
            continue;
        }
        if let Some(dur) = parse_duration_token(token) {
            duration_minutes = dur.max(15);
            continue;
        }
        title_tokens.push(token.to_string());
    }

    let title = if title_tokens.is_empty() {
        trimmed.to_string()
    } else {
        title_tokens.join(" ")
    };

    if !all_day && start_time.is_none() {
        // Default to next full hour or 09:00
        start_time = Some(NaiveTime::from_hms_opt(9, 0, 0).unwrap());
    }

    Some(QuickParsedEvent {
        title,
        location,
        date: target_date,
        start_time,
        duration_minutes,
        all_day,
        reminder_minutes,
    })
}

fn parse_quick_date_token(token: &str, today: NaiveDate) -> Option<NaiveDate> {
    match token {
        "今天" | "今日" => return Some(today),
        "明天" | "明日" => return Some(today + Duration::days(1)),
        "后天" => return Some(today + Duration::days(2)),
        "大后天" => return Some(today + Duration::days(3)),
        _ => {}
    }

    if let Ok(d) = NaiveDate::parse_from_str(token, "%Y-%m-%d") {
        return Some(d);
    }
    if let Some((m_str, d_str)) = token.split_once('-').or_else(|| token.split_once('/')) {
        if let (Ok(m), Ok(d)) = (m_str.parse::<u32>(), d_str.parse::<u32>()) {
            if let Some(date) = NaiveDate::from_ymd_opt(today.year(), m, d) {
                return Some(date);
            }
        }
    }
    if let Some(rest) = token.strip_suffix('日').or_else(|| token.strip_suffix('号')) {
        if let Some((m_str, d_str)) = rest.split_once('月') {
            if let (Ok(m), Ok(d)) = (m_str.parse::<u32>(), d_str.parse::<u32>()) {
                if let Some(date) = NaiveDate::from_ymd_opt(today.year(), m, d) {
                    return Some(date);
                }
            }
        }
    }

    let (next_week, wd_str) = if let Some(s) = token.strip_prefix("下周") {
        (true, s)
    } else if let Some(s) = token.strip_prefix("下星期") {
        (true, s)
    } else if let Some(s) = token.strip_prefix("周") {
        (false, s)
    } else if let Some(s) = token.strip_prefix("星期") {
        (false, s)
    } else {
        return None;
    };

    let target_wd = match wd_str {
        "一" | "1" => chrono::Weekday::Mon,
        "二" | "2" => chrono::Weekday::Tue,
        "三" | "3" => chrono::Weekday::Wed,
        "四" | "4" => chrono::Weekday::Thu,
        "五" | "5" => chrono::Weekday::Fri,
        "六" | "6" => chrono::Weekday::Sat,
        "日" | "天" | "7" => chrono::Weekday::Sun,
        _ => return None,
    };

    let cur_num = today.weekday().num_days_from_monday() as i64;
    let tgt_num = target_wd.num_days_from_monday() as i64;
    let mut delta = if next_week {
        7 - cur_num + tgt_num
    } else {
        tgt_num - cur_num
    };
    if !next_week && delta < 0 {
        delta += 7;
    }
    Some(today + Duration::days(delta))
}

fn parse_quick_time_token(token: &str) -> Option<NaiveTime> {
    let clean = token.replace('：', ":");
    if let Ok(t) = NaiveTime::parse_from_str(&clean, "%H:%M") {
        return Some(t);
    }
    if let Some((h_s, m_s)) = clean.split_once(':') {
        if let (Ok(h), Ok(m)) = (h_s.parse::<u32>(), m_s.parse::<u32>()) {
            return NaiveTime::from_hms_opt(h, m, 0);
        }
    }

    let (pm_shift, rest) = if let Some(r) = clean.strip_prefix("下午").or_else(|| clean.strip_prefix("晚上")) {
        (true, r)
    } else if let Some(r) = clean.strip_prefix("上午").or_else(|| clean.strip_prefix("早上")) {
        (false, r)
    } else {
        (false, clean.as_str())
    };

    if let Some((h_part, m_part)) = rest.split_once('点') {
        let mut h: u32 = h_part.parse().ok()?;
        if pm_shift && h < 12 {
            h += 12;
        }
        let m: u32 = if m_part.is_empty() {
            0
        } else if m_part == "半" {
            30
        } else {
            m_part.trim_end_matches('分').parse().ok()?
        };
        return NaiveTime::from_hms_opt(h, m, 0);
    }
    None
}

fn parse_duration_token(token: &str) -> Option<i64> {
    let low = token.to_ascii_lowercase();
    if let Some(n) = low.strip_suffix("小时").or_else(|| low.strip_suffix("h")).or_else(|| low.strip_suffix("hr")) {
        if let Ok(val) = n.parse::<f64>() {
            return Some((val * 60.0).round() as i64);
        }
    }
    if let Some(n) = low.strip_suffix("分钟").or_else(|| low.strip_suffix("分")).or_else(|| low.strip_suffix('m')) {
        if let Ok(val) = n.parse::<i64>() {
            return Some(val);
        }
    }
    None
}

/// Expands events (including `RRULE` recurrences) into occurrences overlapping `[range_start, range_end]`.
pub fn expand_occurrences(
    events: &[ScheduleEvent],
    calendars: &[AppCalendar],
    range_start: DateTime<Local>,
    range_end: DateTime<Local>,
) -> Vec<EventOccurrence> {
    let range_start_utc = range_start.with_timezone(&Utc);
    let range_end_utc = range_end.with_timezone(&Utc);
    let mut out = Vec::new();

    for ev in events {
        let Some(cal) = calendars.iter().find(|c| c.id == ev.calendar_id) else {
            continue;
        };
        if !cal.visible {
            continue;
        }
        let duration = (ev.end_utc - ev.start_utc).max(Duration::minutes(1));

        if let Some(ref rrule_str) = ev.rrule {
            let trimmed = rrule_str.trim().trim_start_matches("RRULE:");
            if !trimmed.is_empty() {
                if let Ok(occurrences) = expand_single_rrule(
                    ev.start_utc,
                    trimmed,
                    &ev.exdates,
                    range_start_utc - duration,
                    range_end_utc,
                ) {
                    for occ_utc in occurrences {
                        let occ_end_utc = occ_utc + duration;
                        if occ_end_utc >= range_start_utc && occ_utc <= range_end_utc {
                            out.push(EventOccurrence {
                                event: ev.clone(),
                                calendar_color: cal.color.clone(),
                                calendar_name: cal.name.clone(),
                                occurrence_start: occ_utc.with_timezone(&Local),
                                occurrence_end: occ_end_utc.with_timezone(&Local),
                                is_recurring_instance: true,
                            });
                        }
                    }
                    continue;
                }
            }
        }

        if ev.end_utc >= range_start_utc && ev.start_utc <= range_end_utc {
            out.push(EventOccurrence {
                event: ev.clone(),
                calendar_color: cal.color.clone(),
                calendar_name: cal.name.clone(),
                occurrence_start: ev.start_utc.with_timezone(&Local),
                occurrence_end: ev.end_utc.with_timezone(&Local),
                is_recurring_instance: false,
            });
        }
    }

    out.sort_by_key(|o| o.occurrence_start);
    out
}

fn expand_single_rrule(
    dtstart_utc: DateTime<Utc>,
    rrule_str: &str,
    exdates: &[DateTime<Utc>],
    after_utc: DateTime<Utc>,
    before_utc: DateTime<Utc>,
) -> Result<Vec<DateTime<Utc>>> {
    let dt_str = dtstart_utc.format("%Y%m%dT%H%M%SZ");
    let mut spec = format!("DTSTART:{dt_str}\nRRULE:{rrule_str}");
    if !exdates.is_empty() {
        let ex_list: Vec<String> = exdates
            .iter()
            .map(|d| d.format("%Y%m%dT%H%M%SZ").to_string())
            .collect();
        spec.push_str(&format!("\nEXDATE:{}", ex_list.join(",")));
    }

    let rrule_set: RRuleSet = spec.parse().context("invalid RRULE")?;
    let after_tz = rrule::Tz::UTC.from_utc_datetime(&after_utc.naive_utc());
    let before_tz = rrule::Tz::UTC.from_utc_datetime(&before_utc.naive_utc());
    let res = rrule_set.after(after_tz).before(before_tz).all(500);
    Ok(res
        .dates
        .into_iter()
        .map(|d| d.with_timezone(&Utc))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_event_and_alarm() {
        let start = Utc.with_ymd_and_hms(2026, 11, 28, 2, 0, 0).unwrap();
        let end = start + Duration::hours(1);
        let ev = ScheduleEvent {
            id: "id-1".into(),
            calendar_id: "cal-1".into(),
            uid: "uid-abc-123".into(),
            remote_href: None,
            etag: None,
            title: "团队周会".into(),
            description: "讨论 Q4 路线图".into(),
            location: "会议室 A".into(),
            start_utc: start,
            end_utc: end,
            all_day: false,
            rrule: Some("FREQ=WEEKLY;COUNT=4".into()),
            exdates: vec![],
            reminder_minutes: Some(15),
            raw_ics: None,
            sync_status: SyncStatus::Synced,
            updated_at: Utc::now(),
        };

        let ics = event_to_ics(&ev);
        let parsed = parse_ics_events(&ics, "cal-1", None, None).unwrap();
        assert_eq!(parsed.len(), 1);
        let p = &parsed[0];
        assert_eq!(p.uid, "uid-abc-123");
        assert_eq!(p.title, "团队周会");
        assert_eq!(p.location, "会议室 A");
        assert_eq!(p.description, "讨论 Q4 路线图");
        assert_eq!(p.reminder_minutes, Some(15));
        assert_eq!(p.rrule.as_deref(), Some("FREQ=WEEKLY;COUNT=4"));
        assert_eq!(p.start_utc, start);
        assert_eq!(p.end_utc, end);
    }

    #[test]
    fn expand_weekly_recurrence() {
        let start = Utc.with_ymd_and_hms(2026, 11, 1, 9, 0, 0).unwrap();
        let ev = ScheduleEvent {
            id: "1".into(),
            calendar_id: "c1".into(),
            uid: "u1".into(),
            remote_href: None,
            etag: None,
            title: "站会".into(),
            description: "".into(),
            location: "".into(),
            start_utc: start,
            end_utc: start + Duration::minutes(30),
            all_day: false,
            rrule: Some("FREQ=WEEKLY;COUNT=3".into()),
            exdates: vec![],
            reminder_minutes: Some(5),
            raw_ics: None,
            sync_status: SyncStatus::Synced,
            updated_at: Utc::now(),
        };
        let cal = AppCalendar {
            id: "c1".into(),
            account_id: "local".into(),
            name: "工作".into(),
            remote_url: "".into(),
            color: "#0067C0".into(),
            ctag: None,
            sync_token: None,
            visible: true,
            read_only: false,
        };
        let range_start = Utc.with_ymd_and_hms(2026, 11, 1, 0, 0, 0).unwrap().with_timezone(&Local);
        let range_end = Utc.with_ymd_and_hms(2026, 11, 30, 23, 59, 59).unwrap().with_timezone(&Local);
        let occs = expand_occurrences(&[ev], &[cal], range_start, range_end);
        assert_eq!(occs.len(), 3);
    }

    #[test]
    fn parse_trigger_variants() {
        assert_eq!(parse_trigger_minutes("-PT15M"), Some(15));
        assert_eq!(parse_trigger_minutes("-PT1H"), Some(60));
        assert_eq!(parse_trigger_minutes("-P1D"), Some(1440));
        assert_eq!(parse_trigger_minutes("PT0S"), Some(0));
    }

    #[test]
    fn quick_event_parser_extracts_date_time_location_and_duration() {
        let anchor = NaiveDate::from_ymd_opt(2026, 11, 27).unwrap();
        let today = Local::now().date_naive();
        let parsed = parse_quick_event_input("明天 14:30 产品评审 @3楼会议室 90m !30m", anchor, Some(15)).unwrap();
        assert_eq!(parsed.title, "产品评审");
        assert_eq!(parsed.location, "3楼会议室");
        assert_eq!(parsed.date, today + Duration::days(1));
        assert_eq!(parsed.start_time, NaiveTime::from_hms_opt(14, 30, 0));
        assert_eq!(parsed.duration_minutes, 90);
        assert_eq!(parsed.reminder_minutes, Some(30));

        let pm = parse_quick_event_input("下午3点半 牙医复诊", anchor, Some(15)).unwrap();
        assert_eq!(pm.title, "牙医复诊");
        assert_eq!(pm.start_time, NaiveTime::from_hms_opt(15, 30, 0));
    }
}
