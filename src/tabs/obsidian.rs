//! Obsidian: the Markdown notes of the vault picked in Settings, read and edited in place.
//!
//! Typing saves once a second. While the tab shows, the open note and the list are looked at again
//! and again, so what Obsidian (or a sync) saves appears here. If it saves the note being typed in,
//! Ripple stops saving it and asks: load the file, or keep what was typed as a copy. A note left
//! before that is answered keeps its text in a copy too, so neither side's text is lost.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rune::{Color, El, TextEdit, Transition, Tx, col, el, row, text};

use super::notes::{Editing, markdown_editor};
use super::{Scrolls, accent, card, empty, field, pill, shows};
use crate::config::Tab;
use crate::island::Island;
use crate::vault::{self, Note, Saved};

/// The most notes listed at once; search finds the rest.
const LISTED: usize = 100;
/// How often the list is read again: a huge or slow vault less often, so it stays a small part of the time.
const LIST_EVERY: (Duration, Duration) = (Duration::from_secs(2), Duration::from_secs(60));

/// What the open note's file holds while the editor holds unsaved text of its own.
#[derive(Debug, PartialEq)]
pub enum Clash { Changed(String), Gone }

pub struct Open {
    /// Which opening this is, so an answer meant for an earlier one of the same note isn't taken.
    id: u64,
    pub path: PathBuf,
    /// The file's text when last read or saved; None until it is read. The editor's differs once typed in.
    pub base: Option<String>,
    /// Text on its way to the file.
    sending: Option<String>,
    pub clash: Option<Clash>,
}

impl Open {
    pub fn new(path: PathBuf, base: Option<String>) -> Open { Open { id: 0, path, base, sending: None, clash: None } }
}

/// Typed text of a note no longer open, until it is saved.
#[derive(Clone)]
struct Draft {
    root: PathBuf,
    path: PathBuf,
    known: Vec<String>,
    text: String,
    sending: bool,
    failed: bool,
    /// Set once it is in a file.
    done: Arc<AtomicBool>,
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
pub struct Obsidian {
    /// The vault these notes are from.
    pub root: PathBuf,
    /// Newest first; None until read.
    pub notes: Option<Vec<Note>>,
    pub open: Option<Open>,
    pub editor: TextEdit,
    pub search: TextEdit,
    /// Why the open note couldn't be read or saved, and why the vault couldn't be listed.
    pub error: Option<String>,
    pub list_error: Option<String>,
    /// Said until another note opens.
    pub notice: Option<String>,
    looking: bool,
    listing: bool,
    list_at: Option<Instant>,
    opened: u64,
    unsaved: Vec<Draft>,
    /// One thread reads and writes notes in the order asked, so a note is saved before it is read
    /// again. The list has its own: a save must not wait for a slow one.
    worker: Option<mpsc::Sender<Job>>,
    /// File work a test holds back, to do when it says.
    #[cfg(test)]
    held: Option<std::collections::VecDeque<Box<dyn FnOnce(&mut Island)>>>,
}

impl Obsidian {
    /// The open note, if it is still the opening `id`.
    fn opening(&mut self, id: u64) -> Option<&mut Open> { self.open.as_mut().filter(|open| open.id == id) }

    fn dirty(&self) -> bool { self.open.as_ref().is_some_and(|o| o.base.as_ref().is_some_and(|b| *b != self.editor.text)) }

    /// Shows the file's new text, the caret staying by the text it was at.
    fn adopt(&mut self, new: String) {
        let old = &self.editor;
        let caret = old.focus.min(old.text.len());
        let (before, after) = old.text.split_at(caret);
        let at = if new.starts_with(before) { caret } else if new.ends_with(after) { new.len() - after.len() } else { new.floor_char_boundary(caret) };
        // A new editor: undoing back past this would put back text the file no longer has.
        let mut editor = TextEdit::new(new.as_str());
        editor.set_caret(at);
        editor.focused = old.focused;
        self.editor = editor;
        if let Some(open) = &mut self.open { (open.base, open.clash) = (Some(new), None) }
    }

