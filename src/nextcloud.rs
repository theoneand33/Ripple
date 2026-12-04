//! Nextcloud sync for Notes (the Notes app's REST API), Tasks (CalDAV to-dos), Calendar
//! events (CalDAV events) and the Shelf (WebDAV files in one folder).
//! `sync` blocks, so it runs off the UI thread; `apply` merges its outcome on the UI thread,
//! so edits made while it ran are kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};

use crate::config::{Config, Item, Nextcloud, Remote, ShelfSynced};
use crate::url::{percent_decode, percent_encode};
use crate::ics::{completed, edited_event, edited_task, event, event_day, event_reaches, new_event, new_task, open_task};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Notes = 0,
    Tasks = 1,
    Events = 2,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Notes, Kind::Tasks, Kind::Events];

    /// The kind's items, and what Nextcloud is still to hear of: deletes (notes, events) or
    /// completions (tasks), by remote id.
    pub fn lists(self, c: &mut Config) -> (&mut Vec<Item>, &mut Vec<String>) {
        match self {
            Kind::Notes => (&mut c.notes, &mut c.nextcloud.deleted_notes),
            Kind::Tasks => (&mut c.tasks, &mut c.nextcloud.done_tasks),
            Kind::Events => (&mut c.events, &mut c.nextcloud.deleted_events),
        }
    }
}

/// Takes an item out, and where it sat; one Nextcloud has goes there too on the next sync
/// (a task is marked done).
pub fn remove(c: &mut Config, kind: Kind, key: u64) -> Option<(usize, Item)> {
    let (items, pending) = kind.lists(c);
    let i = items.iter().position(|item| item.key == key)?;
    let item = items.remove(i);
    if let Some(r) = &item.remote { pending.push(r.id.clone()) }
    Some((i, item))
}

/// Puts a removed item back at `at`. A removal not yet sent is called off and the item keeps its
/// Nextcloud link. One sent, or maybe in the sync running now, goes through, and the item
/// uploads afresh: a kept link to a deleted copy would make `apply` drop it.
pub fn restore(c: &mut Config, kind: Kind, at: usize, item: Item, syncing: bool) {
    let (items, pending) = kind.lists(c);
    let item = match &item.remote {
        Some(r) if !syncing && pending.contains(&r.id) => {
            pending.retain(|id| *id != r.id);
            item
        }
        Some(_) => Item { remote: None, ..item },
        None => item,
    };
    items.insert(at.min(items.len()), item);
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// What each uploaded item now is on Nextcloud, by item key.
    pub pushed: Vec<(u64, Remote)>,
    /// Pending deletes (notes, events) or completions (tasks) that went through.
    pub cleared: Vec<String>,
    /// Everything Nextcloud has, after the uploads; None when the sync stopped before reading it.
    pub server: Option<Vec<Remote>>,
    /// Why the sync stopped early. What it did before that still counts.
    pub error: Option<String>,
    /// The path `server` lists (a Tasks list or calendar); items synced elsewhere are left alone.
    pub scope: String,
}

/// Merges a sync's outcome into the items as they are now.
pub fn apply(items: &mut Vec<Item>, pending: &mut Vec<String>, out: Outcome) {
    for (key, remote) in out.pushed {
        match items.iter_mut().find(|i| i.key == key) {
            Some(i) => i.remote = Some(remote),
            // Deleted or ticked off while it uploaded: do the same there.
            None => pending.push(remote.id),
        }
    }
    pending.retain(|p| !out.cleared.contains(p));
    let Some(server) = out.server else { return };
    items.retain_mut(|i| {
        let Some(r) = &i.remote else { return true };
        // In another list (the Tasks list was changed): still there, just not listed.
        if !r.id.starts_with(&out.scope) { return true }
        // Changed here since the last sync: the next sync uploads it, so Nextcloud's copy doesn't win.
        let clean = i.text == r.text;
        match server.iter().find(|s| s.id == r.id) {
            Some(s) => {
                if clean { (i.text, i.remote) = (s.text.clone(), Some(s.clone())) }
                true
            }
            // Gone there: an unchanged copy goes too, a changed one uploads afresh.
            None => {
                i.remote = None;
                !clean
            }
        }
    });
    for s in server {
        let known = pending.contains(&s.id) || items.iter().any(|i| i.remote.as_ref().is_some_and(|r| r.id == s.id));
        if !known { items.push(Item { remote: Some(s.clone()), ..Item::new(s.text) }) }
    }
}

/// Starts afresh with another account: the old one's ids mean nothing to it.
pub fn adopt(c: &mut Config, account: &str) {
    if c.nextcloud.synced_with == account { return }
    for k in Kind::ALL {
        let (items, pending) = k.lists(c);
        for i in items { i.remote = None }
        pending.clear();
    }
    c.nextcloud.shelf_record.clear();
    c.nextcloud.synced_with = account.to_string();
}

/// The file name a `shelf_record` entry has in `folder`, if it is in that folder.
pub fn in_folder<'a>(entry: &'a str, folder: &str) -> Option<&'a str> {
    entry.strip_prefix(folder)?.strip_prefix('/').filter(|n| !n.contains('/'))
}

// --- The network half ---

struct Client {
    base: String,
    /// `scheme://host[:port]`, which WebDAV paths are relative to.
    origin: String,
    user: String,
    auth: String,
    agent: ureq::Agent,
}

impl Client {
    fn new(nc: &Nextcloud) -> Client {
        let base = nc.url.trim().trim_end_matches('/');
        let base = if base.contains("://") { base.to_string() } else { format!("https://{base}") };
        let origin = crate::url::origin(&base).to_string();
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", nc.user.trim(), nc.password));
        let agent = crate::net::config()
            .timeout_global(Some(Duration::from_secs(30)))
            .allow_non_standard_methods(true)
            .build()
            .into();
        Client { base, origin, user: nc.user.trim().into(), auth: format!("Basic {auth}"), agent }
    }

    /// A WebDAV path (`/remote.php/dav/...`) as a URL on this server; `server_path` keeps out any other host.
    fn at(&self, href: &str) -> String { format!("{}{href}", self.origin) }

    fn call(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &str) -> Result<(u16, String, String), String> {
        let mut req = ureq::http::Request::builder().method(method).uri(url).header("authorization", &self.auth);
        for (k, v) in headers { req = req.header(*k, *v) }
        let req = req.body(body.to_string()).map_err(|e| e.to_string())?;
        let mut res = self.agent.run(req).map_err(|e| format!("Nextcloud: {e}"))?;
        let etag = res.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        let text = res.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| e.to_string())?;
        Ok((res.status().as_u16(), etag, text))
    }

    /// A file transfer: an hour, not 30 seconds, as a big file takes long; a stalled one still ends.
    fn transfer(&self, method: &str, url: &str, body: impl ureq::AsSendBody) -> Result<ureq::http::Response<ureq::Body>, String> {
        let req = ureq::http::Request::builder().method(method).uri(url).header("authorization", &self.auth).body(body).map_err(|e| e.to_string())?;
        let wait = Some(Duration::from_secs(30));
        let req = self.agent.configure_request(req).timeout_global(Some(Duration::from_secs(3600))).timeout_connect(wait).timeout_recv_response(wait).build();
        self.agent.run(req).map_err(|e| format!("Nextcloud: {e}"))
    }
}

fn ok(status: u16) -> bool { (200..300).contains(&status) }

/// Ok for a success or a 404: what was to be removed or changed is gone already.
fn done_or_gone(status: u16) -> Result<(), String> { if ok(status) || status == 404 { Ok(()) } else { Err(failed(status)) } }

/// Err when Nextcloud refused the sign-in: every other request would fail the same way.
fn signed_in(status: u16) -> Result<(), String> { if matches!(status, 401 | 403) { Err(failed(status)) } else { Ok(()) } }

fn failed(status: u16) -> String {
    match status {
        401 | 403 => "Nextcloud refused the user or app password".into(),
        s => format!("Nextcloud answered {s}"),
    }
}

/// Uploads what changed here, then reads back everything Nextcloud has.
/// `today` reads relative due dates in task texts.
pub fn sync(nc: &Nextcloud, kind: Kind, items: &[Item], pending: &[String], today: (i32, u32, u32)) -> Outcome {
    let c = Client::new(nc);
    let mut out = Outcome::default();
    let result = match kind {
        Kind::Notes => sync_notes(&c, items, pending, &mut out),
        Kind::Tasks => sync_tasks(&c, &nc.list, items, pending, today, &mut out),
        Kind::Events => sync_events(&c, &nc.calendar, items, pending, &mut out),
    };
    out.error = result.err();
    out
}

/// A WebDAV href from the server, if it is a path on that server: credentials go nowhere else.
fn server_path(href: String) -> Option<String> { (href.starts_with('/') && !href.starts_with("//")).then_some(href) }

