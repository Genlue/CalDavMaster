use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use reqwest::{Client, Method, StatusCode};
use roxmltree::{Document, Node};

use crate::db::Database;
use crate::ics::{event_to_ics, parse_ics_events};
use crate::models::{Account, Calendar, ScheduleEvent, SyncStatus};

static SYNC_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn sync_mutex() -> &'static tokio::sync::Mutex<()> {
    SYNC_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

const PALETTE: &[&str] = &[
    "#0067C0", "#107C10", "#8764B8", "#D83B01", "#038387", "#C239B3", "#CA5010",
];

#[derive(Debug, Clone)]
pub struct DiscoveredCalendar {
    pub url: String,
    pub name: String,
    pub color: Option<String>,
    pub ctag: Option<String>,
    pub sync_token: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DavResource {
    pub href: String,
    pub etag: Option<String>,
    pub calendar_data: Option<String>,
    pub is_deleted: bool,
}

#[derive(Debug, Clone)]
pub struct SyncSummary {
    pub accounts_synced: usize,
    pub pulled_events: usize,
    pub pushed_events: usize,
    pub errors: Vec<String>,
}

pub struct CalDavClient {
    http: Client,
}

impl CalDavClient {
    pub fn new() -> Result<Self> {
        let http = Client::builder()
            .user_agent("CalDavMaster/0.1 (Windows 11; GPUI)")
            .timeout(std::time::Duration::from_secs(25))
            .build()?;
        Ok(Self { http })
    }

    fn propfind_method() -> Method {
        Method::from_bytes(b"PROPFIND").unwrap()
    }

    fn report_method() -> Method {
        Method::from_bytes(b"REPORT").unwrap()
    }

    /// Tests connection & discovers calendars for the given account credentials.
    pub async fn discover_calendars(
        &self,
        server_url: &str,
        username: &str,
        password: &str,
    ) -> Result<(Option<String>, String, Vec<DiscoveredCalendar>)> {
        let base_url = normalize_server_url(server_url)?;
        let (principal_url, direct_home) = self
            .find_principal_or_home(&base_url, username, password)
            .await?;

        let home_url = if let Some(h) = direct_home {
            h
        } else if let Some(ref principal) = principal_url {
            self.find_calendar_home(principal, username, password)
                .await?
        } else {
            // Some servers (e.g., direct calendar collection or Radicale) point straight to home/calendar
            base_url.clone()
        };

        let calendars = self.list_calendars(&home_url, username, password).await?;
        Ok((principal_url, home_url, calendars))
    }

    async fn find_principal_or_home(
        &self,
        base_url: &str,
        username: &str,
        password: &str,
    ) -> Result<(Option<String>, Option<String>)> {
        let body = r#"<?xml version="1.0" encoding="utf-8" ?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:current-user-principal />
    <c:calendar-home-set />
  </d:prop>
</d:propfind>"#;

        let mut candidates = vec![base_url.to_string()];
        if let Ok(parsed) = reqwest::Url::parse(base_url) {
            if parsed.path() == "/" || parsed.path().is_empty() {
                if let Ok(wk) = parsed.join("/.well-known/caldav") {
                    candidates.push(wk.to_string());
                }
            }
        }

        let mut last_err = None;
        for url in candidates {
            let res = self
                .http
                .request(Self::propfind_method(), &url)
                .basic_auth(username, Some(password))
                .header("Depth", "0")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body)
                .send()
                .await;

            match res {
                Ok(resp) => {
                    let final_url = resp.url().to_string();
                    let status = resp.status();
                    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                        bail!("认证失败 (HTTP {status})，请检查用户名或应用专用密码");
                    }
                    let text = resp.text().await.unwrap_or_default();
                    if status.is_success() || status == StatusCode::MULTI_STATUS {
                        if let Ok((principal, home)) = parse_principal_and_home(&text, &final_url) {
                            if principal.is_some() || home.is_some() {
                                return Ok((principal, home));
                            }
                        }
                    }
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                }
            }
        }