    /// The open note's file was found to hold `disk`. True if that changes what shows.
    fn saw(&mut self, disk: Option<String>) -> bool {
        let dirty = self.dirty();
        let Some(open) = &mut self.open else { return false };
        match disk {
            Some(t) if open.base.is_none() => { self.editor = TextEdit::new(t.as_str()); self.editor.set_caret(0); open.base = Some(t) }
            // Unchanged, changed back, or changed to just what was typed.
            Some(t) if open.base.as_ref() == Some(&t) || t == self.editor.text => { open.base = Some(t); return open.clash.take().is_some() }
            Some(t) if !dirty => self.adopt(t),
            Some(t) => { let clash = Some(Clash::Changed(t)); return std::mem::replace(&mut open.clash, clash) != open.clash }
            None if !dirty => self.close(),
            None => return open.clash.replace(Clash::Gone) != Some(Clash::Gone),
        }
        true
    }

    fn close(&mut self) { (self.open, self.editor) = (None, TextEdit::default()) }
}

/// The editor of the open note.
const EDITING: Editing = Editing { edit: |s| &mut s.obsidian.editor, edited: |_| {}, follow: Island::vault_follow };

impl Island {
    /// Does blocking `work` in turn on the vault's thread, then `done` with its answer on the UI
    /// thread; `done` says whether anything that shows changed. Without a window, at once.
    fn vault_run<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Island, T) -> bool + Send + 'static) {
        #[cfg(test)]
        if let Some(held) = &mut self.obsidian.held { return held.push_back(Box::new(move |s| { let answer = work(); done(s, answer); })) }
        let Some(me) = self.me.clone() else { let answer = work(); done(self, answer); return };
        let worker = self.obsidian.worker.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            std::thread::spawn(move || for job in rx { job() });
            tx
        });
        let _ = worker.send(Box::new(move || { let answer = work(); me.update_if(move |s, _| done(s, answer)) }));
    }

    /// Turns to the vault set in Settings, if it is another, and looks at it.
    pub(super) fn vault_load(&mut self) {
        if self.obsidian.root != self.cfg.obsidian_vault {
            self.vault_leave();
            let old = std::mem::take(&mut self.obsidian);
            self.obsidian = Obsidian { root: self.cfg.obsidian_vault.clone(), opened: old.opened, unsaved: old.unsaved, worker: old.worker, ..Obsidian::default() };
        }
        self.obsidian.list_at = None;
        self.vault_look();
    }

    /// Reads the open note again, and the list when it is due.
    fn vault_look(&mut self) {
        self.vault_list();
        let o = &mut self.obsidian;
        let Some(open) = o.open.as_ref().filter(|_| !o.looking) else { return };
        let (root, path, id) = (o.root.clone(), open.path.clone(), open.id);
        o.looking = true;
        self.vault_run(move || vault::read(&root, &path), move |s, disk| {
            let o = &mut s.obsidian;
            o.looking = false;
            // A save on its way says for itself what it found.
            if o.opening(id).is_none_or(|open| open.sending.is_some()) { return false }
            let was = o.error.take();
            let changed = match disk { Ok(disk) => o.saw(disk), Err(e) => { o.error = Some(e); false } };
            changed || o.error != was
        });
    }

    fn vault_list(&mut self) {
        let o = &mut self.obsidian;
        if o.root.as_os_str().is_empty() || o.listing || o.list_at.is_some_and(|at| Instant::now() < at) { return }
        o.listing = true;
        let root = o.root.clone();
        let work = move || {
            let began = Instant::now();
            let list = vault::list(&root);
            (root, list, (began.elapsed() * 10).clamp(LIST_EVERY.0, LIST_EVERY.1))
        };
        match self.me.clone() {
            Some(me) => { std::thread::spawn(move || { let answer = work(); me.update_if(move |s, _| s.vault_got_list(answer)) }); }
            None => { self.vault_got_list(work()); }
        }
    }

    fn vault_got_list(&mut self, (root, list, wait): (PathBuf, Result<Vec<Note>, String>, Duration)) -> bool {
        let o = &mut self.obsidian;
        if o.root != root { return false }
        (o.listing, o.list_at) = (false, Some(Instant::now() + wait));
        let was = o.list_error.take();
        match list {
            Ok(notes) => {
                let first = notes.first().filter(|_| o.notes.is_none() && o.open.is_none()).map(|n| n.path.clone());
                let changed = was.is_some() || o.notes.as_ref() != Some(&notes);
                o.notes = Some(notes);
                if let Some(path) = first { self.vault_open(path) }
                changed
            }
            Err(e) => { o.list_error = Some(e); o.list_error != was }
        }
    }

    pub fn vault_open(&mut self, path: PathBuf) {
        if self.obsidian.open.as_ref().is_some_and(|o| o.path == path) { return }
        // Before leaving, which may have something new to say.
        (self.obsidian.error, self.obsidian.notice) = (None, None);
        self.vault_leave();
        let o = &mut self.obsidian;
        o.opened += 1;
        let id = o.opened;
        o.open = Some(Open { id, ..Open::new(path.clone(), None) });
        let root = o.root.clone();
        self.vault_run(move || vault::read(&root, &path), move |s, disk| {
            let o = &mut s.obsidian;
            if o.opening(id).is_none_or(|open| open.base.is_some()) { return false }
            match disk { Ok(disk) => { o.saw(disk); } Err(e) => o.error = Some(e) }
            true
        });
    }

    /// Opens the note a `[[link]]` names.
    fn vault_follow(&mut self, link: &str) {
        let o = &mut self.obsidian;
        match vault::linked(&o.root, o.notes.as_deref().unwrap_or_default(), link).map(|n| n.path.clone()) {
            Some(path) => self.vault_open(path),
            None => o.notice = Some(format!("No note named {link}")),
        }
    }

    /// Closes the open note; what was typed in it since its last save is saved, or kept in a copy.
    fn vault_leave(&mut self) {
        let o = &mut self.obsidian;
        // A save on its way may fail, or hold text since undone.
        let dirty = o.dirty() || o.open.as_ref().is_some_and(|open| open.sending.is_some());
        let text = o.editor.text.clone();
        o.editor = TextEdit::default();
        if let Some(open) = o.open.take() && dirty {
            let known = open.base.into_iter().chain(open.sending).collect();
            o.unsaved.push(Draft { root: o.root.clone(), path: open.path, known, text, sending: false, failed: false, done: Arc::default() });
            self.vault_settle(false);
        }
    }

    /// Saves the drafts not on their way, each in a copy if its note changed. At the `last` chance,
    /// a note that can't be saved at all gets a copy too.
    fn vault_settle(&mut self, last: bool) {
        let mut waiting = Vec::new();
        for d in self.obsidian.unsaved.iter_mut().filter(|d| last || !d.sending) { d.sending = true; waiting.push(d.clone()) }
        for draft in waiting {
            self.vault_run(move || {
                let Draft { root, path, known, text, done, .. } = &draft;
                if done.load(Ordering::SeqCst) { return (Ok(None), draft) }
                let copied = match vault::save(root, path, known, text) {
                    Ok(Saved::Yes) => Ok(None),
                    Ok(Saved::Clash(_)) => vault::copy(root, path, text).map(Some),
                    Err(_) if last => vault::copy(root, path, text).map(Some),
                    Err(e) => Err(e),
                };
                if copied.is_ok() { done.store(true, Ordering::SeqCst) }
                (copied, draft)
            }, |s, (copied, draft)| {
                let o = &mut s.obsidian;
                let Some(i) = o.unsaved.iter().position(|d| Arc::ptr_eq(&d.done, &draft.done)) else { return false };
                match copied {
                    Ok(copy) => {
                        let failed = o.unsaved.remove(i).failed;
                        let Some(copy) = copy else { return failed };
                        o.notice = Some(format!("{} changed outside Ripple; your text is in {}", vault::name(&draft.root, &draft.path), vault::name(&draft.root, &copy)));
                        o.list_at = None;
                        true
                    }
                    Err(_) => { let d = &mut o.unsaved[i]; d.sending = false; !std::mem::replace(&mut d.failed, true) }
                }
            });
        }
    }

    /// Once a second: saves what was typed, or looks for what others saved.
    pub(super) fn vault_tick(&mut self) {
        self.vault_settle(false);
        let showing = shows(self, Tab::Obsidian);
        let o = &mut self.obsidian;
        let dirty = o.dirty();
        match &mut o.open {
            Some(open) if dirty && open.clash.is_none() && open.sending.is_none() => {
                let (root, path, text) = (o.root.clone(), open.path.clone(), o.editor.text.clone());
                let known: Vec<String> = open.base.iter().cloned().collect();
                open.sending = Some(text.clone());
                let id = open.id;
                self.vault_run(move || (vault::save(&root, &path, &known, &text), text), move |s, (saved, text)| {
                    let o = &mut s.obsidian;
                    let Some(open) = o.opening(id) else { return false };
                    open.sending = None;
                    match saved {
                        Ok(Saved::Yes) => { open.base = Some(text); o.error.take().is_some() }
                        Ok(Saved::Clash(disk)) => o.saw(disk),
                        Err(e) => { let e = Some(e); let changed = o.error != e; o.error = e; changed }
                    }
                });
            }
            _ if showing => self.vault_look(),
            _ => {}
        }
    }

    /// Answers a clash with the file's side: what was typed goes.
    fn vault_theirs(&mut self) {
        let o = &mut self.obsidian;
        // Not once the copy is being made: the note open then is about to be the copy.
        match o.open.as_mut().filter(|open| open.sending.is_none()).and_then(|open| open.clash.take()) {
            Some(Clash::Changed(t)) => o.adopt(t),
            Some(Clash::Gone) => o.close(),
            None => {}
        }
    }

    /// Answers a clash by keeping both: what was typed becomes a new note, which stays open.
    fn vault_copy(&mut self) {
        let o = &mut self.obsidian;
        let Some(open) = o.open.as_mut().filter(|open| open.clash.is_some() && open.sending.is_none()) else { return };
        let (root, path, text) = (o.root.clone(), open.path.clone(), o.editor.text.clone());
        open.sending = Some(text.clone());
        let id = open.id;
        self.vault_run(move || (vault::copy(&root, &path, &text), text), move |s, (copy, text)| {
            let o = &mut s.obsidian;
            let Some(open) = o.opening(id) else { return false };
            match copy {
                Ok(copy) => (*open, o.list_at) = (Open { id, ..Open::new(copy, Some(text)) }, None),
                Err(e) => (open.sending, o.error) = (None, Some(e)),
            }
            true
        });
    }

    /// Before Ripple quits: waits for what was typed to be saved, though not long for a drive that hangs.
    pub fn vault_quit(&mut self) {
        self.vault_leave();
        let drafts = self.obsidian.unsaved.clone();
        self.vault_settle(true);
        if let Some(worker) = self.obsidian.worker.take() {
            let (tx, rx) = mpsc::channel();
            let _ = worker.send(Box::new(move || { let _ = tx.send(()); }));
            let _ = rx.recv_timeout(Duration::from_secs(3));
        }
        // The vault is away: Ripple's own folder keeps the text.
        let Some(folder) = self.store.dir().map(|d| d.join("Unsaved notes")) else { return };
        for draft in drafts.iter().filter(|d| !d.done.load(Ordering::SeqCst)) {
            let _ = std::fs::create_dir_all(&folder);
            if let Err(e) = vault::copy_to(&folder, &draft.path, &draft.text) { eprintln!("Ripple: {e}") }
        }
    }

    /// The notes whose name or folder holds the search, newest first.
    fn vault_listed(&self) -> Vec<&Note> {
        let (o, query) = (&self.obsidian, self.obsidian.search.text.trim().to_lowercase());
        o.notes.iter().flatten().filter(|n| query.is_empty() || vault::name(&o.root, &n.path).to_lowercase().contains(&query)).collect()
    }
}