// --- Notes: https://github.com/nextcloud/notes/blob/main/docs/api/v1.md ---

fn note(v: &Value) -> Option<Remote> {
    Some(Remote { id: v["id"].as_u64()?.to_string(), etag: v["etag"].as_str().unwrap_or_default().into(), text: v["content"].as_str()?.into() })
}

fn sync_notes(c: &Client, items: &[Item], pending: &[String], out: &mut Outcome) -> Result<(), String> {
    let url = format!("{}/index.php/apps/notes/api/v1/notes", c.base);
    let json_body = [("content-type", "application/json"), ("accept", "application/json")];
    for id in pending {
        let (status, ..) = c.call("DELETE", &format!("{url}/{id}"), &json_body, "")?;
        done_or_gone(status)?;
        out.cleared.push(id.clone());
    }
    // A new note whose text Nextcloud already has, unclaimed, is that note: an upload whose
    // answer was lost, or the same note on both sides. Taking it saves a duplicate.
    let listed = list_notes(c, &url)?;
    let mut claimed: Vec<&str> = items.iter().filter_map(|i| i.remote.as_ref().map(|r| r.id.as_str())).collect();
    for item in items {
        if item.remote.is_none() && let Some(n) = listed.iter().find(|n| n.text == item.text && !claimed.contains(&n.id.as_str())) {
            claimed.push(&n.id);
            out.pushed.push((item.key, n.clone()));
            continue;
        }
        let title = item.text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("New Note");
        let body = json!({ "content": item.text, "title": title }).to_string();
        let updated = match &item.remote {
            None if item.text.trim().is_empty() => continue,
            None => None,
            Some(r) if r.text == item.text => continue,
            Some(r) => {
                let if_match = format!("\"{}\"", r.etag);
                let (status, _, res) = c.call("PUT", &format!("{url}/{}", r.id), &[json_body[0], json_body[1], ("if-match", &if_match)], &body)?;
                match status {
                    s if ok(s) => Some(res),
                    // Deleted or changed there too: this copy becomes a new note, so neither is lost.
                    404 | 412 => None,
                    s => return Err(failed(s)),
                }
            }
        };
        let res = match updated {
            Some(res) => res,
            None => {
                let (status, _, res) = c.call("POST", &url, &json_body, &body)?;
                if !ok(status) { return Err(failed(status)) }
                res
            }
        };
        let remote = serde_json::from_str(&res).ok().as_ref().and_then(note).ok_or("Nextcloud sent an unreadable note")?;
        // The text sent, so a note Nextcloud reformats isn't seen as changed here.
        out.pushed.push((item.key, Remote { text: item.text.clone(), ..remote }));
    }
    out.server = Some(list_notes(c, &url)?);
    Ok(())
}

/// Every note on Nextcloud, the latest changed first.
fn list_notes(c: &Client, url: &str) -> Result<Vec<Remote>, String> {
    let (status, _, res) = c.call("GET", url, &[("accept", "application/json")], "")?;
    if !ok(status) { return Err(failed(status)) }
    let list: Vec<Value> = serde_json::from_str(&res).map_err(|_| "Nextcloud Notes isn't installed on that server".to_string())?;
    let mut notes: Vec<_> = list.iter().filter_map(|v| Some((v["modified"].as_i64().unwrap_or(0), note(v)?))).collect();
    notes.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    Ok(notes.into_iter().map(|(_, n)| n).collect())
}

// --- Tasks: CalDAV (RFC 4791) VTODOs in one of the user's calendars ---

const LISTS: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:displayname/><c:supported-calendar-component-set/></d:prop></d:propfind>"#;
const OPEN_TASKS: &str = r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"><c:prop-filter name="COMPLETED"><c:is-not-defined/></c:prop-filter></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#;
const XML: (&str, &str) = ("content-type", "application/xml; charset=utf-8");
const ICS: (&str, &str) = ("content-type", "text/calendar; charset=utf-8");

fn sync_tasks(c: &Client, list: &str, items: &[Item], pending: &[String], today: (i32, u32, u32), out: &mut Outcome) -> Result<(), String> {
    let calendar = find_list(c, list, "VTODO", out)?;
    let stamp = utc_stamp(0);
    for href in pending {
        let Some(path) = server_path(href.clone()) else { out.cleared.push(href.clone()); continue };
        let url = c.at(&path);
        let (status, etag, ics) = c.call("GET", &url, &[], "")?;
        if ok(status) {
            let mut headers = vec![ICS];
            if !etag.is_empty() { headers.push(("if-match", &etag)) }
            let (status, ..) = c.call("PUT", &url, &headers, &completed(&ics, &stamp))?;
            done_or_gone(status)?;
        } else if status != 404 {
            return Err(failed(status));
        }
        out.cleared.push(href.clone());
    }
    upload_edits(c, items, out, |ics, text| edited_task(ics, text, today))?;
    let listed = list_objects(c, &calendar, OPEN_TASKS, open_task)?;
    upload_new(c, items, &listed, out, |uid, text| Some(new_task(uid, text, &stamp, today)))?;
    out.server = Some(list_objects(c, &calendar, OPEN_TASKS, open_task)?);
    Ok(())
}

/// Uploads each new item as a calendar object, `ics(uid, text)`; None skips it. A listed object
/// with the same text, unclaimed, is that item instead (as with notes).
fn upload_new(c: &Client, items: &[Item], listed: &[Remote], out: &mut Outcome, ics: impl Fn(&str, &str) -> Option<String>) -> Result<(), String> {
    let mut claimed: Vec<&str> = items.iter().filter_map(|i| i.remote.as_ref().map(|r| r.id.as_str())).collect();
    for item in items.iter().filter(|i| i.remote.is_none() && !i.text.trim().is_empty()) {
        if let Some(t) = listed.iter().find(|t| t.text == item.text && !claimed.contains(&t.id.as_str())) {
            claimed.push(&t.id);
            out.pushed.push((item.key, t.clone()));
            continue;
        }
        // Named by the item's key, so a retry after a lost answer finds it already there (412).
        let uid = format!("ripple-{:016x}", item.key);
        let Some(body) = ics(&uid, &item.text) else { continue };
        let href = format!("{}{uid}.ics", out.scope);
        let (status, etag, _) = c.call("PUT", &c.at(&href), &[ICS, ("if-none-match", "*")], &body)?;
        if !ok(status) && status != 412 { return Err(failed(status)) }
        out.pushed.push((item.key, Remote { id: href, etag, text: item.text.clone() }));
    }
    Ok(())
}

/// Writes each item edited here over its calendar object, as `rewrite(ics, text)` changes it;
/// None leaves it. An object gone there, or changed there since it was read (412), waits for the
/// next sync, which reads it afresh.
fn upload_edits(c: &Client, items: &[Item], out: &mut Outcome, rewrite: impl Fn(&str, &str) -> Option<String>) -> Result<(), String> {
    for item in items {
        let Some(r) = item.remote.as_ref().filter(|r| r.text != item.text && r.id.starts_with(&out.scope)) else { continue };
        let Some(path) = server_path(r.id.clone()) else { continue };
        let url = c.at(&path);
        let (status, etag, ics) = c.call("GET", &url, &[], "")?;
        if status == 404 { continue }
        if !ok(status) { return Err(failed(status)) }
        let Some(body) = rewrite(&ics, &item.text) else { continue };
        let mut headers = vec![ICS];
        if !etag.is_empty() { headers.push(("if-match", &etag)) }
        let (status, etag, _) = c.call("PUT", &url, &headers, &body)?;
        if status == 412 { continue }
        if !ok(status) { return Err(failed(status)) }
        out.pushed.push((item.key, Remote { id: r.id.clone(), etag, text: item.text.clone() }));
    }
    Ok(())
}

/// The user's calendar or Tasks list that `want` names and that holds `comp`, which `out` then scopes to.
fn find_list(c: &Client, want: &str, comp: &str, out: &mut Outcome) -> Result<String, String> {
    let home = format!("{}/remote.php/dav/calendars/{}/", c.base, percent_encode(&c.user));
    let (status, _, res) = c.call("PROPFIND", &home, &[XML, ("depth", "1")], LISTS)?;
    if status != 207 { return Err(failed(status)) }
    let calendar = pick_list(&res, want.trim(), comp).ok_or_else(|| match (want.trim(), comp) {
        ("", "VTODO") => "No Nextcloud list holds tasks".to_string(),
        ("", _) => "No Nextcloud calendar holds events".to_string(),
        (name, _) => format!("No Nextcloud list is named {name}"),
    })?;
    out.scope = format!("{}/", calendar.trim_end_matches('/'));
    Ok(calendar)
}