        if let Some(err) = last_err {
            bail!("无法连接 CalDAV 服务器: {err}");
        }
        Ok((None, None))
    }

    async fn find_calendar_home(
        &self,
        principal_url: &str,
        username: &str,
        password: &str,
    ) -> Result<String> {
        let body = r#"<?xml version="1.0" encoding="utf-8" ?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <c:calendar-home-set />
  </d:prop>
</d:propfind>"#;

        let resp = self
            .http
            .request(Self::propfind_method(), principal_url)
            .basic_auth(username, Some(password))
            .header("Depth", "0")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .await
            .context("请求 calendar-home-set 失败")?;

        let final_url = resp.url().to_string();
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() && status != StatusCode::MULTI_STATUS {
            bail!("获取 calendar-home-set 失败: HTTP {status}");
        }
        let (_, home) = parse_principal_and_home(&text, &final_url)?;
        Ok(home.unwrap_or_else(|| principal_url.to_string()))
    }

    async fn list_calendars(
        &self,
        home_url: &str,
        username: &str,
        password: &str,
    ) -> Result<Vec<DiscoveredCalendar>> {
        let body = r#"<?xml version="1.0" encoding="utf-8" ?>
<d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:ic="http://apple.com/ns/ical/">
  <d:prop>
    <d:resourcetype />
    <d:displayname />
    <ic:calendar-color />
    <cs:getctag />
    <d:sync-token />
  </d:prop>
</d:propfind>"#;

        let resp = self
            .http
            .request(Self::propfind_method(), home_url)
            .basic_auth(username, Some(password))
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .await
            .context("请求日历列表失败")?;

        let final_url = resp.url().to_string();
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() && status != StatusCode::MULTI_STATUS {
            bail!("列举日历集合失败: HTTP {status}");
        }

        let mut cals = parse_calendar_collection(&text, &final_url)?;
        if cals.is_empty() {
            // Maybe the URL itself is a single calendar collection: probe Depth: 0
            let resp0 = self
                .http
                .request(Self::propfind_method(), home_url)
                .basic_auth(username, Some(password))
                .header("Depth", "0")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body)
                .send()
                .await?;
            let final0 = resp0.url().to_string();
            let txt0 = resp0.text().await?;
            cals = parse_calendar_collection(&txt0, &final0)?;
        }
        Ok(cals)
    }

    async fn fetch_calendar_events(
        &self,
        calendar_url: &str,
        username: &str,
        password: &str,
    ) -> Result<Vec<DavResource>> {
        let query_body = r#"<?xml version="1.0" encoding="utf-8" ?>
<c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:getetag />
    <c:calendar-data />
  </d:prop>
  <c:filter>
    <c:comp-filter name="VCALENDAR">
      <c:comp-filter name="VEVENT" />
    </c:comp-filter>
  </c:filter>
</c:calendar-query>"#;

        let resp = self
            .http
            .request(Self::report_method(), calendar_url)
            .basic_auth(username, Some(password))
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(query_body)
            .send()
            .await?;

        let final_url = resp.url().to_string();
        let status = resp.status();
        if status.is_success() || status == StatusCode::MULTI_STATUS {
            let text = resp.text().await?;
            let resources = parse_dav_resources(&text, &final_url)?;
            // If server returned hrefs/etags without inline calendar-data, fetch missing via multiget
            // (Note: some CalDAV servers such as DingTalk do not append `.ics` to resource hrefs)
            let cal_norm = calendar_url.trim_end_matches('/');
            let missing_hrefs: Vec<String> = resources
                .iter()
                .filter(|r| {
                    !r.is_deleted
                        && r.calendar_data.is_none()
                        && !r.href.ends_with('/')
                        && r.href.trim_end_matches('/') != cal_norm
                })
                .map(|r| r.href.clone())
                .collect();

            if missing_hrefs.is_empty() {
                return Ok(resources);
            }
            let fetched = self
                .fetch_multiget(calendar_url, &missing_hrefs, username, password)
                .await?;
            let mut by_href: HashMap<String, DavResource> =
                resources.into_iter().map(|r| (r.href.clone(), r)).collect();
            for item in fetched {
                by_href.insert(item.href.clone(), item);
            }
            return Ok(by_href.into_values().collect());
        }

        // Fallback to PROPFIND Depth: 1 + multiget
        let propfind_body = r#"<?xml version="1.0" encoding="utf-8" ?>
<d:propfind xmlns:d="DAV:">
  <d:prop>
    <d:getetag />
    <d:getcontenttype />
  </d:prop>
</d:propfind>"#;
        let resp = self
            .http
            .request(Self::propfind_method(), calendar_url)
            .basic_auth(username, Some(password))
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(propfind_body)
            .send()
            .await?;
        let final_url = resp.url().to_string();
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() && status != StatusCode::MULTI_STATUS {
            bail!("拉取日历事件失败: HTTP {status}");
        }
        let items = parse_dav_resources(&text, &final_url)?;
        let cal_norm = calendar_url.trim_end_matches('/');
        let hrefs: Vec<String> = items
            .into_iter()
            .filter(|r| {
                !r.is_deleted
                    && !r.href.ends_with('/')
                    && r.href.trim_end_matches('/') != cal_norm
            })
            .map(|r| r.href)
            .collect();
        if hrefs.is_empty() {
            return Ok(Vec::new());
        }
        self.fetch_multiget(calendar_url, &hrefs, username, password)
            .await
    }

    async fn fetch_multiget(
        &self,
        calendar_url: &str,
        hrefs: &[String],
        username: &str,
        password: &str,
    ) -> Result<Vec<DavResource>> {
        let mut all = Vec::new();
        for chunk in hrefs.chunks(50) {
            let mut href_xml = String::new();
            for h in chunk {
                if let Ok(u) = reqwest::Url::parse(h) {
                    href_xml.push_str(&format!("<d:href>{}</d:href>\n", xml_escape(u.path())));
                } else {
                    href_xml.push_str(&format!("<d:href>{}</d:href>\n", xml_escape(h)));
                }
            }
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8" ?>
<c:calendar-multiget xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:prop>
    <d:getetag />
    <c:calendar-data />
  </d:prop>
  {href_xml}
</c:calendar-multiget>"#
            );
            let resp = self
                .http
                .request(Self::report_method(), calendar_url)
                .basic_auth(username, Some(password))
                .header("Depth", "1")
                .header("Content-Type", "application/xml; charset=utf-8")
                .body(body)
                .send()
                .await?;
            let final_url = resp.url().to_string();
            let status = resp.status();
            let text = resp.text().await?;
            if status.is_success() || status == StatusCode::MULTI_STATUS {
                all.extend(parse_dav_resources(&text, &final_url)?);
            }
        }
        Ok(all)
    }

    async fn put_event(
        &self,
        calendar: &Calendar,
        account: &Account,
        event: &ScheduleEvent,
    ) -> Result<(String, Option<String>)> {
        let ics = event_to_ics(event);
        let target_url = if let Some(ref href) = event.remote_href {
            href.clone()
        } else {
            let base = calendar.remote_url.trim_end_matches('/');
            format!("{}/{}.ics", base, event.uid)
        };

        let mut req = self
            .http
            .put(&target_url)
            .basic_auth(&account.username, Some(&account.password))
            .header("Content-Type", "text/calendar; charset=utf-8")
            .body(ics);

        if event.sync_status == SyncStatus::PendingCreate && event.remote_href.is_none() {
            req = req.header("If-None-Match", "*");
        } else if let Some(ref etag) = event.etag {
            req = req.header("If-Match", etag);
        }

        let resp = req.send().await?;
        let status = resp.status();
        let new_etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let final_href = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(|loc| resolve_href(&target_url, loc))
            .unwrap_or(target_url);

        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("上传日程失败 (HTTP {status}): {body}");
        }
        Ok((final_href, new_etag))
    }

    async fn delete_by_href(
        &self,
        account: &Account,
        href: &str,
        etag: Option<&str>,
    ) -> Result<()> {
        let mut req = self
            .http
            .delete(href)
            .basic_auth(&account.username, Some(&account.password));
        if let Some(et) = etag {
            req = req.header("If-Match", et);
        }
        let resp = req.send().await?;
        let mut status = resp.status();

        // If ETag changed on server while user explicitly requested delete, retry unconditionally
        if status == StatusCode::PRECONDITION_FAILED && etag.is_some() {
            let retry = self
                .http
                .delete(href)
                .basic_auth(&account.username, Some(&account.password))
                .send()
                .await?;
            status = retry.status();
        }

        if status.is_success() || status == StatusCode::NOT_FOUND || status == StatusCode::GONE {
            return Ok(());
        }
        bail!("删除远端日程失败: HTTP {status}");
    }

    /// Runs a full bidirectional sync across all non-local CalDAV accounts.
    pub async fn sync_all(&self, db: &Database) -> Result<SyncSummary> {
        let _guard = sync_mutex().lock().await;
        let accounts = db.list_accounts()?;
        let mut summary = SyncSummary {
            accounts_synced: 0,
            pulled_events: 0,
            pushed_events: 0,
            errors: Vec::new(),
        };

        for mut account in accounts {
            if account.is_local {
                continue;
            }
            match self.sync_account(db, &mut account).await {
                Ok((pulled, pushed)) => {
                    account.last_sync_at = Some(Utc::now());
                    account.last_error = None;
                    let _ = db.upsert_account(&account);
                    summary.accounts_synced += 1;
                    summary.pulled_events += pulled;
                    summary.pushed_events += pushed;
                }
                Err(e) => {
                    let msg = format!("{}: {e}", account.name);
                    account.last_error = Some(e.to_string());
                    let _ = db.upsert_account(&account);
                    summary.errors.push(msg);
                }
            }
        }
        Ok(summary)
    }

    pub async fn sync_account(
        &self,
        db: &Database,
        account: &mut Account,
    ) -> Result<(usize, usize)> {
        let (principal, home, discovered) = self
            .discover_calendars(&account.server_url, &account.username, &account.password)
            .await?;
        account.principal_url = principal;
        account.calendar_home_url = Some(home);
        db.upsert_account(account)?;

        let existing_cals = db.list_calendars_for_account(&account.id)?;
        let existing_by_url: HashMap<String, Calendar> = existing_cals
            .into_iter()
            .map(|c| (c.remote_url.clone(), c))
            .collect();

        let mut active_calendars = Vec::new();
        for (idx, dc) in discovered.into_iter().enumerate() {
            let cal = if let Some(mut existing) = existing_by_url.get(&dc.url).cloned() {
                existing.name = dc.name;
                if let Some(c) = dc.color {
                    existing.color = c;
                }
                existing.ctag = dc.ctag;
                existing.sync_token = dc.sync_token;
                existing
            } else {
                Calendar {
                    id: uuid::Uuid::new_v4().to_string(),
                    account_id: account.id.clone(),
                    name: dc.name,
                    remote_url: dc.url,
                    color: dc
                        .color
                        .unwrap_or_else(|| PALETTE[idx % PALETTE.len()].to_string()),
                    ctag: dc.ctag,
                    sync_token: dc.sync_token,
                    visible: true,
                    read_only: false,
                }
            };
            db.upsert_calendar(&cal)?;
            active_calendars.push(cal);
        }

        let mut total_pulled = 0usize;
        let mut total_pushed = 0usize;

        for cal in &active_calendars {
            // 1. Push local pending mutations & deletion tombstones
            let tombstones = db.list_tombstones_for_calendar(&cal.id)?;
            let mut deleted_sent: HashSet<String> = HashSet::new();

            for t in &tombstones {
                if let Some(ref href) = t.remote_href {
                    self.delete_by_href(account, href, t.etag.as_deref()).await?;
                    deleted_sent.insert(t.id.clone());
                    total_pushed += 1;
                }
            }

            let local_events = db.list_events_for_calendar(&cal.id, true)?;
            let mut just_pushed_ids: HashSet<String> = HashSet::new();
            for mut ev in local_events {
                match ev.sync_status {
                    SyncStatus::PendingDelete => {
                        if let Some(ref href) = ev.remote_href {
                            self.delete_by_href(account, href, ev.etag.as_deref()).await?;
                        }
                        db.delete_event_hard(&ev.id)?;
                        total_pushed += 1;
                    }
                    SyncStatus::PendingCreate | SyncStatus::PendingUpdate => {
                        let (href, new_etag) = self.put_event(cal, account, &ev).await?;
                        ev.remote_href = Some(href);
                        if new_etag.is_some() {
                            ev.etag = new_etag;
                        }
                        ev.sync_status = SyncStatus::Synced;
                        ev.updated_at = Utc::now();
                        db.upsert_event(&ev)?;
                        just_pushed_ids.insert(ev.id.clone());
                        total_pushed += 1;
                    }
                    SyncStatus::Synced => {}
                }
            }

            // 2. Pull remote events
            let resources = self
                .fetch_calendar_events(&cal.remote_url, &account.username, &account.password)
                .await?;
            let current_local = db.list_events_for_calendar(&cal.id, true)?;
            let mut local_by_href: HashMap<String, ScheduleEvent> = current_local
                .iter()
                .filter_map(|e| e.remote_href.clone().map(|h| (h, e.clone())))
                .collect();
            let mut local_by_uid: HashMap<String, ScheduleEvent> = current_local
                .iter()
                .map(|e| (e.uid.clone(), e.clone()))
                .collect();

            let mut seen_hrefs = HashSet::new();
            let mut seen_event_ids = HashSet::new();
            let mut seen_uids = HashSet::new();
            let mut seen_tombstone_ids = HashSet::new();

            for res in resources {
                if res.is_deleted {
                    continue;
                }

                // Check if this resource matches a tombstone by href before even parsing ICS
                if let Some(t) = tombstones
                    .iter()
                    .find(|t| t.remote_href.as_deref() == Some(res.href.as_str()))
                {
                    seen_tombstone_ids.insert(t.id.clone());
                    if !deleted_sent.contains(&t.id) {
                        let _ = self
                            .delete_by_href(account, &res.href, res.etag.as_deref())
                            .await;
                    }
                    continue;
                }

                seen_hrefs.insert(res.href.clone());

                // Skip if ETag unchanged and already synced locally
                if let Some(existing) = local_by_href.get(&res.href) {
                    if existing.sync_status == SyncStatus::Synced
                        && existing.etag.is_some()
                        && existing.etag == res.etag
                    {
                        seen_event_ids.insert(existing.id.clone());
                        seen_uids.insert(existing.uid.clone());
                        continue;
                    }
                }

                let Some(ics_data) = res.calendar_data else {
                    continue;
                };
                if let Ok(parsed_events) =
                    parse_ics_events(&ics_data, &cal.id, Some(res.href.clone()), res.etag.clone())
                {
                    for mut parsed in parsed_events {
                        // Also check tombstone by UID (handles href drift or deleted PendingCreate)
                        if let Some(t) = tombstones.iter().find(|t| t.uid == parsed.uid) {
                            seen_tombstone_ids.insert(t.id.clone());
                            if t.remote_href.as_deref() != Some(res.href.as_str())
                                || !deleted_sent.contains(&t.id)
                            {
                                let _ = self
                                    .delete_by_href(account, &res.href, res.etag.as_deref())
                                    .await;
                                total_pushed += 1;
                            }
                            continue;
                        }

                        seen_uids.insert(parsed.uid.clone());

                        if let Some(existing) = local_by_href
                            .get(&res.href)
                            .or_else(|| local_by_uid.get(&parsed.uid))
                        {
                            // Preserve local primary key ID and mark seen even if server href changed (e.g. DingTalk)
                            parsed.id = existing.id.clone();
                            seen_event_ids.insert(existing.id.clone());
                            if existing.sync_status != SyncStatus::Synced {
                                continue;
                            }
                        } else {
                            seen_event_ids.insert(parsed.id.clone());
                        }
                        db.upsert_event(&parsed)?;
                        local_by_href.insert(res.href.clone(), parsed.clone());
                        local_by_uid.insert(parsed.uid.clone(), parsed);
                        total_pulled += 1;
                    }
                }
            }

            // 3. Clean up tombstones that are no longer present on the server
            for t in tombstones {
                let is_gone_from_server = !seen_tombstone_ids.contains(&t.id);
                let expired_local_only =
                    t.remote_href.is_none() && (Utc::now() - t.deleted_at).num_minutes() >= 5;
                if is_gone_from_server && (deleted_sent.contains(&t.id) || expired_local_only) {
                    let _ = db.delete_tombstone(&t.id);
                }
            }

            // Remove synced events that genuinely no longer exist on the remote server.
            // Never remove events matched by ID/UID above (even if server returned a different href)
            // or events just uploaded in this sync cycle.
            for ev in current_local {
                if ev.sync_status == SyncStatus::Synced {
                    if let Some(ref href) = ev.remote_href {
                        if !seen_hrefs.contains(href)
                            && !seen_event_ids.contains(&ev.id)
                            && !seen_uids.contains(&ev.uid)
                            && !just_pushed_ids.contains(&ev.id)
                        {
                            db.delete_event_hard(&ev.id)?;
                        }
                    }
                }
            }
        }

        Ok((total_pulled, total_pushed))
    }
}