/// Enter in the search opens the first note it lists.
fn open_first_match(s: &mut Island, _: &mut Tx) {
    if let Some(path) = s.vault_listed().first().map(|n| n.path.clone()) { s.vault_open(path) }
}

/// A note's own name, and the folders it is in.
fn place(root: &Path, path: &Path) -> (String, String) {
    let name = vault::name(root, path);
    match name.rsplit_once('/') { Some((folder, name)) => (name.into(), folder.into()), None => (name, String::new()) }
}

pub fn view(s: &Island) -> El {
    let o = &s.obsidian;
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let blue = accent::blue();
    let count = o.notes.as_ref().map(|n| n.len().to_string()).unwrap_or_default();
    let mut header = row().key("obsidian-header").w_full().h(28.0).gap(8.0).center_y()
        .child(text(s.cfg.obsidian_vault.file_name().map_or("Obsidian".into(), |n| n.to_string_lossy())).font(s.cfg.font(17.0, 700.0)).color(fg).max_w(220.0).truncate())
        .child(text(count).font(s.cfg.font(15.0, 500.0).features("'tnum' 1")).color(muted))
        .child(el().grow(1.0));
    let unsaved = o.unsaved.iter().any(|d| d.failed).then(|| "A note you left isn't saved yet; Ripple keeps trying".to_string());
    if let Some(status) = unsaved.as_ref().or(o.list_error.as_ref()).or(o.error.as_ref()).or(o.notice.as_ref()) {
        header = header.child(text(status).key("obsidian-status").role("status").font(s.cfg.font(12.0, 400.0)).color(muted).shrink().min_w(0.0).truncate());
    }
    let root = col().key("obsidian").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(10.0).child(header);
    if s.cfg.obsidian_vault.as_os_str().is_empty() { return root.child(empty(s, "Choose your vault in Settings, under Obsidian")) }
    match &o.notes {
        None => return root.child(empty(s, if o.list_error.is_some() { "The vault can't be read now" } else { "Reading the vault" })),
        Some(notes) if notes.is_empty() && o.open.is_none() => return root.child(empty(s, "No Markdown notes in this vault")),
        _ => {}
    }

    let mut list = col().key("vault-list").w_full().gap(2.0);
    let shown = s.vault_listed();
    if shown.is_empty() { list = list.child(text("No matches").key("no-matches").font(s.cfg.font(12.0, 400.0)).color(muted).px(6.0).py(6.0)) }
    for note in shown.iter().take(LISTED) {
        let on = o.open.as_ref().is_some_and(|open| open.path == note.path);
        let (name, folder) = place(&o.root, &note.path);
        let path = note.path.clone();
        list = list.child(
            col().key(format!("vault-note-{}", note.path.display())).role("button").label(name.clone()).checked(on).focusable(true)
                .w_full().px(8.0).py(6.0).gap(2.0).radius(s.cfg.radius(10.0))
                // Selection shows in the fill too, not only the accent (WCAG 1.4.1).
                .fill(if on { fg.alpha(0.1 * fg.a) } else { Color::TRANSPARENT })
                .hover(fg.alpha(0.06 * fg.a)).press(fg.alpha(0.12 * fg.a))
                .on_press(move |s: &mut Island| s.vault_open(path.clone()))
                .child(text(name).font(s.cfg.font(14.0, 600.0)).color(if on { blue } else { fg }).truncate().a11y_hidden())
                .children((!folder.is_empty()).then(|| text(folder).font(s.cfg.font(12.0, 400.0)).color(muted).truncate().a11y_hidden())),
        );
    }
    if shown.len() > LISTED { list = list.child(text(format!("{} more, search to find them", shown.len() - LISTED)).key("vault-more").font(s.cfg.font(12.0, 400.0)).color(muted).px(8.0).py(6.0).wrap()) }

    let mut sheet = col().key(format!("vault-card-{}", o.open.as_ref().map(|open| open.path.display().to_string()).unwrap_or_default())).grow(1.0).min_w(0.0).h_full().px(14.0).py(10.0).gap(8.0)
        .radius(s.cfg.radius(18.0)).fill(card(fg)).transition(Transition::opacity());
    if let Some(open) = &o.open {
        sheet = sheet.child(text(place(&o.root, &open.path).0).key("vault-title").font(s.cfg.font(15.0, 700.0)).color(fg).truncate());
        if let Some(clash) = &open.clash {
            let (what, theirs) = match clash { Clash::Changed(_) => ("Changed outside Ripple while you typed", "Load the file"), Clash::Gone => ("Deleted or renamed outside Ripple", "Discard mine") };
            sheet = sheet.child(col().key("vault-clash").role("alert").w_full().gap(6.0).px(12.0).py(8.0).radius(s.cfg.radius(12.0)).fill(accent::orange().alpha(0.18))
                .child(text(what).font(s.cfg.font(13.0, 600.0)).color(fg).wrap())
                .child(row().gap(8.0)
                    .child(pill(s, "vault-copy", "Keep mine as a copy").on_press(Island::vault_copy))
                    .child(pill(s, "vault-theirs", theirs).on_press(Island::vault_theirs))));
        }
        if open.base.is_some() {
            sheet = sheet.on_press(|s: &mut Island| s.obsidian.editor.focused = true)
                .child(col().key("vault-text").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(10.0)
                    .child(markdown_editor(s, "vault-editor", &o.editor, EDITING).placeholder("Empty note", fg.alpha(0.5 * fg.a))));
        }
    }
    root.child(
        row().key("vault-body").w_full().grow(1.0).min_h(0.0).gap(12.0)
            .child(col().key("vault-side").w(180.0).h_full().gap(8.0)
                .child(row().key("vault-search-row").w_full().child(field(s, "vault-search", &o.search, "Search names", |s: &mut Island| &mut s.obsidian.search, open_first_match)))
                .child(col().key("vault-scroll").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(8.0).child(list)))
            .child(sheet),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use crate::island::Mode;
    use crate::vault::tests::temp;

    /// The Obsidian tab open on a vault with `files`; without a window, file work is done at once.
    fn island(name: &str, files: &[(&str, &str)]) -> (Island, PathBuf) {
        let dir = temp(name);
        for (file, text) in files {
            std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
            std::fs::write(dir.join(file), text).unwrap();
        }
        let mut s = Island::new(Store::memory(Config { obsidian_vault: dir.clone(), ..Config::default() }), Vec::new());
        (s.mode, s.tab) = (Mode::Large, Tab::Obsidian);
        s.vault_load();
        (s, dir)
    }

    fn on_disk(path: &Path) -> String { std::fs::read_to_string(path).unwrap() }
    fn clash(s: &Island) -> Option<&Clash> { s.obsidian.open.as_ref()?.clash.as_ref() }
    fn listed(s: &Island) -> Vec<String> { let mut names: Vec<_> = s.vault_listed().iter().map(|n| vault::name(&s.obsidian.root, &n.path)).collect(); names.sort(); names }

    #[test]
    fn a_note_is_read_edited_and_saved() {
        let (mut s, dir) = island("edit", &[("Home.md", "# Home\nSee [[plan|the plan]]"), ("Work/Plan.md", "Ship it")]);
        assert_eq!(listed(&s), ["Home", "Work/Plan"]);
        s.vault_open(dir.join("Home.md"));
        s.vault_follow("plan|the plan");
        assert_eq!((s.obsidian.open.as_ref().unwrap().path.clone(), s.obsidian.editor.text.as_str()), (dir.join("Work/Plan.md"), "Ship it"));
        s.obsidian.editor.set_caret(7);
        s.obsidian.editor.insert(" today");
        s.vault_tick();
        assert_eq!(on_disk(&dir.join("Work/Plan.md")), "Ship it today");
        // Typed just before another note opens, and before quitting: both are saved.
        s.obsidian.editor.insert("!");
        s.vault_open(dir.join("Home.md"));
        s.obsidian.editor.insert("Hi ");
        s.vault_quit();
        assert_eq!((on_disk(&dir.join("Work/Plan.md")), on_disk(&dir.join("Home.md"))), ("Ship it today!".into(), "Hi # Home\nSee [[plan|the plan]]".into()));
        s.obsidian.search.replace_text("work/");
        s.vault_load();
        assert_eq!(listed(&s), ["Work/Plan"], "a folder's name finds its notes");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_click_on_a_link_opens_its_note() {
        fn show(s: &Island, _: &mut rune::Cx<Island>) -> El { view(s) }
        // Long enough to lie under the editor's middle.
        let link = format!("[[Plan|{}]]", "the plan ".repeat(5).trim());
        let (mut s, dir) = island("click", &[("Home.md", &link), ("Plan.md", "Ship it")]);
        s.vault_open(dir.join("Home.md"));
        let mut rt = rune::Runtime::new(s, show, (640.0, 320.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("vault-editor").unwrap();
        rt.pointer_down(x, y);
        // A hand holds the button over some frames.
        for i in 1..5 { rt.frame(f64::from(i) / 60.0); }
        rt.pointer_up(x, y);
        rt.frame(0.1);
        assert_eq!(rt.state.obsidian.editor.text, "Ship it");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_external_edit_shows_in_the_open_note() {
        let (mut s, dir) = island("external", &[("Note.md", "one\ntwo")]);
        let note = dir.join("Note.md");
        s.obsidian.editor.set_caret(7);
        s.obsidian.editor.focused = true;
        std::fs::write(&note, "zero\none\ntwo").unwrap();
        s.vault_tick();
        let ed = &s.obsidian.editor;
        assert_eq!((ed.text.as_str(), ed.focus, ed.focused, clash(&s)), ("zero\none\ntwo", 12, true, None), "the caret stays after `two`");
        // Typing goes on from their text, not over it.
        s.obsidian.editor.insert("!");
        s.vault_tick();
        assert_eq!(on_disk(&note), "zero\none\ntwo!");
        // New, renamed and deleted notes too.
        std::fs::rename(&note, dir.join("Renamed.md")).unwrap();
        s.obsidian.list_at = None;
        s.vault_tick();
        assert_eq!((listed(&s), s.obsidian.open.is_none()), (vec!["Renamed".to_string()], true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_external_edit_while_typing_is_never_overwritten() {
        let (mut s, dir) = island("clash", &[("Note.md", "base")]);
        let note = dir.join("Note.md");
        s.obsidian.editor.insert("mine ");
        std::fs::write(&note, "theirs").unwrap();
        for _ in 0..3 { s.vault_tick(); s.obsidian.editor.insert("more ") }
        assert_eq!((clash(&s), on_disk(&note).as_str()), (Some(&Clash::Changed("theirs".into())), "theirs"));
        // A yet newer edit replaces the one offered.
        std::fs::write(&note, "theirs 2").unwrap();
        s.vault_tick();
        s.vault_theirs();
        assert_eq!((s.obsidian.editor.text.as_str(), clash(&s)), ("theirs 2", None));

        // Kept as a copy, which stays open; the original stays theirs.
        s.obsidian.editor.replace_text("mine");
        std::fs::write(&note, "theirs 3").unwrap();
        s.vault_tick();
        s.vault_copy();
        let copy = dir.join("Note (Ripple copy).md");
        assert_eq!((s.obsidian.open.as_ref().unwrap().path.clone(), on_disk(&copy), on_disk(&note)), (copy.clone(), "mine".into(), "theirs 3".into()));
        s.obsidian.editor.replace_text("mine, saved");
        s.vault_tick();
        assert_eq!(on_disk(&copy), "mine, saved");

        // Left unanswered, even before Ripple has seen their edit: both texts are kept.
        s.obsidian.editor.replace_text("unanswered");
        std::fs::write(&copy, "theirs 4").unwrap();
        s.vault_open(note);
        assert_eq!((on_disk(&copy).as_str(), on_disk(&dir.join("Note (Ripple copy) (Ripple copy).md")).as_str()), ("theirs 4", "unanswered"));
        assert!(s.obsidian.notice.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_note_deleted_while_typing_stays_deleted_and_keeps_the_text() {
        let (mut s, dir) = island("gone", &[("Note.md", "base"), (".obsidian/app.json", "{}")]);
        s.obsidian.editor.insert("mine ");
        std::fs::remove_file(dir.join("Note.md")).unwrap();
        s.vault_tick();
        assert_eq!(clash(&s), Some(&Clash::Gone));
        assert!(!dir.join("Note.md").exists());
        s.vault_quit();
        assert_eq!(on_disk(&dir.join("Note (Ripple copy).md")), "mine base");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Does the next `n` pieces of file work held back.
    fn work(s: &mut Island, n: usize) { for _ in 0..n { let job = s.obsidian.held.as_mut().unwrap().pop_front().unwrap(); job(s) } }

    #[test]
    fn a_slow_save_answers_only_the_opening_it_was_for() {
        let (mut s, dir) = island("slow", &[("A.md", "a"), ("B.md", "b")]);
        let (a, b) = (dir.join("A.md"), dir.join("B.md"));
        s.vault_open(a.clone());
        s.obsidian.held = Some(Default::default());
        s.obsidian.editor.replace_text("a typed");
        s.vault_tick();
        // Away and back before the save is done.
        s.vault_open(b.clone());
        s.vault_open(a.clone());
        work(&mut s, 1);
        assert_eq!(s.obsidian.open.as_ref().unwrap().base, None, "not read yet, so nothing to save");
        s.obsidian.held.as_mut().unwrap().truncate(3);
        work(&mut s, 3);
        assert_eq!((s.obsidian.editor.text.as_str(), on_disk(&a).as_str(), s.obsidian.unsaved.len()), ("a typed", "a typed", 0));

        // Undone while the save is on its way, then left: the file goes back too.
        s.obsidian.editor.replace_text("oops");
        s.vault_tick();
        s.obsidian.editor.replace_text("a typed");
        s.vault_open(b);
        work(&mut s, 3);
        assert_eq!((on_disk(&a).as_str(), std::fs::read_dir(&dir).unwrap().count()), ("a typed", 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_on_its_way_is_not_replaced_by_the_files_text() {
        let (mut s, dir) = island("copying", &[("Note.md", "base")]);
        s.obsidian.editor.replace_text("mine");
        std::fs::write(dir.join("Note.md"), "theirs").unwrap();
        s.vault_tick();
        s.obsidian.held = Some(Default::default());
        s.vault_copy();
        s.vault_theirs();
        work(&mut s, 1);
        s.vault_tick();
        assert_eq!((s.obsidian.editor.text.as_str(), on_disk(&dir.join("Note (Ripple copy).md")).as_str()), ("mine", "mine"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quitting_keeps_text_its_note_cant_take() {
        let (mut s, dir) = island("refused", &[("Note.md", "base")]);
        s.obsidian.editor.replace_text("mine");
        std::fs::write(dir.join("Note.md"), b"caf\xe9").unwrap();
        s.vault_tick();
        assert!(s.obsidian.error.is_some());
        s.vault_quit();
        assert_eq!((std::fs::read(dir.join("Note.md")).unwrap().as_slice(), on_disk(&dir.join("Note (Ripple copy).md")).as_str()), (&b"caf\xe9"[..], "mine"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_vault_that_goes_away_keeps_what_was_typed_until_it_returns() {
        let (mut s, dir) = island("away", &[("Note.md", "base")]);
        let aside = temp("away-aside");
        std::fs::remove_dir(&aside).unwrap();
        s.obsidian.editor.insert("mine ");
        std::fs::rename(&dir, &aside).unwrap();
        s.vault_tick();
        assert!(s.obsidian.error.is_some() && s.obsidian.editor.text == "mine base" && clash(&s).is_none());
        // Another vault is picked meanwhile.
        s.cfg.obsidian_vault = temp("away-other");
        s.vault_load();
        s.vault_tick();
        std::fs::rename(&aside, &dir).unwrap();
        s.vault_tick();
        assert_eq!(on_disk(&dir.join("Note.md")), "mine base");
        assert_eq!(std::fs::read_dir(&s.cfg.obsidian_vault).unwrap().count(), 0, "and nothing goes to the other vault");
        for d in [&dir, &s.cfg.obsidian_vault] { std::fs::remove_dir_all(d).unwrap() }
    }
}