/// Every calendar object `query` matches, as `text` reads it; objects it reads as None are left out.
fn list_objects(c: &Client, calendar: &str, query: &str, text: fn(&str) -> Option<String>) -> Result<Vec<Remote>, String> {
    let (status, _, res) = c.call("REPORT", &c.at(calendar), &[XML, ("depth", "1")], query)?;
    if status != 207 { return Err(failed(status)) }
    Ok(elements(&res, "response").into_iter().filter_map(|response| {
        let first = |name| elements(response, name).first().map(|v| unescape(v)).unwrap_or_default();
        Some(Remote { id: server_path(first("href"))?, etag: first("getetag"), text: text(&first("calendar-data"))? })
    }).collect())
}

/// The list named `want` (by name or path) that holds `comp`. Else, for tasks, the first that holds
/// only tasks, else the first that holds tasks; for events, the first that holds events, past the
/// read-only birthdays calendar.
fn pick_list(xml: &str, want: &str, comp: &str) -> Option<String> {
    let lists: Vec<(String, String, &str)> = elements(xml, "response").into_iter().filter_map(|r| {
        let comps = *elements(r, "supported-calendar-component-set").first()?;
        let href = server_path(unescape(elements(r, "href").first()?))?;
        comps.contains(&format!("\"{comp}\"")).then(|| (href, elements(r, "displayname").first().map(|n| unescape(n)).unwrap_or_default(), comps))
    }).collect();
    let slug = |href: &str| href.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string();
    if !want.is_empty() {
        return lists.into_iter().find(|(href, name, _)| name.eq_ignore_ascii_case(want) || slug(href).eq_ignore_ascii_case(want)).map(|l| l.0);
    }
    let first = match comp {
        "VTODO" => lists.iter().position(|l| !l.2.contains("\"VEVENT\"")).unwrap_or(0),
        _ => lists.iter().position(|l| slug(&l.0) != "contact_birthdays")?,
    };
    lists.into_iter().nth(first).map(|l| l.0)
}

/// The contents of each `<name>` element, whatever its namespace prefix. Enough for WebDAV's
/// multistatus answers; not a general XML parser.
fn elements<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        // Every scan stops at the next '<', so a hostile answer parses in linear time.
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '<')).unwrap_or(rest.len());
        let tag = &rest[..end];
        if tag.is_empty() || tag.rsplit(':').next() != Some(name) { continue }
        let Some(close) = rest.find(['>', '<']) else { break };
        if rest[close..].starts_with('<') { continue }
        if rest[..close].ends_with('/') {
            out.push("");
            continue;
        }
        let body = &rest[close + 1..];
        let Some(stop) = body.find(&format!("</{tag}>")) else { break };
        out.push(&body[..stop]);
        rest = &body[stop..];
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // Look no further than the next '&': a run of them must not rescan the rest each time.
        let entity = rest[1..].find([';', '&']).filter(|&j| rest[1 + j..].starts_with(';')).map(|j| &rest[1..1 + j]).unwrap_or_default();
        let c = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e => match e.strip_prefix('#') {
                Some(n) => match n.strip_prefix(['x', 'X']) { Some(hex) => u32::from_str_radix(hex, 16).ok(), None => n.parse().ok() }.and_then(char::from_u32),
                None => None,
            },
        };
        match c {
            Some(c) => { out.push(c); rest = &rest[entity.len() + 2..] }
            None => { out.push('&'); rest = &rest[1..] }
        }
    }
    out + rest
}

// --- Shelf: files in one Nextcloud Files folder, over WebDAV ---

const FOLDER: &str = r#"<?xml version="1.0"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getcontentlength/><d:getetag/></d:prop></d:propfind>"#;

#[derive(Debug, Default, PartialEq)]
pub struct ShelfOutcome {
    /// The record of the files both sides have now, and of those in `gone`; None when the folder couldn't be read.
    pub synced: Option<Vec<ShelfSynced>>,
    /// Shelf files removed on Nextcloud, so off the Shelf here too.
    pub gone: Vec<PathBuf>,
    /// Files new on Nextcloud, downloaded into the cache folder.
    pub downloaded: Vec<PathBuf>,
    /// Shelf files that aren't on Nextcloud and can't be: folders, and files missing here.
    pub unsynced: Vec<PathBuf>,
    pub error: Option<String>,
}

/// Two-way sync of the Shelf with its Nextcloud folder against `base`, the record of the last
/// sync: a file one side lacks is new on the other, unless the record has it, when it was removed.
/// A Shelf file changed since it synced is sent again; one changed on Nextcloud since (its ETag
/// differs) is fetched again. Changed on both sides, the Shelf's copy wins, as an edit here does
/// for a note. A record the sync never reached (it stopped partway) is kept, so the next sync
/// still knows what was removed.
pub fn sync_shelf(nc: &Nextcloud, files: &[PathBuf], base: &[ShelfSynced], cache: &Path) -> ShelfOutcome {
    let c = Client::new(nc);
    let mut out = ShelfOutcome::default();
    out.error = shelf(&c, &nc.shelf_folder(), files, base, cache, &mut out).unwrap_or_else(Some);
    out
}

/// Ok with a file that was skipped, or Err when the sync stopped partway.
fn shelf(c: &Client, folder: &str, files: &[PathBuf], base: &[ShelfSynced], cache: &Path, out: &mut ShelfOutcome) -> Result<Option<String>, String> {
    let mut url = format!("{}/remote.php/dav/files/{}/", c.base, percent_encode(&c.user));
    let mut made = Vec::new();
    for part in folder.split('/') {
        url = format!("{url}{}/", percent_encode(part));
        made.push(url.clone());
    }
    let (status, _, res) = c.call("PROPFIND", &url, &[XML, ("depth", "1")], FOLDER)?;
    let listing = match status {
        207 => folder_files(&res),
        // Not made yet: each missing level is (405 is one already there).
        404 => {
            for level in made {
                let (status, ..) = c.call("MKCOL", &level, &[], "")?;
                if !ok(status) && status != 405 { return Err(failed(status)) }
            }
            Vec::new()
        }
        s => return Err(failed(s)),
    };
    let listed = |name: &str| listing.iter().any(|f| f.name == name);
    let etag_of = |name: &str| listing.iter().find(|f| f.name == name).map(|f| f.etag.clone()).unwrap_or_default();
    let record = |name: &str, path: &Path, (size, modified): (u64, u64), etag: String| ShelfSynced { remote: format!("{folder}/{name}"), path: path.to_path_buf(), size, modified, etag };
    // The record's files in this folder; one on neither side any more is forgotten.
    let base: Vec<(&str, &ShelfSynced)> = base.iter().filter_map(|e| Some((in_folder(&e.remote, folder)?, e))).filter(|(n, e)| files.contains(&e.path) || listed(n)).collect();
    let synced = out.synced.insert(base.iter().map(|(_, e)| (*e).clone()).collect());
    // Names there that a Shelf file has: the rest are new there.
    let mut claimed: Vec<String> = base.iter().map(|(n, _)| n.to_string()).collect();
    // One file that fails (too big, a name this OS can't save) doesn't hold up the rest; its error still shows.
    let mut skipped = None;
    for (name, e) in &base {
        if !files.contains(&e.path) {
            let (status, ..) = c.call("DELETE", &format!("{url}{}", percent_encode(name)), &[], "")?;
            signed_in(status)?;
            // Still there, so still in the record: the next sync tries again.
            if !ok(status) && status != 404 { skipped.get_or_insert(format!("Couldn't remove {name}: {}", failed(status))); continue }
            synced.retain(|s| s.remote != e.remote);
        } else if !listed(name) {
            // Its record goes when the Island takes it off the Shelf.
            out.gone.push(e.path.clone());
        } else {
            let mine = synced.iter_mut().find(|s| s.remote == e.remote);
            let there = etag_of(name);
            let now = stamp(&e.path);
            // Without a saved ETag (a record from before ETags were kept, or a PUT that gave none),
            // a size other than the one synced still means it changed there.
            let size_there = listing.iter().find(|f| f.name == *name).and_then(|f| f.size);
            let changed_there = if e.etag.is_empty() { size_there.is_some_and(|n| n != e.size) } else { !there.is_empty() && there != e.etag };
            if let Some(now) = now.filter(|s| *s != (e.size, e.modified)) {
                // Changed here, and maybe there too: the Shelf's copy wins.
                match upload(c, &url, name, &e.path)? {
                    Ok(etag) => if let Some(s) = mine { (s.size, s.modified, s.etag) = (now.0, now.1, etag) },
                    Err(m) => { skipped.get_or_insert(m); }
                }
            } else if changed_there && now.is_some() {
                match download(c, &format!("{url}{}", percent_encode(name)), name, &e.path)? {
                    Ok(()) => if let Some(s) = mine { ((s.size, s.modified), s.etag) = (stamp(&e.path).unwrap_or_default(), there) },
                    Err(m) => { skipped.get_or_insert(m); }
                }
            } else if let Some(s) = mine.filter(|s| s.etag.is_empty()) {
                s.etag = there;
            }
        }
    }
    let paired: Vec<&PathBuf> = base.iter().map(|(_, e)| &e.path).collect();
    for path in files.iter().filter(|f| !paired.contains(f)) {
        // The Shelf syncs files only: a folder, or a file missing here, is listed so the Shelf can say so.
        let (Some(now), Some(name)) = (stamp(path), path.file_name().map(|n| n.to_string_lossy().into_owned())) else { out.unsynced.push(path.clone()); continue };
        // A name new on both sides is one file only if the bytes match. Otherwise it is two, so
        // removing one never deletes the other, and this one takes a free name there.
        let size = listing.iter().find(|f| f.name == name).and_then(|f| f.size);
        if !claimed.contains(&name) && size == Some(now.0) && same_file(c, &format!("{url}{}", percent_encode(&name)), path)? {
            synced.push(record(&name, path, now, etag_of(&name)));
            claimed.push(name);
            continue;
        }
        let name = free_name(&name, |n| listed(n) || claimed.iter().any(|c| c == n));
        claimed.push(name.clone());
        match upload(c, &url, &name, path)? {
            Ok(etag) => synced.push(record(&name, path, now, etag)),
            Err(m) => { skipped.get_or_insert(m); }
        }
    }
    for name in listing.iter().map(|f| &f.name).filter(|n| !claimed.contains(n) && savable(n)) {
        // A Shelf file already there is never overwritten: the new one goes in a numbered folder,
        // keeping its name so it still matches Nextcloud's.
        let dir = (1..).map(|i| if i == 1 { cache.to_path_buf() } else { cache.join(i.to_string()) }).find(|d| !d.join(name).exists()).unwrap_or_default();
        let path = dir.join(name);
        if let Err(m) = download(c, &format!("{url}{}", percent_encode(name)), name, &path)? { skipped.get_or_insert(m); continue }
        synced.push(record(name, &path, stamp(&path).unwrap_or_default(), etag_of(name)));
        out.downloaded.push(path);
    }
    Ok(skipped)
}