pub fn normalize_server_url(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("请输入 CalDAV 服务器地址");
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let url = reqwest::Url::parse(&with_scheme).context("无效的服务器 URL 格式")?;
    Ok(url.to_string())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn resolve_href(base_url: &str, href: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    if let Ok(base) = reqwest::Url::parse(base_url) {
        if let Ok(joined) = base.join(href) {
            return joined.to_string();
        }
    }
    href.to_string()
}

fn find_descendant<'a, 'input>(node: Node<'a, 'input>, local_name: &str) -> Option<Node<'a, 'input>> {
    node.descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(local_name))
}

fn find_href_in<'a, 'input>(node: Node<'a, 'input>, container_name: &str) -> Option<String> {
    let container = find_descendant(node, container_name)?;
    let href_node = find_descendant(container, "href")?;
    href_node.text().map(|t| t.trim().to_string())
}

pub fn parse_principal_and_home(xml: &str, base_url: &str) -> Result<(Option<String>, Option<String>)> {
    let doc = Document::parse(xml).context("无法解析 CalDAV XML 响应")?;
    let root = doc.root_element();

    let principal = find_href_in(root, "current-user-principal")
        .map(|h| resolve_href(base_url, &h));
    let home = find_href_in(root, "calendar-home-set")
        .map(|h| resolve_href(base_url, &h));

    Ok((principal, home))
}

