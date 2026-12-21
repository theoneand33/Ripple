//! The Island's side of sync: starting a sync off the UI thread, one at a time per
//! kind, and merging its outcome into the settings when it ends.

use std::path::{Path, PathBuf};

use super::Undo;
use crate::config::{Account, Config, Item, ShelfSynced};
use crate::island::Island;
use crate::sync::{Kind, Outcome, ShelfOutcome, adopt, apply, prune_shelf_cache};

/// One kind's sync: whether one runs, whether another was asked for meanwhile, and the last error.
#[derive(Default)]
pub struct SyncState {
    pub running: bool,
    again: Option<String>,
    /// Shelf only: files dropped while a sync ran.
    pub dropped: Vec<PathBuf>,
    /// Shelf only: files the last sync left off the server (folders, files missing here).
    pub unsynced: Vec<PathBuf>,
    pub error: Option<String>,
}

/// Each kind's sync, by `Kind`.
#[derive(Default)]
pub struct Syncs([SyncState; Kind::ALL.len()]);

impl SyncState {
    /// Drops what the last sync said, as sync is off.
    fn forget(&mut self) {
        self.error = None;
        self.unsynced.clear();
        self.again = None;
    }
}

impl std::ops::Index<Kind> for Syncs {
    type Output = SyncState;
    fn index(&self, kind: Kind) -> &SyncState { &self.0[kind as usize] }
}

impl std::ops::IndexMut<Kind> for Syncs {
    fn index_mut(&mut self, kind: Kind) -> &mut SyncState { &mut self.0[kind as usize] }
}

impl Island {
    /// Leave other tabs' status and queued work intact when a provider changes.
    pub fn sync_settings_changed(&mut self, old: &Config) {
        let changed = |before: Option<&Account>, after: Option<&Account>| {
            before.map(Account::identity) != after.map(Account::identity)
        };
        for kind in Kind::ALL {
            if changed(kind.account(old), kind.account(&self.cfg)) { self.syncs[kind].forget() }
        }
        if changed(old.shelf_account(), self.cfg.shelf_account()) { self.shelf.sync.forget() }
    }

    /// Saves an item's text, then syncs: in place when `editing` names one still there, keeping
    /// its remote link so the sync writes the change over it; else added afresh, so an edit
    /// of one gone since it began (done elsewhere, removed by a sync) isn't lost.
    pub(super) fn save_item(&mut self, kind: Kind, editing: Option<u64>, text: String) {
        self.save(|c| {
            let (items, _) = kind.lists(c);
            match editing.and_then(|key| items.iter_mut().find(|i| i.key == key)) { Some(i) => i.text = text, None => items.push(Item::new(text)) }
        });
        self.sync_items(kind);
    }

    /// Deletes an item, kept for Undo while its tab stays open, then syncs.
    pub(super) fn delete_item(&mut self, kind: Kind, key: u64) {
        let mut gone = None;
        self.save(|c| gone = crate::sync::remove(c, kind, key));
        if let Some((i, item)) = gone { self.undo = Some(Undo::Item(kind, i, item)) }
        self.sync_items(kind);
    }

    /// Syncs one kind in the background; a request while one runs queues one more.
    pub fn sync_items(&mut self, kind: Kind) {
        let Some(source) = kind.account(&self.cfg).filter(|a| a.enabled()).cloned() else { return };
        let Some(me) = self.me.clone() else { return };
        let state = &mut self.syncs[kind];
        if state.running { state.again = Some(source.identity()); return }
        state.running = true;
        let account = source.identity();
        let (items, pending) = kind.lists(&mut self.cfg);
        let (mut items, mut pending) = (items.clone(), pending.clone());
        // Ids from another account mean nothing to this one: everything uploads as new. The saved
        // ids are only dropped once this account answers, so a half-typed URL loses nothing.
        let fresh = kind.binding(&self.cfg).synced_with != account;
        if fresh {
            for i in &mut items { i.remote = None }
            pending.clear();
        }
        let today = self.today;
        me.spawn(move || source.sync_items(kind, &items, &pending, today), move |s, out| s.items_synced(kind, &account, fresh, out));
    }

    fn items_synced(&mut self, kind: Kind, account: &str, fresh: bool, out: Outcome) {
        self.syncs[kind].running = false;
        let current = kind.account(&self.cfg).is_some_and(|a| a.identity() == account);
        if current { self.syncs[kind].error = out.error.clone() }
        // A new account that failed at once has nothing of ours: keep the old ids.
        let answered = !fresh || out.server.is_some() || !out.pushed.is_empty();
        // Otherwise the account changed while it ran, or a new one never answered.
        if current && answered {
            // The note the editor shows, to keep it open wherever the sync moves it.
            let open = (kind == Kind::Notes).then(|| self.cfg.notes.get(self.notes.index).map(|n| (n.key, n.text.clone()))).flatten();
            self.save(|c| {
                adopt(c, kind, account);
                let (items, pending) = kind.lists(c);
                apply(items, pending, out);
            });
            if kind == Kind::Notes { self.notes_synced(open) }
        }
        // A changed account waits for the next sync asked of it, so no resync chases a URL that is still being typed.
        if let Some(next) = self.syncs[kind].again.take()
            && kind.account(&self.cfg).is_some_and(|a| a.identity() == next) { self.sync_items(kind) }
    }