/// Sends a Shelf file as `name` in the folder at `url`, giving its new ETag (empty when Nextcloud
/// sends none): Ok(Err) when only this file failed.
fn upload(c: &Client, url: &str, name: &str, path: &Path) -> Result<Result<String, String>, String> {
    let Ok(file) = std::fs::File::open(path) else { return Ok(Err(format!("Couldn't read {name}"))) };
    let res = c.transfer("PUT", &format!("{url}{}", percent_encode(name)), file)?;
    let status = res.status().as_u16();
    signed_in(status)?;
    let etag = res.headers().get("etag").and_then(|v| v.to_str().ok()).map(bare_etag).unwrap_or_default();
    Ok(if ok(status) { Ok(etag) } else { Err(format!("Couldn't upload {name}: {}", failed(status))) })
}

/// Fetches the file at `url` (`name` there) to `path`. Written beside it, then renamed over, so a
/// broken download never sits on the Shelf or replaces a file: Ok(Err) when only this file failed.
fn download(c: &Client, url: &str, name: &str, path: &Path) -> Result<Result<(), String>, String> {
    let mut res = c.transfer("GET", url, ())?;
    let status = res.status().as_u16();
    signed_in(status)?;
    if !ok(status) { return Ok(Err(format!("Couldn't download {name}: {}", failed(status)))) }
    let dir = path.parent().unwrap_or(Path::new("."));
    let part = dir.join(format!(".{}.ripple-download", path.file_name().unwrap_or_default().to_string_lossy()));
    let copied = std::fs::create_dir_all(dir).and_then(|_| std::fs::File::create(&part)).and_then(|mut f| std::io::copy(&mut res.body_mut().as_reader(), &mut f)).and_then(|_| std::fs::rename(&part, path));
    if let Err(e) = copied { let _ = std::fs::remove_file(&part); return Ok(Err(format!("Couldn't save {name}: {e}"))) }
    Ok(Ok(()))
}

/// An ETag without its quotes or weak mark, as a PROPFIND and a PUT may each write it differently.
fn bare_etag(etag: &str) -> String { etag.trim().trim_start_matches("W/").trim_matches('"').to_string() }

/// Whether the file at `url` holds the same bytes as `path`.
fn same_file(c: &Client, url: &str, path: &Path) -> Result<bool, String> {
    let mut res = c.transfer("GET", url, ())?;
    signed_in(res.status().as_u16())?;
    Ok(ok(res.status().as_u16()) && std::fs::File::open(path).is_ok_and(|f| same_bytes(res.body_mut().as_reader(), f)))
}

/// A file's size and modified time (ms since 1970); None for a folder or a missing file.
fn stamp(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    Some((m.len(), modified))
}

/// `name`, or the first of `stem (2).ext`, `stem (3).ext`… that isn't `taken`.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let (stem, ext) = name.rfind('.').filter(|&i| i > 0).map_or((name, ""), |i| name.split_at(i));
    std::iter::once(name.to_string()).chain((2..).map(|i| format!("{stem} ({i}){ext}"))).find(|n| !taken(n)).unwrap_or_default()
}

/// Removes what the Shelf's download cache `dir` holds that isn't on the Shelf: downloads that
/// left it and broken downloads. Shelf files inside a folder there (an extracted archive) stay.
/// Call it only while no sync runs, or it takes a download not yet on the Shelf.
pub fn prune_shelf_cache(dir: &Path, shelf: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if shelf.contains(&path) { continue }
        if shelf.iter().any(|f| f.starts_with(&path)) { prune_shelf_cache(&path, shelf); continue }
        let _ = if entry.file_type().is_ok_and(|t| t.is_dir()) { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
    }
}

/// Whether two readers hold the same bytes, read a piece at a time.
fn same_bytes(mut a: impl std::io::Read, mut b: impl std::io::Read) -> bool {
    let (mut x, mut y) = ([0u8; 8192], [0u8; 8192]);
    loop {
        let Ok(n) = a.read(&mut x) else { return false };
        if n == 0 { return b.read(&mut y[..1]).is_ok_and(|m| m == 0) }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] { return false }
    }
}

/// Whether a name from Nextcloud is safe to download as: not one that could leave the cache folder,
/// nor one Windows takes as a device or a stream.
fn savable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    Path::new(name).file_name() == Some(name.as_ref()) && !name.contains(['/', '\\', ':']) && !device
}

/// A file in the Shelf's Nextcloud folder.
struct Listed {
    name: String,
    size: Option<u64>,
    /// Bare (`bare_etag`); empty when the server gave none.
    etag: String,
}

/// The files (not folders) a PROPFIND of a folder lists.
fn folder_files(xml: &str) -> Vec<Listed> {
    elements(xml, "response").into_iter().filter_map(|r| {
        let href = unescape(elements(r, "href").first()?);
        if href.ends_with('/') { return None }
        let name = percent_decode(href.rsplit('/').next()?);
        let size = elements(r, "getcontentlength").first().and_then(|s| s.trim().parse().ok());
        let etag = elements(r, "getetag").first().map(|e| bare_etag(&unescape(e))).unwrap_or_default();
        Some(Listed { name, size, etag })
    }).collect()
}

// --- Calendar events: CalDAV VEVENTs in one of the user's calendars ---