pub fn parse_calendar_collection(xml: &str, base_url: &str) -> Result<Vec<DiscoveredCalendar>> {
    let doc = Document::parse(xml).context("无法解析日历集合 XML")?;
    let mut calendars = Vec::new();

    for resp in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("response"))
    {
        let Some(href_raw) = find_descendant(resp, "href").and_then(|n| n.text()) else {
            continue;
        };
        let is_calendar = find_descendant(resp, "resourcetype")
            .map(|rt| {
                rt.descendants()
                    .any(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case("calendar"))
            })
            .unwrap_or(false);

        if !is_calendar {
            continue;
        }

        let url = resolve_href(base_url, href_raw.trim());
        let name = find_descendant(resp, "displayname")
            .and_then(|n| n.text())
            .map(|t| t.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                url.trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("CalDAV 日历")
                    .to_string()
            });

        let color = find_descendant(resp, "calendar-color")
            .and_then(|n| n.text())
            .map(|c| normalize_caldav_color(c.trim()));

        let ctag = find_descendant(resp, "getctag")
            .and_then(|n| n.text())
            .map(|s| s.trim().to_string());
        let sync_token = find_descendant(resp, "sync-token")
            .and_then(|n| n.text())
            .map(|s| s.trim().to_string());

        calendars.push(DiscoveredCalendar {
            url,
            name,
            color,
            ctag,
            sync_token,
        });
    }

    Ok(calendars)
}