    /// Syncs the Shelf with its remote folder in the background, as `sync_items` does a kind.
    pub fn sync_shelf(&mut self) {
        let source = self.cfg.shelf_account().filter(|a| a.enabled() && a.file_store().is_some()).cloned();
        if self.shelf.sync.running {
            if let Some(source) = source { self.shelf.sync.again = Some(source.identity()) } else { self.shelf.sync.forget() }
            return;
        }
        let Some(cache) = self.shelf_prune() else { return };
        let Some(source) = source else { self.shelf.sync.forget(); return };
        let Some(me) = self.me.clone() else { return };
        self.shelf.sync.running = true;
        let account = source.identity();
        let base = self.shelf_base().to_vec();
        let files = self.shelf_syncs();
        me.spawn(move || source.file_store().unwrap().files(&files, &base, &cache), move |s, out| s.shelf_synced_result(&account, out));
    }

    /// The Shelf files to sync. Not tracked ones: they came by themselves, so sending one
    /// would upload it unasked, and taking a change made there would write over the original.
    pub fn shelf_syncs(&self) -> Vec<PathBuf> {
        self.cfg.shelf.iter().filter(|f| !self.cfg.shelf_tracked.contains(f)).cloned().collect()
    }

    /// What the Shelf's last sync with this account left on both sides.
    fn shelf_base(&self) -> &[ShelfSynced] {
        let shelf = &self.cfg.sync.shelf;
        // Another account's folder says nothing of this one's: nothing counts as removed.
        if self.cfg.shelf_account().is_some_and(|a| shelf.synced_with == a.identity()) { &shelf.record } else { &[] }
    }

    /// Whether `file` is on the server too, so taking it off the Shelf deletes it there, now or
    /// when sync is turned back on: any record counts, whatever the account settings say now.
    pub fn shelf_synced(&self, file: &Path) -> bool {
        self.cfg.sync.shelf.record.iter().any(|e| e.path == file)
    }

    /// Puts `files` on the Shelf (dropped, renamed, compressed, extracted) where `place` says, then
    /// syncs. One not on it before is a new file, even at a path the sync record knows, not one
    /// the server since removed. One already on it keeps its record, so an edit is sent over its copy.
    /// `from` are the Shelf files they were made from, if any: made from a tracked file, they count
    /// as tracked too.
    pub fn shelf_put(&mut self, files: &[PathBuf], from: &[PathBuf], place: impl FnOnce(&mut Vec<PathBuf>)) {
        let fresh: Vec<PathBuf> = files.iter().filter(|f| !self.cfg.shelf.contains(f)).cloned().collect();
        self.save(|c| {
            place(&mut c.shelf);
            let tracked = from.iter().any(|f| c.shelf_tracked.contains(f));
            c.shelf_tracked.retain(|f| !fresh.contains(f));
            if tracked { c.shelf_tracked.extend(fresh.iter().cloned()) }
            c.sync.shelf.record.retain(|e| !fresh.contains(&e.path));
        });
        self.shelf.tracker.taken(&fresh);
        if self.shelf.sync.running { self.shelf.sync.dropped.extend(fresh) }
        self.sync_shelf();
    }

    fn shelf_synced_result(&mut self, account: &str, out: ShelfOutcome) {
        self.shelf.sync.running = false;
        let current = self.cfg.shelf_account().is_some_and(|a| a.identity() == account);
        if current {
            self.shelf.sync.error = out.error;
            // A sync that couldn't read the folder says nothing of what syncs: the last word stands.
            if out.synced.is_some() { self.shelf.sync.unsynced = out.unsynced }
        }
        let changed = self.shelf.sync.again.is_some();
        // Dropped while it ran: new files this run's record would wrongly mark as synced.
        let dropped = std::mem::take(&mut self.shelf.sync.dropped);
        // Only this folder's records: a stale record of another would make its files look removed on a switch back.
        if current && let Some(mut synced) = out.synced {
            self.save(|c| {
                if let Some(folder) = out.folder_id && let Some(Account::Google(g)) = c.accounts.get_mut(c.sync.shelf.account) {
                    g.folder = folder;
                    g.folder_verified = true;
                }
                c.sync.shelf.synced_with = account.into();
                synced.retain(|e| !dropped.contains(&e.path));
                // The Shelf changed while it ran, so a file it found gone may have been dropped
                // again: it stays on, with its record, and the rerun decides.
                if !changed {
                    c.shelf.retain(|f| !out.gone.contains(f));
                    synced.retain(|e| !out.gone.contains(&e.path));
                }
                for f in out.downloaded { if !c.shelf.contains(&f) { c.shelf.push(f) } }
                c.sync.shelf.record = synced;
            });
        }
        if let Some(next) = self.shelf.sync.again.take()
            && self.cfg.shelf_account().is_some_and(|a| a.identity() == next) { self.sync_shelf() }
        else { self.shelf_prune(); }
    }

    /// Empties the Shelf's download cache of files that left the Shelf, then gives its folder.
    /// Call it only while no sync runs. Files Undo can bring back stay until it can't, and
    /// nothing goes while a file job may be writing its result there.
    fn shelf_prune(&self) -> Option<PathBuf> {
        let cache = self.store.dir()?.join("Shelf");
        let mut keep = self.cfg.shelf.clone();
        if let Some(Undo::Shelf(files)) = &self.undo { keep.extend_from_slice(files) }
        if self.shelf.jobs == 0 { prune_shelf_cache(&cache, &keep) }
        Some(cache)
    }
}
