//! Merge a provider snapshot with local changes, including edits made during a sync.
pub mod google;

use std::path::{Path, PathBuf};
use crate::config::{Account, Config, Item, Remote, ShelfSynced, Binding};

/// Native fields the source can represent without a notes trailer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskCaps {
    pub priority: bool,
    pub due_time: bool,
    pub repeat: bool,
    pub subtasks: bool,
}

pub trait TaskSource {
    fn task_caps(&self) -> TaskCaps;
    fn tasks(&self, items: &[Item], pending: &[String], today: crate::task::Date) -> Outcome;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileCaps {
    pub duplicate_names: bool,
    pub trash: bool,
}

pub trait FileStore {
    fn file_caps(&self) -> FileCaps;
    fn files(&self, files: &[PathBuf], base: &[ShelfSynced], cache: &Path) -> ShelfOutcome;
}

impl Account {
    pub fn provider(&self) -> &'static str {
        match self { Account::Nextcloud(_) => "Nextcloud", Account::Google(g) => g.service.label() }
    }

    pub fn identity(&self) -> String {
        match self { Account::Nextcloud(nc) => nc.account(), Account::Google(g) => format!("google:{}", g.subject) }
    }

    pub fn enabled(&self) -> bool {
        match self { Account::Nextcloud(nc) => nc.enabled(), Account::Google(g) => g.connected() }
    }

    pub fn task_source(&self) -> Option<&dyn TaskSource> {
        match self { Account::Nextcloud(nc) => Some(nc), Account::Google(g) if g.service == google::Service::Tasks => Some(g), _ => None }
    }

    pub fn file_store(&self) -> Option<&dyn FileStore> {
        match self { Account::Nextcloud(nc) => Some(nc), Account::Google(g) if g.service == google::Service::Drive => Some(g), _ => None }
    }

    pub fn sync_items(&self, kind: Kind, items: &[Item], pending: &[String], today: crate::task::Date) -> Outcome {
        match (kind, self) {
            (Kind::Tasks, _) => self.task_source().map(|source| source.tasks(items, pending, today)).unwrap_or_else(|| Outcome { error: Some("Unsupported task source".into()), ..Default::default() }),
            (_, Account::Google(_)) => Outcome { error: Some("Unsupported Google service".into()), ..Default::default() },
            (_, Account::Nextcloud(nc)) => crate::nextcloud::sync(nc, kind, items, pending, today),
        }
    }
}

impl Config {
    pub fn shelf_account(&self) -> Option<&Account> { self.accounts.get(self.sync.shelf.account) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Notes = 0,
    Tasks = 1,
    Events = 2,
}

impl Kind {
    pub fn account(self, c: &Config) -> Option<&Account> { c.accounts.get(self.binding(c).account) }

    pub fn binding(self, c: &Config) -> &Binding {
        match self {
            Kind::Notes => &c.sync.notes,
            Kind::Tasks => &c.sync.tasks,
            Kind::Events => &c.sync.calendar,
        }
    }

    pub const ALL: [Kind; 3] = [Kind::Notes, Kind::Tasks, Kind::Events];

    /// The kind's items, and what the server is still to hear of: deletes (notes, events) or
    /// completions (tasks), by remote id.
    pub fn lists(self, c: &mut Config) -> (&mut Vec<Item>, &mut Vec<String>) {
        match self {
            Kind::Notes => (&mut c.notes, &mut c.sync.notes.pending),
            Kind::Tasks => (&mut c.tasks, &mut c.sync.tasks.pending),
            Kind::Events => (&mut c.events, &mut c.sync.calendar.pending),
        }
    }
}

/// Takes an item out, and where it sat; one the server has goes there too on the next sync
/// (a task is marked done).
pub fn remove(c: &mut Config, kind: Kind, key: u64) -> Option<(usize, Item)> {
    let (items, pending) = kind.lists(c);
    let i = items.iter().position(|item| item.key == key)?;
    let item = items.remove(i);
    if let Some(r) = &item.remote { pending.push(r.id.clone()) }
    Some((i, item))
}

/// Puts a removed item back at `at`. A removal not yet sent is called off and the item keeps its
/// server link. One sent, or maybe in the sync running now, goes through, and the item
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
    /// What each uploaded item now is on the server, by item key.
    pub pushed: Vec<(u64, Remote)>,
    /// Pending deletes (notes, events) or completions (tasks) that went through.
    pub cleared: Vec<String>,
    /// Everything the server has, after the uploads; None when the sync stopped before reading it.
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
        // Changed here since the last sync: the next sync uploads it, so the server's copy doesn't win.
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

/// A successful account switch invalidates only this kind's links.
pub fn adopt(c: &mut Config, kind: Kind, account: &str) {
    if kind.binding(c).synced_with == account { return }
    let (items, pending) = kind.lists(c);
    for i in items { i.remote = None }
    pending.clear();
    let binding = match kind {
        Kind::Notes => &mut c.sync.notes,
        Kind::Tasks => &mut c.sync.tasks,
        Kind::Events => &mut c.sync.calendar,
    };
    binding.synced_with = account.into();
}

#[derive(Debug, Default, PartialEq)]
pub struct ShelfOutcome {
    pub folder_id: Option<String>,
    /// The record of the files both sides have now, and of those in `gone`; None when the folder couldn't be read.
    pub synced: Option<Vec<ShelfSynced>>,
    /// Shelf files removed on the server, so off the Shelf here too.
    pub gone: Vec<PathBuf>,
    /// Files new on the server, downloaded into the cache folder.
    pub downloaded: Vec<PathBuf>,
    /// Shelf files that aren't on the server and can't be: folders, and files missing here.
    pub unsynced: Vec<PathBuf>,
    pub error: Option<String>,
}

/// A file's size and modified time (ms since 1970); None for a folder or a missing file.
pub(crate) fn stamp(path: &Path) -> Option<(u64, u64)> {
    let m = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    Some((m.len(), modified))
}

/// `name`, or the first of `stem (2).ext`, `stem (3).ext`… that isn't `taken`.
pub(crate) fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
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

/// Whether a name from the server is safe to download as: not one that could leave the cache folder,
/// nor one Windows takes as a device or a stream.
pub(crate) fn savable(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    Path::new(name).file_name() == Some(name.as_ref()) && !name.contains(['/', '\\', ':']) && !device
}

/// Whether two readers hold the same bytes, read a piece at a time.
pub(crate) fn same_bytes(mut a: impl std::io::Read, mut b: impl std::io::Read) -> bool {
    let (mut x, mut y) = ([0u8; 8192], [0u8; 8192]);
    loop {
        let Ok(n) = a.read(&mut x) else { return false };
        if n == 0 { return b.read(&mut y[..1]).is_ok_and(|m| m == 0) }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] { return false }
    }
}