fn normalize_caldav_color(raw: &str) -> String {
    // Apple/Nextcloud sometimes returns #RRGGBBAA (9 chars). Strip alpha to #RRGGBB.
    if raw.starts_with('#') && raw.len() == 9 {
        raw[..7].to_string()
    } else if raw.starts_with('#') && raw.len() == 7 {
        raw.to_string()
    } else {
        "#0067C0".to_string()
    }
}

pub fn parse_dav_resources(xml: &str, base_url: &str) -> Result<Vec<DavResource>> {
    let doc = Document::parse(xml).context("无法解析 CalDAV 资源响应")?;
    let mut resources = Vec::new();

    for resp in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("response"))
    {
        let Some(href_raw) = find_descendant(resp, "href").and_then(|n| n.text()) else {
            continue;
        };
        let href = resolve_href(base_url, href_raw.trim());

        let status_text = find_descendant(resp, "status")
            .and_then(|n| n.text())
            .unwrap_or("");
        let is_deleted = status_text.contains("404") || status_text.contains("410");

        let etag = find_descendant(resp, "getetag")
            .and_then(|n| n.text())
            .map(|s| s.trim().to_string());

        let calendar_data = find_descendant(resp, "calendar-data")
            .and_then(|n| n.text())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        resources.push(DavResource {
            href,
            etag,
            calendar_data,
            is_deleted,
        });
    }

    Ok(resources)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_propfind_discovery_and_calendar_list() {
        let xml_principal = r#"<?xml version="1.0" encoding="utf-8"?>
        <d:multistatus xmlns:d="DAV:">
          <d:response>
            <d:href>/</d:href>
            <d:propstat>
              <d:prop>
                <d:current-user-principal><d:href>/principals/users/alice/</d:href></d:current-user-principal>
              </d:prop>
              <d:status>HTTP/1.1 200 OK</d:status>
            </d:propstat>
          </d:response>
        </d:multistatus>"#;

        let (p, h) = parse_principal_and_home(xml_principal, "https://cal.example.com/").unwrap();
        assert_eq!(p.as_deref(), Some("https://cal.example.com/principals/users/alice/"));
        assert!(h.is_none());

        let xml_cals = r#"<?xml version="1.0" encoding="utf-8"?>
        <d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:ic="http://apple.com/ns/ical/">
          <d:response>
            <d:href>/calendars/alice/</d:href>
            <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
          </d:response>
          <d:response>
            <d:href>/calendars/alice/work/</d:href>
            <d:propstat>
              <d:prop>
                <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
                <d:displayname>工作日程</d:displayname>
                <ic:calendar-color>#107C10FF</ic:calendar-color>
              </d:prop>
            </d:propstat>
          </d:response>
        </d:multistatus>"#;

        let cals = parse_calendar_collection(xml_cals, "https://cal.example.com/calendars/alice/").unwrap();
        assert_eq!(cals.len(), 1);
        assert_eq!(cals[0].name, "工作日程");
        assert_eq!(cals[0].color.as_deref(), Some("#107C10"));
        assert_eq!(cals[0].url, "https://cal.example.com/calendars/alice/work/");
    }

    #[tokio::test]
    async fn end_to_end_sync_with_mock_caldav_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");

        let server_handle = tokio::spawn(async move {
            let mut stored_put_seen = false;
            for _ in 0..8 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");

                let response = if first_line.starts_with("PROPFIND / ") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/</d:href>
    <d:propstat>
      <d:prop>
        <d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>
        <c:calendar-home-set><d:href>/calendars/</d:href></c:calendar-home-set>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("PROPFIND /calendars/") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/default/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
        <d:displayname>Mock Cal</d:displayname>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("PUT /calendars/default/") {
                    stored_put_seen = true;
                    "HTTP/1.1 201 Created\r\nETag: \"etag-new-1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else if first_line.starts_with("REPORT /calendars/default/") {
                    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Mock//EN\r\nBEGIN:VEVENT\r\nUID:remote-ev-1\r\nDTSTART:20261128T090000Z\r\nDTEND:20261128T100000Z\r\nSUMMARY:远端同步会议\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT10M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR";
                    let body = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/default/remote-ev-1.ics</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"etag-r1"</d:getetag>
        <c:calendar-data>{ics}</c:calendar-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
                    );
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                };

                let _ = socket.write_all(response.as_bytes()).await;
                if stored_put_seen && first_line.starts_with("REPORT") {
                    break;
                }
            }
        });

        let db = Database::open_in_memory().unwrap();
        let acc = Account {
            id: "acc-1".into(),
            name: "Mock".into(),
            server_url: base_url.clone(),
            username: "alice".into(),
            password: "secret".into(),
            principal_url: None,
            calendar_home_url: None,
            is_local: false,
            last_sync_at: None,
            last_error: None,
        };
        db.upsert_account(&acc).unwrap();

        let client = CalDavClient::new().unwrap();
        let summary = client.sync_all(&db).await.unwrap();
        assert_eq!(summary.accounts_synced, 1);
        assert!(summary.errors.is_empty(), "errors: {:?}", summary.errors);
        assert_eq!(summary.pulled_events, 1);

        let events = db.list_events(false).unwrap();
        let synced_ev = events.iter().find(|e| e.uid == "remote-ev-1").unwrap();
        assert_eq!(synced_ev.title, "远端同步会议");
        assert_eq!(synced_ev.reminder_minutes, Some(10));

        drop(server_handle);
    }

    #[tokio::test]
    async fn delete_event_never_bounces_back_even_on_stale_report() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let delete_count = Arc::new(AtomicUsize::new(0));
        let delete_count_srv = delete_count.clone();

        let server_handle = tokio::spawn(async move {
            for _ in 0..10 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");

                let response = if first_line.starts_with("PROPFIND / ") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response><d:href>/</d:href><d:propstat><d:prop>
    <d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>
    <c:calendar-home-set><d:href>/calendars/</d:href></c:calendar-home-set>
  </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("PROPFIND /calendars/") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response><d:href>/calendars/default/</d:href><d:propstat><d:prop>
    <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
    <d:displayname>Mock Cal</d:displayname>
  </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("DELETE /calendars/default/ev-del-1.ics") {
                    delete_count_srv.fetch_add(1, Ordering::SeqCst);
                    "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else if first_line.starts_with("REPORT /calendars/default/") {
                    // Simulate a stale/cached server REPORT that STILL returns the deleted item right after DELETE
                    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Mock//EN\r\nBEGIN:VEVENT\r\nUID:uid-del-1\r\nDTSTART:20261128T090000Z\r\nDTEND:20261128T100000Z\r\nSUMMARY:待删除会议\r\nEND:VEVENT\r\nEND:VCALENDAR";
                    let body = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/default/ev-del-1.ics</d:href>
    <d:propstat><d:prop>
      <d:getetag>"etag-del-1"</d:getetag>
      <c:calendar-data>{ics}</c:calendar-data>
    </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  </d:response>
</d:multistatus>"#
                    );
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let db = Database::open_in_memory().unwrap();
        let acc = Account {
            id: "acc-del".into(),
            name: "Mock".into(),
            server_url: base_url.clone(),
            username: "alice".into(),
            password: "secret".into(),
            principal_url: None,
            calendar_home_url: None,
            is_local: false,
            last_sync_at: None,
            last_error: None,
        };
        db.upsert_account(&acc).unwrap();
        let cal = Calendar {
            id: "cal-del".into(),
            account_id: "acc-del".into(),
            name: "Mock Cal".into(),
            remote_url: format!("{base_url}/calendars/default/"),
            color: "#0067C0".into(),
            ctag: None,
            sync_token: None,
            visible: true,
            read_only: false,
        };
        db.upsert_calendar(&cal).unwrap();

        let ev = ScheduleEvent {
            id: "ev-local-del-1".into(),
            calendar_id: "cal-del".into(),
            uid: "uid-del-1".into(),
            remote_href: Some(format!("{base_url}/calendars/default/ev-del-1.ics")),
            etag: Some("\"etag-del-1\"".into()),
            title: "待删除会议".into(),
            description: "".into(),
            location: "".into(),
            start_utc: Utc::now(),
            end_utc: Utc::now() + chrono::Duration::hours(1),
            all_day: false,
            rrule: None,
            exdates: vec![],
            reminder_minutes: None,
            raw_ics: None,
            sync_status: SyncStatus::Synced,
            updated_at: Utc::now(),
        };
        db.upsert_event(&ev).unwrap();

        // User deletes event in app
        db.mark_event_deleted(&ev.id).unwrap();
        assert!(
            db.list_events(true)
                .unwrap()
                .iter()
                .all(|e| e.id != ev.id)
        );

        // Sync runs against server that still returns stale REPORT entry
        let client = CalDavClient::new().unwrap();
        let summary = client.sync_all(&db).await.unwrap();
        assert!(summary.errors.is_empty(), "errors: {:?}", summary.errors);
        assert!(delete_count.load(Ordering::SeqCst) >= 1);
        assert_eq!(summary.pulled_events, 0);
        assert!(
            db.list_events(false)
                .unwrap()
                .iter()
                .all(|e| e.uid != "uid-del-1"),
            "deleted event must never bounce back"
        );

        drop(server_handle);
    }

    #[tokio::test]
    async fn sync_preserves_newly_created_event_when_server_strips_ics_extension() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let stored_ics = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let stored_ics_srv = stored_ics.clone();

        let server_handle = tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");

                let response = if first_line.starts_with("PROPFIND / ") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/</d:href>
    <d:propstat>
      <d:prop>
        <d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>
        <c:calendar-home-set><d:href>/calendars/</d:href></c:calendar-home-set>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("PROPFIND /calendars/") {
                    let body = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/primary/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
        <d:displayname>钉钉日历</d:displayname>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else if first_line.starts_with("PUT /calendars/primary/") {
                    if let Some((_, body)) = req.split_once("\r\n\r\n") {
                        *stored_ics_srv.lock().unwrap() = body.to_string();
                    }
                    "HTTP/1.1 201 Created\r\nETag: \"ding-1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else if first_line.starts_with("REPORT /calendars/primary/") {
                    let ics_body = stored_ics_srv.lock().unwrap().clone();
                    // Server stores/returns resource WITHOUT `.ics` extension (DingTalk style)
                    let body = format!(
                        r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response>
    <d:href>/calendars/primary/uid-ding-1</d:href>
    <d:propstat>
      <d:prop>
        <d:getetag>"ding-1"</d:getetag>
        <c:calendar-data>{ics_body}</c:calendar-data>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#
                    );
                    format!(
                        "HTTP/1.1 207 Multi-Status\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };

                let _ = socket.write_all(response.as_bytes()).await;
            }
        });

        let db = Database::open_in_memory().unwrap();
        let acc = Account {
            id: "acc-ding".into(),
            name: "钉钉".into(),
            server_url: base_url.clone(),
            username: "u".into(),
            password: "p".into(),
            principal_url: Some(format!("{base_url}/principal/")),
            calendar_home_url: Some(format!("{base_url}/calendars/")),
            is_local: false,
            last_sync_at: None,
            last_error: None,
        };
        db.upsert_account(&acc).unwrap();
        let cal = Calendar {
            id: "cal-ding".into(),
            account_id: "acc-ding".into(),
            name: "钉钉日历".into(),
            remote_url: format!("{base_url}/calendars/primary/"),
            color: "#0067C0".into(),
            ctag: None,
            sync_token: None,
            visible: true,
            read_only: false,
        };
        db.upsert_calendar(&cal).unwrap();

        let ev = ScheduleEvent {
            id: "ev-ding-local".into(),
            calendar_id: "cal-ding".into(),
            uid: "uid-ding-1".into(),
            remote_href: None,
            etag: None,
            title: "刚新建的日程".into(),
            description: "".into(),
            location: "".into(),
            start_utc: Utc::now() + chrono::Duration::minutes(25),
            end_utc: Utc::now() + chrono::Duration::minutes(85),
            all_day: false,
            rrule: None,
            exdates: vec![],
            reminder_minutes: Some(30),
            raw_ics: None,
            sync_status: SyncStatus::PendingCreate,
            updated_at: Utc::now(),
        };
        db.upsert_event(&ev).unwrap();

        let client = CalDavClient::new().unwrap();
        let summary = client.sync_all(&db).await.unwrap();
        assert!(summary.errors.is_empty(), "errors: {:?}", summary.errors);

        let events = db.list_events(false).unwrap();
        let saved = events
            .iter()
            .find(|e| e.uid == "uid-ding-1")
            .expect("newly created event must not be deleted during sync");
        assert_eq!(saved.id, "ev-ding-local");
        assert_eq!(
            saved.remote_href.as_deref(),
            Some(format!("{base_url}/calendars/primary/uid-ding-1").as_str())
        );

        drop(server_handle);
    }
}
