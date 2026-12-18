//! Fetch a complete open list: the merge needs absence to distinguish deletions from unchanged tasks.
use serde_json::{Value, json};

use super::{Api, Google, TOKEN, field, percent_encode};
use crate::config::{Item, Remote};
use crate::sync::{Outcome, TaskCaps, TaskSource};
use crate::task::{Date, Task};

const TASKS: &str = "https://tasks.googleapis.com/tasks/v1";

fn trailer(task: &Task) -> String {
    let mut parts = Vec::new();
    if task.priority > 0 { parts.push("!".repeat(task.priority.into())) }
    if let Some((_, Some((h, m)))) = task.due { parts.push(format!("{h:02}:{m:02}")) }
    if let Some(every) = task.every {
        let day = task.clipped_day().map(|d| format!("@{d}")).unwrap_or_default();
        parts.push(format!("every:{}{day}", every.name()));
    }
    if parts.is_empty() { String::new() } else { format!("Ripple: {}", parts.join(" ")) }
}

/// Only consume a final line in Ripple's own format. A user's "Ripple: call Joe" is ordinary text.
fn decode(row: &Value, today: Date) -> (Task, &str) {
    let title = row["title"].as_str().unwrap_or_default();
    let notes = row["notes"].as_str().unwrap_or_default();
    let due = row["due"].as_str().and_then(|s| s.get(..10)).and_then(crate::date::parse_ymd);
    let plain = Task { title: title.into(), due: due.map(|d| (d, None)), ..Default::default() };
    let (body, last) = notes.rsplit_once('\n').unwrap_or(("", notes));
    let Some(fields) = last.strip_prefix("Ripple: ") else { return (plain, notes) };
    let mut words = Vec::new();
    let mut time = String::new();
    for word in fields.split_whitespace() {
        if word.as_bytes().get(2) == Some(&b':') { time = format!("T{word}") }
        else { words.push(word) }
    }
    // Validate a trailer even after the user clears the due date in Google.
    let (y, m, d) = due.unwrap_or((2001, 2, 28));
    let mut task = Task::parse(&format!("{} due:{y:04}-{m:02}-{d:02}{time}", words.join(" ")), today);
    if trailer(&task) != last { return (plain, notes) }
    if due.is_none() { task.due = None }
    task.title = title.into();
    (task, body)
}

fn encode(task: &Task, body: &str) -> Value {
    let line = trailer(task);
    let notes = [body, &line].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let due = task.due.map(|((y,m,d),_)| format!("{y:04}-{m:02}-{d:02}T00:00:00.000Z"));
    json!({"title":task.title, "notes":notes, "due":due})
}

fn remote(row: &Value, scope: &str, today: Date) -> Result<Remote, String> {
    Ok(Remote { id: format!("{scope}{}", percent_encode(field(row, "id")?)), etag: field(row, "etag")?.into(), text: decode(row, today).0.to_string() })
}

impl TaskSource for Google {
    fn task_caps(&self) -> TaskCaps { TaskCaps { priority: false, due_time: false, repeat: false, subtasks: true } }

    fn tasks(&self, items: &[Item], pending: &[String], today: Date) -> Outcome {
        Api::new(self, TASKS, TOKEN).tasks(items, pending, today)
    }
}

impl Api<'_> {
    pub(super) fn tasks(&self, items: &[Item], pending: &[String], today: Date) -> Outcome {
        let mut out = Outcome::default();
        out.error = self.sync_tasks(items, pending, today, &mut out).err();
        out
    }

    fn sync_tasks(&self, items: &[Item], pending: &[String], today: Date, out: &mut Outcome) -> Result<(), String> {
        let lists = self.pages("/users/@me/lists?maxResults=100", "items")?;
        let list = lists.iter().find(|l| self.account.list.is_empty() || l["title"] == self.account.list)
            .ok_or("No matching Google Tasks list")?;
        let path = format!("/lists/{}/tasks", percent_encode(field(list, "id")?));
        out.scope = format!("{path}/");
        let rows = self.pages(&format!("{path}?maxResults=100&showCompleted=false&showHidden=false"), "items")?;
        let mut server = Vec::new();
        for row in rows {
            if row["deleted"] != true && row["status"] != "completed" {
                server.push((remote(&row, &out.scope, today)?, row));
            }
        }
        for id in pending {
            // A completion may still belong to the previously selected list.
            if id.starts_with("/lists/") {
                let existing = server.iter().find(|(r, _)| &r.id == id);
                let etag = if id.starts_with(&out.scope) { existing.map(|(r, _)| r.etag.clone()) }
                else {
                    let res = self.request("GET", &format!("{}{id}", self.base), &[], &[])?;
                    if res.status().as_u16() == 404 { None } else { Some(field(&super::response(res)?, "etag")?.to_string()) }
                };
                if let Some(tag) = etag {
                    self.json("PATCH", id, &json!({"status":"completed"}), Some(&tag))?;
                    server.retain(|(r, _)| &r.id != id);
                }
            }
            out.cleared.push(id.clone());
        }
        let mut claimed: Vec<_> = items.iter().filter_map(|i| i.remote.as_ref().map(|r| r.id.clone())).collect();
        for item in items {
            let task = Task::parse(&item.text, today);
            let row = if let Some(old) = &item.remote {
                if item.text == old.text || !old.id.starts_with(&out.scope) { continue }
                let Some((current, row)) = server.iter().find(|(r, _)| r.id == old.id) else { continue };
                let (_, notes) = decode(row, today);
                self.json("PATCH", &current.id, &encode(&task, notes), Some(&current.etag))?
            } else if let Some((_, row)) = server.iter().find(|(r, _)| !claimed.contains(&r.id) && r.text == task.to_string()) {
                // Adopt a previous insert whose response was lost.
                row.clone()
            } else {
                self.json("POST", &path, &encode(&task, ""), None)?
            };
            let mut saved = remote(&row, &out.scope, today)?;
            claimed.push(saved.id.clone());
            server.retain(|(r, _)| r.id != saved.id);
            server.push((saved.clone(), row));
            saved.text = item.text.clone();
            out.pushed.push((item.key, saved));
        }
        out.server = Some(server.into_iter().map(|(r, _)| r).collect());
        Ok(())
    }
}