/// Events that end after `since` (a UTC stamp). Older ones drop out of the Calendar tab.
fn events_query(since: &str) -> String {
    format!(r#"<?xml version="1.0"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/><c:calendar-data/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"><c:time-range start="{since}"/></c:comp-filter></c:comp-filter></c:filter></c:calendar-query>"#)
}

fn sync_events(c: &Client, want: &str, items: &[Item], pending: &[String], out: &mut Outcome) -> Result<(), String> {
    let calendar = find_list(c, want, "VEVENT", out)?;
    for href in pending {
        if let Some(path) = server_path(href.clone()) {
            let (status, ..) = c.call("DELETE", &c.at(&path), &[], "")?;
            done_or_gone(status)?;
        }
        out.cleared.push(href.clone());
    }
    let (stamp, since) = (utc_stamp(0), utc_stamp(365));
    let query = events_query(&since);
    let listed = list_objects(c, &calendar, &query, event)?;
    // An event ended before the listed window stays here only: uploaded, the next listing would miss it and drop it.
    let window = crate::date::utc_days_ago(365);
    let listable = |text: &str| event_reaches(text, (window.year, window.month, window.day));
    let stranded = items.iter().any(|i| i.remote.as_ref().is_some_and(|r| r.text != i.text) && event_day(&i.text).is_some() && !listable(&i.text));
    let refused = std::cell::Cell::new(false);
    upload_edits(c, items, out, |ics, text| {
        if !listable(text) { return None }
        let body = edited_event(ics, text);
        if body.is_none() { refused.set(true) }
        body
    })?;
    upload_new(c, items, &listed, out, |uid, text| event_day(text).filter(|_| listable(text)).map(|(day, title)| new_event(uid, day, title, &stamp)))?;
    out.server = Some(list_objects(c, &calendar, &query, event)?);
    // Written there, the next listing would miss it and drop it here, so it isn't: say so.
    if stranded { return Err("An event moved over a year back stays in Ripple only".into()) }
    if refused.get() { return Err("A repeating event moves in Nextcloud only; Ripple renames it but doesn't move it".into()) }
    Ok(())
}

fn utc_stamp(days_ago: i64) -> String {
    let t = crate::date::utc_days_ago(days_ago);
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::testserver::{Response, json as reply, serve};

    fn item(text: &str, key: u64, remote: Option<(&str, &str, &str)>) -> Item {
        Item { text: text.into(), key, remote: remote.map(|(id, etag, text)| Remote { id: id.into(), etag: etag.into(), text: text.into() }) }
    }
    fn remote(id: &str, etag: &str, text: &str) -> Remote { Remote { id: id.into(), etag: etag.into(), text: text.into() } }

    #[test]
    fn undoing_a_removal_calls_off_an_unsent_delete_and_lets_a_sent_one_go() {
        let linked = |c: &mut Config| { c.notes = vec![item("a", 1, Some(("n1", "", "a")))]; c.nextcloud.deleted_notes = vec!["n0".into()] };
        let mut c = Config::default();
        linked(&mut c);
        // Not sent: the delete is dropped and the link kept, so no copy is made.
        let (at, gone) = remove(&mut c, Kind::Notes, 1).unwrap();
        assert_eq!(c.nextcloud.deleted_notes, ["n0", "n1"]);
        restore(&mut c, Kind::Notes, at, gone, false);
        assert_eq!((c.notes[0].remote.is_some(), c.nextcloud.deleted_notes.as_slice()), (true, ["n0".to_string()].as_slice()));
        // Maybe in the running sync: the delete stays and the item uploads afresh.
        let (at, gone) = remove(&mut c, Kind::Notes, 1).unwrap();
        restore(&mut c, Kind::Notes, at, gone, true);
        assert_eq!((c.notes[0].remote.is_none(), c.nextcloud.deleted_notes.len()), (true, 2));
        // Already sent: nothing is pending, the item uploads afresh.
        let mut c = Config::default();
        linked(&mut c);
        let (at, gone) = remove(&mut c, Kind::Notes, 1).unwrap();
        c.nextcloud.deleted_notes.clear();
        restore(&mut c, Kind::Notes, at, gone, false);
        assert!(c.notes[0].remote.is_none());
    }

    #[test]
    fn a_sync_merges_without_losing_edits() {
        let mut items = vec![
            item("unchanged", 1, Some(("a", "1", "unchanged"))),
            item("edited here", 2, Some(("b", "1", "old"))),
            item("gone there", 3, Some(("c", "1", "gone there"))),
            item("edited, gone there", 4, Some(("d", "1", "old"))),
            item("typed during sync", 5, None),
        ];
        let mut pending = vec!["x".to_string(), "y".to_string()];
        let out = Outcome {
            // Item 5 uploaded as it was; item 9 was deleted while it uploaded.
            pushed: vec![(5, remote("e", "1", "typed")), (9, remote("f", "1", "lost"))],
            cleared: vec!["x".into()],
            server: Some(vec![remote("a", "2", "changed there"), remote("b", "2", "also there"), remote("e", "1", "typed"), remote("g", "1", "new there"), remote("y", "1", "deleting")]),
            error: None,
            scope: String::new(),
        };
        apply(&mut items, &mut pending, out);
        let texts: Vec<_> = items.iter().map(|i| (i.text.as_str(), i.remote.as_ref().map(|r| (r.id.as_str(), r.etag.as_str())))).collect();
        assert_eq!(texts, [
            ("changed there", Some(("a", "2"))),
            ("edited here", Some(("b", "1"))),
            ("edited, gone there", None),
            ("typed during sync", Some(("e", "1"))),
            ("new there", Some(("g", "1"))),
        ]);
        assert_eq!(pending, ["y", "f"]);

        // A sync that stopped before reading the server keeps its uploads and removes nothing.
        let mut items = vec![item("kept", 1, Some(("a", "1", "kept"))), item("up", 2, None)];
        apply(&mut items, &mut Vec::new(), Outcome { pushed: vec![(2, remote("b", "1", "up"))], error: Some("x".into()), ..Outcome::default() });
        assert_eq!(items.iter().map(|i| i.remote.as_ref().map(|r| r.id.as_str())).collect::<Vec<_>>(), [Some("a"), Some("b")]);

        // A task synced to another list isn't taken as deleted when this list lacks it.
        let mut items = vec![item("old list", 1, Some(("/cal/tasks/a.ics", "1", "old list"))), item("this list", 2, Some(("/cal/personal/b.ics", "1", "this list")))];
        apply(&mut items, &mut Vec::new(), Outcome { server: Some(Vec::new()), scope: "/cal/personal/".into(), ..Outcome::default() });
        assert_eq!(items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["old list"]);
    }

    #[test]
    fn webdav_answers_parse() {
        let xml = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:href>/dav/cal/personal/</d:href><d:propstat><d:prop><d:displayname>Personal</d:displayname><cal:supported-calendar-component-set><cal:comp name="VEVENT"/><cal:comp name="VTODO"/></cal:supported-calendar-component-set></d:prop></d:propstat></d:response><d:response><d:href>/dav/cal/tasks/</d:href><d:propstat><d:prop><d:displayname>Tasks &amp; more</d:displayname><cal:supported-calendar-component-set><cal:comp name="VTODO"/></cal:supported-calendar-component-set></d:prop></d:propstat></d:response><d:response><d:href>/dav/cal/</d:href><d:propstat><d:prop><d:displayname/></d:prop></d:propstat></d:response></d:multistatus>"#;
        assert_eq!(pick_list(xml, "", "VTODO"), Some("/dav/cal/tasks/".into()));
        assert_eq!(pick_list(xml, "personal", "VTODO"), Some("/dav/cal/personal/".into()));
        assert_eq!(pick_list(xml, "Tasks & more", "VTODO"), Some("/dav/cal/tasks/".into()));
        assert_eq!(pick_list(xml, "nope", "VTODO"), None);
        assert_eq!(pick_list(xml, "", "VEVENT"), Some("/dav/cal/personal/".into()));
        assert_eq!(pick_list(xml, "Tasks & more", "VEVENT"), None, "that list holds no events");
        let birthdays = xml.replace("/dav/cal/personal/", "/dav/cal/contact_birthdays/");
        assert_eq!(pick_list(&birthdays, "", "VEVENT"), None);
        assert_eq!(unescape("a&lt;b&#13;&#x41;&bogus;"), "a<b\rA&bogus;");
        assert_eq!(unescape("&&amp;;&"), "&&;&");
        // Hostile answers that once took quadratic time.
        let start = std::time::Instant::now();
        assert!(elements(&"<x".repeat(100_000), "response").is_empty());
        assert_eq!(elements(&format!("{}/>", "<response ".repeat(20_000)), "response").len(), 1);
        assert_eq!(unescape(&"&".repeat(200_000)).len(), 200_000);
        // Linear takes milliseconds; the old quadratic scan took minutes on these inputs.
        assert!(start.elapsed() < std::time::Duration::from_secs(10), "linear parse took {:?}", start.elapsed());
    }

    #[test]
    fn an_edited_event_is_written_over_its_object() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let base = serve(move |r| {
            log.lock().unwrap().push((r.method.clone(), r.path.clone(), r.body.clone(), r.header("if-match").map(str::to_string)));
            let ok = |status, etag: &str, body: &str| Response { status, headers: vec![("etag".into(), etag.into())], body: body.into() };
            let object = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261120\r\nSUMMARY:Review\r\nDESCRIPTION:Keep me\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
            match (r.method.as_str(), r.path.as_str()) {
                ("PROPFIND", "/remote.php/dav/calendars/me/") => ok(207, "", r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/remote.php/dav/calendars/me/personal/</d:href><d:propstat><d:prop><c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop></d:propstat></d:response></d:multistatus>"#),
                ("GET", "/remote.php/dav/calendars/me/personal/a.ics") => ok(200, "\"1\"", object),
                ("PUT", "/remote.php/dav/calendars/me/personal/a.ics") => ok(204, "\"2\"", ""),
                ("REPORT", _) => ok(207, "", "<d:multistatus xmlns:d=\"DAV:\"/>"),
                _ => ok(500, "", ""),
            }
        });
        let nc = Nextcloud { url: base, user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        let items = [item("2026-11-21 Review, moved", 2, Some(("/remote.php/dav/calendars/me/personal/a.ics", "\"1\"", "2026-11-20 Review")))];
        let out = sync(&nc, Kind::Events, &items, &[], (2026, 1, 1));
        assert_eq!(out.error, None);
        assert_eq!(out.pushed, [(2, remote("/remote.php/dav/calendars/me/personal/a.ics", "\"2\"", "2026-11-21 Review, moved"))]);
        let seen = seen.lock().unwrap();
        let put = seen.iter().find(|r| r.0 == "PUT").unwrap();
        assert_eq!(put.3.as_deref(), Some("\"1\""), "written only over the copy just read");
        assert!(put.2.contains("DESCRIPTION:Keep me") && put.2.contains("DTSTART;VALUE=DATE:20261121") && put.2.contains("SUMMARY:Review\\, moved"));
        assert!(!seen.iter().any(|r| r.0 == "DELETE"));
        drop(seen);
        let old = [item("2001-01-01 Review", 2, Some(("/remote.php/dav/calendars/me/personal/a.ics", "\"1\"", "2026-11-20 Review")))];
        let out = sync(&nc, Kind::Events, &old, &[], (2026, 1, 1));
        assert_eq!(out.error.as_deref(), Some("An event moved over a year back stays in Ripple only"));
        assert!(out.server.is_some() && out.pushed.is_empty(), "the rest of the sync still counts");
    }

    #[test]
    fn events_sync_over_caldav() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let base = serve(move |r| {
            log.lock().unwrap().push((r.method.clone(), r.path.clone(), r.body.clone()));
            let ok = |status, body: &str| Response { status, headers: vec![("etag".into(), "\"e\"".into())], body: body.into() };
            match (r.method.as_str(), r.path.as_str()) {
                ("PROPFIND", "/remote.php/dav/calendars/me/") => ok(207, r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/remote.php/dav/calendars/me/personal/</d:href><d:propstat><d:prop><c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop></d:propstat></d:response></d:multistatus>"#),
                ("DELETE", "/remote.php/dav/calendars/me/personal/old.ics") => ok(204, ""),
                ("PUT", _) => ok(201, ""),
                ("REPORT", "/remote.php/dav/calendars/me/personal/") => ok(207, "<d:multistatus xmlns:d=\"DAV:\" xmlns:cal=\"urn:ietf:params:xml:ns:caldav\"><d:response><d:href>/remote.php/dav/calendars/me/personal/a.ics</d:href><d:propstat><d:prop><d:getetag>&quot;1&quot;</d:getetag><cal:calendar-data>BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;VALUE=DATE:20261120\nSUMMARY:Review\nEND:VEVENT\nEND:VCALENDAR\n</cal:calendar-data></d:prop></d:propstat></d:response></d:multistatus>"),
                _ => ok(500, ""),
            }
        });
        let nc = Nextcloud { url: base, user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        let items = [item("2026-11-19 Launch", 0xcd, None), item("2026-11-20 Review", 2, None), item("2001-01-01 Long ago", 3, None)];
        let out = sync(&nc, Kind::Events, &items, &["/remote.php/dav/calendars/me/personal/old.ics".into()], (2026, 1, 1));
        assert_eq!(out.error, None);
        assert_eq!(out.cleared, ["/remote.php/dav/calendars/me/personal/old.ics"]);
        assert_eq!(out.pushed, [
            (0xcd, remote("/remote.php/dav/calendars/me/personal/ripple-00000000000000cd.ics", "\"e\"", "2026-11-19 Launch")),
            (2, remote("/remote.php/dav/calendars/me/personal/a.ics", "\"1\"", "2026-11-20 Review")),
        ]);
        let seen = seen.lock().unwrap();
        let puts: Vec<_> = seen.iter().filter(|r| r.0 == "PUT").collect();
        assert_eq!(puts.len(), 1, "the matching event was claimed, not uploaded again, and the old one stays local");
        assert!(puts[0].2.contains("DTSTART;VALUE=DATE:20261119") && puts[0].2.contains("SUMMARY:Launch"));
        assert!(seen.iter().any(|r| r.0 == "REPORT" && r.2.contains("<c:time-range start=\"")));
    }

    #[test]
    fn shelf_syncs_with_a_files_folder() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let dir = "/remote.php/dav/files/me/Ripple%20Shelf/";
        // The folder on Nextcloud: encoded names and their bytes.
        let there: Vec<(String, String)> = [("kept.txt", "kept.txt"), ("their%20file.txt", "hello"), ("dropped.txt", "d"), ("%2E%2E%2Fevil", "x"), ("clash.txt", "theirs"), ("a%3Ab", "x"), ("nul.txt", "x"), ("COM1", "x"), ("twin.txt", "twin.txt"), ("same.txt", "SAME.TXT"), ("edited.txt", "old")]
            .map(|(n, b)| (n.to_string(), b.to_string())).into();
        let there = Arc::new(Mutex::new(there));
        let base = serve(move |r| {
            log.lock().unwrap().push((r.method.clone(), r.path.clone(), r.body.clone()));
            let res = |status, body: String| Response { status, headers: vec![], body };
            let mut there = there.lock().unwrap();
            let name = r.path.strip_prefix(dir).unwrap_or_default().to_string();
            // Each file's ETag is its bytes.
            let file = |(n, b): &(String, String)| format!("<d:response><d:href>{dir}{n}</d:href><d:propstat><d:prop><d:getcontentlength>{}</d:getcontentlength><d:getetag>&quot;{b}&quot;</d:getetag></d:prop></d:propstat></d:response>", b.len());
            match r.method.as_str() {
                "PROPFIND" if r.path == dir => res(207, format!("<d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>{dir}</d:href></d:response>{}<d:response><d:href>{dir}sub/</d:href></d:response></d:multistatus>", there.iter().map(file).collect::<String>())),
                "PROPFIND" => res(404, String::new()),
                "GET" => there.iter().find(|(n, _)| *n == name).map_or(res(404, String::new()), |(_, b)| res(200, b.clone())),
                "PUT" if name == "big.txt" => res(507, String::new()),
                "PUT" => { there.retain(|(n, _)| *n != name); there.push((name, r.body.clone())); Response { status: 201, headers: vec![("etag".into(), format!("\"{}\"", r.body))], body: String::new() } }
                "DELETE" => { there.retain(|(n, _)| *n != name); res(204, String::new()) }
                "MKCOL" => res(201, String::new()),
                _ => res(500, String::new()),
            }
        });
        let nc = Nextcloud { url: base, user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        let tmp = std::env::temp_dir().join(format!("ripple-shelf-{}", std::process::id()));
        let (t, cache) = (|n: &str| tmp.join(n), tmp.join("cache"));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::create_dir_all(t("sub")).unwrap();
        // A Shelf file already in the cache: the new download goes beside it.
        std::fs::write(cache.join("their file.txt"), "kept").unwrap();
        let names = ["big.txt", "kept.txt", "mine.txt", "old.txt", "clash.txt", "twin.txt", "same.txt", "edited.txt", "sub/mine.txt"];
        for name in names { std::fs::write(t(name), name).unwrap() }
        let rec = |name: &str, path: PathBuf| {
            let (size, modified) = stamp(&path).unwrap_or_default();
            ShelfSynced { remote: format!("Ripple Shelf/{name}"), path, size, modified, etag: String::new() }
        };
        // dropped.txt left the Shelf here and old.txt left Nextcloud since the last sync; edited.txt
        // changed here; forgotten.txt is on neither side.
        let base = [rec("dropped.txt", t("dropped.txt")), rec("old.txt", t("old.txt")), rec("kept.txt", t("kept.txt")), ShelfSynced { size: 0, ..rec("edited.txt", t("edited.txt")) }, rec("forgotten.txt", t("forgotten.txt"))];
        // The server has no room for big.txt: it's skipped, and the rest still syncs. Its clash.txt
        // and same.txt (same size, other bytes) are other files: each side's is kept, the Shelf's
        // under a free name there. twin.txt has the same bytes there, so it is that file. The two
        // mine.txt are two files there too.
        let files = names.map(t);
        let out = sync_shelf(&nc, &files, &base, &cache);
        assert_eq!(out.error.as_deref(), Some("Couldn't upload big.txt: Nextcloud answered 507"));
        let pairs = |s: &[ShelfSynced]| s.iter().map(|e| (e.remote.strip_prefix("Ripple Shelf/").unwrap().to_string(), e.path.clone())).collect::<Vec<_>>();
        let p = |n: &str, path: PathBuf| (n.to_string(), path);
        let synced = out.synced.unwrap();
        assert_eq!(pairs(&synced), [
            p("old.txt", t("old.txt")), p("kept.txt", t("kept.txt")), p("edited.txt", t("edited.txt")),
            p("mine.txt", t("mine.txt")), p("clash (2).txt", t("clash.txt")), p("twin.txt", t("twin.txt")), p("same (2).txt", t("same.txt")), p("mine (2).txt", t("sub/mine.txt")),
            p("their file.txt", cache.join("2").join("their file.txt")), p("clash.txt", cache.join("clash.txt")), p("same.txt", cache.join("same.txt")),
        ]);
        assert_eq!(synced[2], ShelfSynced { etag: "edited.txt".into(), ..rec("edited.txt", t("edited.txt")) }, "the edit sent, its record is up to date");
        assert_eq!(synced[1].etag, "kept.txt", "a record from before ETags takes the one there");
        assert_eq!(out.gone, [t("old.txt")]);
        assert_eq!(out.downloaded, [cache.join("2").join("their file.txt"), cache.join("clash.txt"), cache.join("same.txt")]);
        assert_eq!(std::fs::read_to_string(&out.downloaded[0]).unwrap(), "hello");
        assert_eq!(std::fs::read_to_string(cache.join("their file.txt")).unwrap(), "kept");
        let sent = |seen: &Mutex<Vec<(String, String, String)>>| {
            let seen = std::mem::take(&mut *seen.lock().unwrap());
            seen.into_iter().filter(|r| r.0 == "PUT" || r.0 == "DELETE").map(|r| (r.0, r.1.strip_prefix(dir).map(percent_decode).unwrap_or_default(), r.2)).collect::<Vec<_>>()
        };
        let s = |m: &str, n: &str, b: &str| (m.to_string(), n.to_string(), b.to_string());
        assert_eq!(sent(&seen), [s("DELETE", "dropped.txt", ""), s("PUT", "edited.txt", "edited.txt"), s("PUT", "big.txt", "big.txt"), s("PUT", "mine.txt", "mine.txt"), s("PUT", "clash (2).txt", "clash.txt"), s("PUT", "same (2).txt", "same.txt"), s("PUT", "mine (2).txt", "sub/mine.txt")]);
        // Next time, as the Island leaves it: only big.txt, still new, and mine.txt, edited since, are sent.
        std::fs::write(t("mine.txt"), "mine, edited").unwrap();
        let files: Vec<PathBuf> = files.into_iter().filter(|f| *f != t("old.txt")).chain(out.downloaded).collect();
        let base: Vec<ShelfSynced> = synced.into_iter().filter(|e| e.path != t("old.txt")).collect();
        let out = sync_shelf(&nc, &files, &base, &cache);
        assert_eq!((out.gone, out.downloaded), (Vec::new(), Vec::new()));
        assert_eq!(pairs(&out.synced.unwrap()), pairs(&base));
        assert_eq!(sent(&seen), [s("PUT", "mine.txt", "mine, edited"), s("PUT", "big.txt", "big.txt")]);
        // A folder not made yet is made, level by level, and counts as empty.
        let out = sync_shelf(&Nextcloud { shelf_folder: "/A/../B/".into(), ..nc.clone() }, &[], &[], &cache);
        assert_eq!((out.error, out.synced), (None, Some(Vec::new())));
        let made: Vec<_> = seen.lock().unwrap().iter().filter(|r| r.0 == "MKCOL").map(|r| r.1.clone()).collect();
        assert_eq!(made, ["/remote.php/dav/files/me/A/", "/remote.php/dav/files/me/A/B/"], "'..' is dropped, not followed");
        // A delete refused stops the sync; x.txt's record, not resolved, stays, and gone.txt, on
        // neither side any more, is forgotten: a new gone.txt there later isn't taken as removed here.
        let base = serve(move |r| match r.method.as_str() {
            "PROPFIND" => Response { status: 207, headers: vec![], body: format!("<d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>{dir}x.txt</d:href></d:response></d:multistatus>") },
            _ => Response { status: 401, headers: vec![], body: String::new() },
        });
        let nc = Nextcloud { url: base, user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        let out = sync_shelf(&nc, &[t("old.txt")], &[rec("old.txt", t("old.txt")), rec("x.txt", t("x.txt")), rec("gone.txt", t("gone.txt"))], &cache);
        assert_eq!(out.error.as_deref(), Some("Nextcloud refused the user or app password"));
        assert_eq!((pairs(&out.synced.unwrap()), out.gone), (vec![p("old.txt", t("old.txt")), p("x.txt", t("x.txt"))], vec![t("old.txt")]));
        let names = ["a:b", "nul.txt", "COM1", "con", "COM", "console.log", "..", "../x"];
        assert_eq!(names.map(savable), [false, false, false, false, true, true, false, false], "devices, streams and '..' aren't downloaded");
        assert_eq!(["a.txt", "a", ".env", "a.tar.gz"].map(|n| free_name(n, |n| !n.contains('3'))), ["a (3).txt", "a (3)", ".env (3)", "a.tar (3).gz"]);
        let folder = |f: &str| Nextcloud { shelf_folder: f.into(), ..Nextcloud::default() }.shelf_folder();
        assert_eq!([folder(""), folder(".."), folder(" /./ "), folder("/A/../ B /")], ["Ripple Shelf", "Ripple Shelf", "Ripple Shelf", "A/B"]);
        assert_eq!([in_folder("A/x", "A"), in_folder("A/B/x", "A"), in_folder("AB/x", "A")], [Some("x"), None, None]);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn shelf_fetches_files_changed_on_nextcloud_and_lists_what_cannot_sync() {
        let dir = "/remote.php/dav/files/me/Ripple%20Shelf/";
        let there: Vec<(String, String)> = [("theirs.txt", "v2"), ("both.txt", "theirs v2"), ("legacy.txt", "v2"), ("grown.txt", "v1 longer")].map(|(n, b)| (n.to_string(), b.to_string())).into();
        let there = Arc::new(Mutex::new(there));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (files_there, log) = (there.clone(), seen.clone());
        let base = serve(move |r| {
            let mut there = files_there.lock().unwrap();
            let name = r.path.strip_prefix(dir).map(percent_decode).unwrap_or_default();
            log.lock().unwrap().push((r.method.clone(), name.clone()));
            let res = |status, headers, body: String| Response { status, headers, body };
            // A weak ETag in the listing, a strong one from a PUT: the same tag either way.
            let file = |(n, b): &(String, String)| format!("<d:response><d:href>{dir}{n}</d:href><d:propstat><d:prop><d:getcontentlength>{}</d:getcontentlength><d:getetag>W/&quot;{b}&quot;</d:getetag></d:prop></d:propstat></d:response>", b.len());
            match r.method.as_str() {
                "PROPFIND" => res(207, vec![], format!("<d:multistatus xmlns:d=\"DAV:\">{}</d:multistatus>", there.iter().map(file).collect::<String>())),
                "GET" => there.iter().find(|(n, _)| *n == name).map_or(res(404, vec![], String::new()), |(_, b)| res(200, vec![], b.clone())),
                "PUT" => { there.retain(|(n, _)| *n != name); there.push((name, r.body.clone())); res(201, vec![("etag".into(), format!("\"{}\"", r.body))], String::new()) }
                _ => res(500, vec![], String::new()),
            }
        });
        let nc = Nextcloud { url: base, user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        let tmp = std::env::temp_dir().join(format!("ripple-shelf-etag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let t = |n: &str| tmp.join(n);
        std::fs::create_dir_all(t("folder")).unwrap();
        for (n, b) in [("theirs.txt", "v1"), ("both.txt", "mine v2"), ("legacy.txt", "v1"), ("grown.txt", "v1")] { std::fs::write(t(n), b).unwrap() }
        let rec = |name: &str, etag: &str| {
            let (size, modified) = stamp(&t(name)).unwrap();
            ShelfSynced { remote: format!("Ripple Shelf/{name}"), path: t(name), size, modified, etag: etag.into() }
        };
        // Since the last sync theirs.txt changed there; both.txt changed on both sides; legacy.txt
        // was recorded before ETags were kept, and so was grown.txt, which since grew there.
        let base = vec![rec("theirs.txt", "v1"), ShelfSynced { size: 0, ..rec("both.txt", "theirs v1") }, rec("legacy.txt", ""), rec("grown.txt", "")];
        let files = ["theirs.txt", "both.txt", "legacy.txt", "grown.txt", "folder", "missing.txt"].map(t);
        let out = sync_shelf(&nc, &files, &base, &tmp.join("cache"));
        assert_eq!(out.error, None);
        assert_eq!(out.unsynced, [t("folder"), t("missing.txt")], "a folder and a missing file are listed, not skipped quietly");
        let read = |n: &str| std::fs::read_to_string(t(n)).unwrap();
        assert_eq!([read("theirs.txt"), read("both.txt"), read("legacy.txt"), read("grown.txt")], ["v2", "mine v2", "v1", "v1 longer"], "a record without an ETag is fetched when the size there differs");
        assert!(there.lock().unwrap().contains(&("both.txt".into(), "mine v2".into())), "changed on both sides, the Shelf's copy wins");
        let synced = out.synced.unwrap();
        assert_eq!(synced.iter().map(|e| e.etag.as_str()).collect::<Vec<_>>(), ["v2", "mine v2", "v2", "v1 longer"]);
        assert_eq!(synced[0], rec("theirs.txt", "v2"), "the fetched file's record is up to date");
        assert!(!std::fs::read_dir(&tmp).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".ripple-download")));
        let sent = |seen: &Mutex<Vec<(String, String)>>| std::mem::take(&mut *seen.lock().unwrap()).into_iter().filter(|r| r.0 != "PROPFIND").collect::<Vec<_>>();
        let r = |m: &str, n: &str| (m.to_string(), n.to_string());
        assert_eq!(sent(&seen), [r("GET", "theirs.txt"), r("PUT", "both.txt"), r("GET", "grown.txt")]);
        // Nothing changed since: nothing moves.
        let out = sync_shelf(&nc, &files, &synced, &tmp.join("cache"));
        assert_eq!((out.error, out.synced.unwrap()), (None, synced));
        assert_eq!(sent(&seen), []);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn the_shelf_cache_holds_only_shelf_files() {
        let cache = std::env::temp_dir().join(format!("ripple-shelf-cache-{}", std::process::id()));
        let names = ["on.txt", "off.txt", "2/off.txt", "3/on.txt", "3/off.txt", ".on.txt.ripple-download", "out/in.txt", "out/off.txt"];
        for n in names {
            std::fs::create_dir_all(cache.join(n).parent().unwrap()).unwrap();
            std::fs::write(cache.join(n), n).unwrap();
        }
        // out/ is on the Shelf as a folder (an extracted archive): all of it stays.
        prune_shelf_cache(&cache, &["on.txt", "3/on.txt", "out"].map(|n| cache.join(n)));
        assert_eq!(names.map(|n| cache.join(n).exists()), [true, false, false, true, false, false, true, true]);
        assert!(!cache.join("2").exists());
        std::fs::remove_dir_all(&cache).ok();
    }

    #[test]
    fn notes_sync_with_the_notes_api() {
        // Note 1 is on the server; 2 was deleted here; 3 changed there since the last sync.
        let notes = Arc::new(Mutex::new(vec![json!({"id": 1, "etag": "e1", "content": "Server", "modified": 5}), json!({"id": 3, "etag": "new", "content": "Theirs", "modified": 9})]));
        let state = notes.clone();
        let base = serve(move |r| {
            if r.header("authorization") != Some("Basic bWU6cHc=") { return reply(401, json!({})) }
            let mut notes = state.lock().unwrap();
            let body: Value = serde_json::from_str(&r.body).unwrap_or_default();
            match (r.method.as_str(), r.path.trim_start_matches("/nc/index.php/apps/notes/api/v1/notes")) {
                ("GET", "") => reply(200, Value::Array(notes.clone())),
                ("POST", "") => {
                    let note = json!({"id": 10 + notes.len(), "etag": "p", "content": body["content"], "modified": 1});
                    notes.push(note.clone());
                    reply(200, note)
                }
                ("DELETE", "/2") => reply(200, json!({})),
                ("PUT", "/3") if r.header("if-match") != Some("\"new\"") => reply(412, json!({})),
                _ => Response { status: 500, headers: vec![], body: String::new() },
            }
        });
        let nc = Nextcloud { url: format!("{base}/nc/"), user: "me".into(), password: "pw".into(), ..Nextcloud::default() };
        // Item 6 matches note 1, unclaimed: it takes that note rather than uploading a copy.
        let items = [item("Mine", 7, Some(("3", "old", "Before"))), item("Local", 8, None), item("  ", 9, None), item("Server", 6, None)];
        let out = sync(&nc, Kind::Notes, &items, &["2".into()], (2026, 1, 1));
        assert_eq!(out.error, None);
        assert_eq!(out.cleared, ["2"]);
        assert_eq!(out.pushed, [(7, remote("12", "p", "Mine")), (8, remote("13", "p", "Local")), (6, remote("1", "e1", "Server"))], "the conflicting edit became a new note");
        assert_eq!(out.server.unwrap().iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["Theirs", "Server", "Mine", "Local"]);
        // A failure partway keeps what was uploaded, so the next sync doesn't upload it twice.
        let partial = sync(&nc, Kind::Notes, &[item("Uploads", 1, None), item("Fails", 2, Some(("99", "e", "old")))], &[], (2026, 1, 1));
        assert_eq!((partial.pushed.len(), partial.server, partial.error.as_deref()), (1, None, Some("Nextcloud answered 500")));
        let wrong = Nextcloud { password: "no".into(), ..nc };
        assert_eq!(sync(&wrong, Kind::Notes, &[], &[], (2026, 1, 1)).error.as_deref(), Some("Nextcloud refused the user or app password"));
    }

    #[test]
    fn tasks_sync_over_caldav() {
        let puts = Arc::new(Mutex::new(Vec::new()));
        let seen = puts.clone();
        let base = serve(move |r| {
            let ok = |status, body: &str| Response { status, headers: vec![("etag".into(), "\"t\"".into())], body: body.into() };
            match (r.method.as_str(), r.path.as_str()) {
                ("PROPFIND", "/remote.php/dav/calendars/me%40x/") if r.header("depth") == Some("1") => ok(207, r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/remote.php/dav/calendars/me%40x/todo/</d:href><d:propstat><d:prop><c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set></d:prop></d:propstat></d:response></d:multistatus>"#),
                ("GET", "/remote.php/dav/calendars/me%40x/todo/done.ics") => ok(200, "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nSUMMARY:Done\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"),
                ("PUT", path) => { seen.lock().unwrap().push((path.to_string(), r.header("if-match").map(str::to_string), r.body.clone())); ok(201, "") }
                ("REPORT", "/remote.php/dav/calendars/me%40x/todo/") => ok(207, "<d:multistatus xmlns:d=\"DAV:\" xmlns:cal=\"urn:ietf:params:xml:ns:caldav\"><d:response><d:href>/remote.php/dav/calendars/me%40x/todo/a.ics</d:href><d:propstat><d:prop><d:getetag>&quot;1&quot;</d:getetag><cal:calendar-data>BEGIN:VCALENDAR&#13;\nBEGIN:VTODO&#13;\nSUMMARY:Water &amp; plants&#13;\nEND:VTODO&#13;\nEND:VCALENDAR&#13;\n</cal:calendar-data></d:prop></d:propstat></d:response></d:multistatus>"),
                _ => ok(500, ""),
            }
        });
        let nc = Nextcloud { url: base, user: "me@x".into(), password: "pw".into(), ..Nextcloud::default() };
        // "Water & plants" is already there, unclaimed: it takes that task rather than uploading a copy.
        let items = [item("New one", 0xab, None), item("Synced", 2, Some(("/remote.php/dav/calendars/me%40x/todo/b.ics", "\"1\"", "Synced"))), item("Water & plants", 3, None)];
        // An href on another host is dropped, never sent the password.
        let out = sync(&nc, Kind::Tasks, &items, &["/remote.php/dav/calendars/me%40x/todo/done.ics".into(), "https://evil.example/x.ics".into()], (2026, 1, 1));
        assert_eq!(out.error, None);
        assert_eq!(out.cleared, ["/remote.php/dav/calendars/me%40x/todo/done.ics", "https://evil.example/x.ics"]);
        assert_eq!(out.pushed, [
            (0xab, remote("/remote.php/dav/calendars/me%40x/todo/ripple-00000000000000ab.ics", "\"t\"", "New one")),
            (3, remote("/remote.php/dav/calendars/me%40x/todo/a.ics", "\"1\"", "Water & plants")),
        ]);
        assert_eq!(out.server.unwrap(), [remote("/remote.php/dav/calendars/me%40x/todo/a.ics", "\"1\"", "Water & plants")]);
        let puts = puts.lock().unwrap();
        assert_eq!((puts[0].0.as_str(), puts[0].1.as_deref()), ("/remote.php/dav/calendars/me%40x/todo/done.ics", Some("\"t\"")));
        assert!(puts[0].2.contains("STATUS:COMPLETED"));
        assert!(puts[1].2.contains("SUMMARY:New one") && puts[1].2.contains("UID:ripple-00000000000000ab"));
        assert_eq!(puts.len(), 2, "the claimed task was not uploaded");
    }
}
