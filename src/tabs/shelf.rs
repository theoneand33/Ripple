//! Shelf: files dropped on the Island, kept until they are dragged out or removed. A right-click
//! on a file opens its menu: open, show in folder, rename, convert, compress to .zip, extract a
//! .zip. A press selects a file (Shift or Ctrl/⌘ adds to the selection) to put in a new folder
//! or convert together. Files new in a tracked folder join by themselves; only what the user does
//! to one here touches it.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rune::{DragItem, DragOutcome, El, Key, KeyEvent, Mods, PointerPress, TextEdit, Transition, Tx, col, el, icon, row, text, text_input};
use rune_kit::{MenuEntry, MenuItem, context_menu};

use super::{Scrolls, Undo, accent, tool, undo_button};
use crate::config::Tab;
use crate::convert::{self, Format};
use crate::icons;
use crate::island::{Island, Mode};
use crate::system;
use crate::track::{Report, Tracker};

/// The `open_select` name while a file's menu is open: its menu hangs outside the Island.
const MENU: &str = "shelf";
/// The same, while the menu's Convert To submenu is open too.
pub const CONVERT: &str = "shelf-convert";
/// The most files from tracked folders the Shelf keeps: it is one row of tiles, and nobody clears
/// what came by itself. The oldest leave the Shelf, never their folder.
pub const TRACKED: usize = 100;

#[derive(Default)]
pub struct Shelf {
    /// The file whose menu is open, and where the right-click landed.
    pub menu: Option<(PathBuf, PointerPress)>,
    /// The file being renamed, and the name being typed.
    pub renaming: Option<PathBuf>,
    pub name: TextEdit,
    /// The last action's error, or the work in progress.
    pub(super) status: String,
    /// The files the last conversion of several left out: each one's name, and why.
    pub failed: Vec<(String, String)>,
    pub sync: super::SyncState,
    /// A file drag is over the Island.
    pub dropping: bool,
    /// A drag started elsewhere on the desktop opened the Shelf; it rests when the drag ends.
    pub desktop_drag: bool,
    /// File jobs running. Each writes beside its source, maybe in the download cache, and its
    /// result joins the Shelf only when it ends.
    pub jobs: usize,
    /// The files selected, in the order picked; some may have left the Shelf since (`selection`).
    pub selected: Vec<PathBuf>,
    pub tracker: Tracker,
    /// Tracked folders that can't be read now: unplugged, deleted, or not allowed.
    pub away: Vec<PathBuf>,
    pub phone: super::Phone,
}

impl Island {
    /// Tracks the folders chosen in Settings, or none while the Shelf is hidden.
    pub fn shelf_track(&mut self) {
        let Some(me) = self.me.clone() else { return };
        let on = !self.cfg.hidden_tabs.contains(&Tab::Shelf);
        let folders: &[PathBuf] = if on { &self.cfg.shelf_folders } else { &[] };
        self.shelf.tracker.set(folders, move |r| me.update(move |s, _| s.shelf_found(r)));
        self.shelf.away.retain(|f| folders.contains(f));
        self.tell_away();
    }

    /// Settings says which folders can't be read.
    fn tell_away(&self) {
        if let Some(settings) = &self.settings_app { let away = self.shelf.away.clone(); settings.update(move |s, _| s.away = away) }
    }

    /// Puts what a tracked folder's look found on the Shelf, newest first. Nothing syncs: these
    /// files stay off Nextcloud.
    pub fn shelf_found(&mut self, report: Report) {
        // Untracked, or the Shelf hidden, while it looked.
        if !self.cfg.shelf_folders.contains(&report.folder) || self.cfg.hidden_tabs.contains(&Tab::Shelf) { return }
        self.shelf.away.retain(|f| *f != report.folder);
        if !report.readable { self.shelf.away.push(report.folder) }
        self.tell_away();
        let undo = match &self.undo { Some(Undo::Shelf(files)) => files.clone(), _ => Vec::new() };
        // A renamed file takes its old name's place, if it is still here because it was tracked.
        let found: Vec<_> = report.found.into_iter().filter(|f| !self.cfg.shelf.contains(&f.path)
            && f.was.as_ref().is_none_or(|was| self.cfg.shelf.contains(was) && self.cfg.shelf_tracked.contains(was))).collect();
        if found.is_empty() { return }
        // A job's result is tracked if its source was, even one that left the Shelf meanwhile.
        let idle = self.shelf.jobs == 0;
        self.save(|c| {
            for f in found {
                match f.was.and_then(|was| c.shelf.iter().position(|p| *p == was)) {
                    Some(i) => c.shelf[i] = f.path.clone(),
                    None => c.shelf.insert(0, f.path.clone()),
                }
                if !c.shelf_tracked.contains(&f.path) { c.shelf_tracked.push(f.path) }
            }
            if idle { c.shelf_tracked.retain(|f| c.shelf.contains(f) || undo.contains(f)) }
            let mut kept = 0;
            c.shelf.retain(|f| !c.shelf_tracked.contains(f) || { kept += 1; kept <= TRACKED });
        });
    }
}

/// The selected files still on the Shelf, in the Shelf's order.
fn selection(s: &Island) -> Vec<PathBuf> {
    s.cfg.shelf.iter().filter(|f| s.shelf.selected.contains(f)).cloned().collect()
}

/// What a file's menu acts on: the selection when the file is in it, else the file alone.
fn chosen(s: &Island, path: &Path) -> Vec<PathBuf> {
    let selected = selection(s);
    if selected.iter().any(|f| f == path) { selected } else { vec![path.to_path_buf()] }
}

/// A press selects the file alone, or clears it when it is all that is selected; with Shift or
/// Ctrl (⌘ on macOS) it joins or leaves the selection.
fn select(s: &mut Island, path: &Path, mods: Mods) {
    let selected = &mut s.shelf.selected;
    let had = selected.iter().any(|p| p == path);
    if mods.shift || mods.primary() {
        if had { selected.retain(|p| p != path) } else { selected.push(path.to_path_buf()) }
    } else if had && selected.len() == 1 {
        selected.clear();
    } else {
        *selected = vec![path.to_path_buf()];
    }
}

/// Moves `files` into a new folder beside the first, which takes their place on the Shelf.
fn new_folder(s: &mut Island, files: Vec<PathBuf>) {
    if files.is_empty() { return }
    let provider = s.cfg.shelf_account().map_or("the provider", |a| a.provider());
    // The provider syncs the Shelf's files, not folders: moving a synced file into one would delete
    // it there and on every other device.
    if files.iter().any(|f| s.shelf_synced(f)) { s.shelf.status = format!("Moving synced files into folders would remove them from {provider}"); return }
    // A running sync may be uploading them now, with no record yet to say so.
    if s.shelf.sync.running { s.shelf.status = format!("Wait for the {provider} sync to finish"); return }
    s.shelf.selected.clear();
    let moved = files.clone();
    job(s, "Making the folder…", files, true, move || group(&moved));
}

fn close_menu(s: &mut Island) {
    s.shelf.menu = None;
    s.open_select = None;
}

/// Puts `new` where the first of `old` is on the Shelf and takes the rest of `old` off, or puts
/// `new` on top when none of `old` is there. `from` are the Shelf files `new` was made from.
fn shelve(s: &mut Island, from: &[PathBuf], old: &[PathBuf], new: PathBuf) {
    s.shelf_put(&[new.clone()], from, |shelf| {
        shelf.retain(|f| *f != new);
        let at = shelf.iter().position(|f| old.contains(f)).unwrap_or(0);
        shelf.retain(|f| !old.contains(f));
        shelf.insert(at.min(shelf.len()), new);
    });
}

/// Runs a blocking file job off the UI thread on the Shelf files `from`; its result takes their
/// place on the Shelf when it `replaces` them, or goes on top.
fn job(s: &mut Island, busy: &str, from: Vec<PathBuf>, replaces: bool, work: impl FnOnce() -> io::Result<PathBuf> + Send + 'static) {
    let Some(me) = s.me.clone() else { return };
    s.shelf.status = busy.into();
    s.shelf.jobs += 1;
    me.spawn(work, move |s, out| {
        s.shelf.jobs -= 1;
        match out {
            Ok(path) => { s.shelf.status.clear(); shelve(s, &from, if replaces { &from } else { &[] }, path) }
            Err(e) => s.shelf.status = e.to_string(),
        }
    });
}

/// Converts each file in turn off the UI thread. The new ones go on top of the Shelf together; a
/// failure is listed and the rest go on.
fn convert_files(s: &mut Island, files: Vec<PathBuf>, format: &'static Format) {
    s.shelf.failed.clear();
    if let [file] = files.as_slice() {
        let file = file.clone();
        return job(s, "Converting…", files, false, move || {
            convert_to(&file, format)?.ok_or_else(|| io::Error::other("No size saving with this format"))
        });
    }
    let Some(me) = s.me.clone() else { return };
    s.shelf.status = format!("Converting {} files…", files.len());
    s.shelf.jobs += 1;
    let tracker = s.shelf.tracker.clone();
    me.spawn(move || convert_each(&files, format, &tracker), |s, (made, failed)| {
        s.shelf.jobs -= 1;
        s.shelf.status.clear();
        s.shelf.failed.extend(failed);
        shelve_made(s, made);
    });
}

/// Puts each file made on top of the Shelf in this order. Each with its own source: only those made
/// from a tracked file are tracked too.
fn shelve_made(s: &mut Island, made: Vec<(PathBuf, PathBuf)>) { for (from, new) in made.into_iter().rev() { shelve(s, &[from], &[], new) } }

/// Each file's source and the file made, and the name of each that failed with why. `tracker` hears
/// of each one at once: in a tracked folder, it would find the first as new before the last is made.
fn convert_each(files: &[PathBuf], format: &Format, tracker: &Tracker) -> (Vec<(PathBuf, PathBuf)>, Vec<(String, String)>) {
    let (mut made, mut failed) = (Vec::new(), Vec::new());
    for file in files {
        match convert_to(file, format) {
            Ok(None) => continue,
            Ok(Some(out)) => { tracker.taken(std::slice::from_ref(&out)); made.push((file.clone(), out)) }
            Err(e) => failed.push((file_name(file), e.to_string())),
        }
    }
    (made, failed)
}

/// Puts the clipboard on the Shelf: copied files as they are, an image or a text as a new file
/// in a `Pasted` folder beside prefs.json.
fn paste(_: &mut Island, tx: &mut Tx) {
    tx.read_clipboard(|s: &mut Island, content, tx| {
        if !content.files().is_empty() { return s.drop_files(content.files(), tx) }
        let Some(dir) = s.store.dir().map(|d| d.join("Pasted")) else { s.shelf.status = "Nowhere to save the paste".into(); return };
        let (stem, ext, bytes) = match content.image() {
            Some(image) => ("Pasted image", ".png", image.png().to_vec()),
            None if !content.text().is_empty() => ("Pasted text", ".txt", content.text().as_bytes().to_vec()),
            None => { s.shelf.status = "The clipboard is empty".into(); return }
        };
        job(s, "Pasting…", Vec::new(), false, move || save_new(&dir, stem, ext, &bytes));
    });
}

/// Writes `bytes` to a new file named from `stem` in `dir`; never over an existing one.
fn save_new(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let out = free(dir, stem, ext);
    io::Write::write_all(&mut std::fs::OpenOptions::new().write(true).create_new(true).open(&out)?, bytes)?;
    Ok(out)
}

fn start_rename(s: &mut Island, path: PathBuf, tx: &mut Tx) {
    let name = file_name(&path);
    // Select the stem, as a file manager does, so typing keeps the extension.
    let stem = Path::new(&name).file_stem().map_or(name.len(), |s| s.len());
    s.shelf.name = TextEdit::new(name);
    (s.shelf.name.anchor, s.shelf.name.focus) = (0, stem);
    s.shelf.renaming = Some(path);
    tx.focus("shelf-rename", false);
}

fn finish_rename(s: &mut Island, _: &mut Tx) {
    let Some(path) = s.shelf.renaming.take() else { return };
    match rename(&path, s.shelf.name.text.trim()) {
        Ok(new) if new == path => {}
        Ok(new) => { s.shelf.status.clear(); let old = [path]; shelve(s, &old, &old, new) }
        Err(e) => s.shelf.status = e.to_string(),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

/// Renames within the same folder; never over an existing file.
fn rename(path: &Path, name: &str) -> io::Result<PathBuf> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_string());
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':']) { return Err(bad("That name isn't valid")) }
    let new = path.with_file_name(name);
    if new == path { return Ok(new) }
    // A case-only rename on a case-insensitive disk finds the file itself.
    if new.symlink_metadata().is_ok() && new.canonicalize().ok() != path.canonicalize().ok() { return Err(bad("A file with that name already exists")) }
    std::fs::rename(path, &new)?;
    Ok(new)
}

/// `dir/stem.ext`, or `dir/stem 2.ext` and up when that is taken.
fn free(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let at = |n: u32| dir.join(format!("{stem}{}{ext}", if n < 2 { String::new() } else { format!(" {n}") }));
    (1..).map(at).find(|p| p.symlink_metadata().is_err()).expect("some name is free")
}

fn is_zip(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

/// Moves `files` into a new folder named "New Folder" beside the first; never over an existing
/// entry. On a failure, the files moved so far go back and the folder goes.
fn group(files: &[PathBuf]) -> io::Result<PathBuf> {
    let first = files.first().ok_or_else(|| io::Error::other("Nothing selected"))?;
    let names: Vec<_> = files.iter().map(|f| f.file_name().ok_or_else(|| io::Error::other("Can't move a folder's root"))).collect::<io::Result<_>>()?;
    if names.iter().enumerate().any(|(i, n)| names[..i].contains(n)) { return Err(io::Error::other("Two selected files share a name")) }
    let out = free(first.parent().unwrap_or(Path::new(".")), "New Folder", "");
    std::fs::create_dir(&out)?;
    for (i, (file, name)) in files.iter().zip(&names).enumerate() {
        if let Err(e) = move_entry(file, &out.join(name)) {
            for (back, name) in files[..i].iter().zip(&names) { let _ = move_entry(&out.join(name), back); }
            let _ = std::fs::remove_dir(&out);
            return Err(e);
        }
    }
    Ok(out)
}

/// Moves a file or folder to `to`, which must not exist: a rename, or across drives a copy and
/// then a delete.
fn move_entry(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => move_across(from, to),
        done => done,
    }
}

/// Moves `from` to `to` on another drive. The copy is made under a hidden name beside `to`,
/// flushed to disk, then renamed into place; only then is `from` set aside under a hidden name
/// (a rename on its own drive, so all or nothing) and deleted. A failure before that leaves
/// `from` as it was and no copy behind.
fn move_across(from: &Path, to: &Path) -> io::Result<()> {
    let name = to.file_name().ok_or_else(|| io::Error::other("No name to move to"))?.to_string_lossy();
    let part = to.with_file_name(format!(".{name}.ripple-move"));
    let old = from.with_file_name(format!(".{}.ripple-moved", from.file_name().unwrap_or_default().to_string_lossy()));
    let remove = |p: &Path| if p.symlink_metadata().is_ok_and(|m| m.is_dir()) { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
    if to.symlink_metadata().is_ok() { return Err(io::Error::new(io::ErrorKind::AlreadyExists, "Something is already there")) }
    if let Err(e) = copy_all(from, &part).and_then(|()| std::fs::rename(&part, to)) {
        let _ = remove(&part);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(from, &old) {
        let _ = remove(to);
        return Err(e);
    }
    // The move is done: a leftover the delete misses is a hidden copy, never lost data.
    let _ = remove(&old);
    Ok(())
}

/// Copies a file, a folder with all it holds, or a link (as a link), each file flushed to disk.
fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_symlink() {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
        #[cfg(not(unix))]
        return Err(io::Error::other("Can't move a link to another drive"));
    }
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    // Written, flushed, and only then given the source's permissions: Windows flushes only a
    // writable handle, and a read-only copy would refuse one.
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    io::copy(&mut File::open(from)?, &mut out)?;
    out.sync_all()?;
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
}

/// Converts a file into a new one beside it; never over an existing one.
/// Returns None when compression would not save space.
fn convert_to(src: &Path, format: &Format) -> io::Result<Option<PathBuf>> {
    let stem = src.file_stem().unwrap_or_default().to_string_lossy();
    let out = free(src.parent().unwrap_or(Path::new(".")), &stem, &format!(".{}", format.ext()));
    // Takes the name, so a conversion running beside this one picks another.
    std::fs::OpenOptions::new().write(true).create_new(true).open(&out)?;
    let keep = convert::convert(src, format, &out).and_then(|()| {
        Ok(!format.requires_savings() || out.metadata()?.len() < src.metadata()?.len())
    });
    match keep {
        Ok(true) => Ok(Some(out)),
        Ok(false) => { std::fs::remove_file(out)?; Ok(None) }
        Err(e) => { let _ = std::fs::remove_file(out); Err(e) }
    }
}

/// Zips a file or a folder next to itself.
fn compress(src: &Path) -> io::Result<PathBuf> {
    if src.symlink_metadata()?.file_type().is_symlink() { return Err(io::Error::other("Can't compress a link")) }
    let dir = src.parent().unwrap_or(Path::new("."));
    let out = free(dir, &file_name(src), ".zip");
    let mut zip = zip::ZipWriter::new(std::fs::OpenOptions::new().write(true).create_new(true).open(&out)?);
    let opts = zip::write::SimpleFileOptions::default();
    let result = (|| {
        // Entries are named from the folder that holds `src`, with `/` on every OS.
        let mut stack = vec![src.to_path_buf()];
        while let Some(p) = stack.pop() {
            // Links are skipped: following one could loop forever or archive files from elsewhere.
            let kind = p.symlink_metadata()?.file_type();
            if kind.is_symlink() { continue }
            let name = p.strip_prefix(dir).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            if kind.is_dir() {
                zip.add_directory(name, opts)?;
                for entry in std::fs::read_dir(&p)? { stack.push(entry?.path()) }
            } else if kind.is_file() {
                zip.start_file(name, opts)?;
                io::copy(&mut File::open(&p)?, &mut zip)?;
            }
        }
        zip.finish()?;
        Ok(())
    })();
    // A half-written archive is worse than none.
    result.map(|()| out.clone()).map_err(|e: zip::result::ZipError| { let _ = std::fs::remove_file(&out); io::Error::other(e) })
}

/// Extracts a .zip into a new folder beside it, named after it.
fn extract(src: &Path) -> io::Result<PathBuf> {
    let dir = src.parent().unwrap_or(Path::new("."));
    let stem = src.file_stem().map_or_else(|| "Archive".into(), |s| s.to_string_lossy().into_owned());
    let out = free(dir, &stem, "");
    // `extract` keeps every entry inside `out` (no `../` or absolute paths, no escaping links).
    let done = zip::ZipArchive::new(File::open(src)?).and_then(|mut z| z.extract(&out));
    // A half-filled folder is worse than none.
    if let Err(e) = done { let _ = std::fs::remove_dir_all(&out); return Err(io::Error::other(e)) }
    Ok(out)
}

/// The file's right-click menu around its tile.
fn menu(s: &Island, path: &Path, tile: El, layer: &mut Vec<El>) -> El {
    let point = s.shelf.menu.as_ref().filter(|(p, _)| p == path && matches!(s.open_select, Some(MENU | CONVERT))).map(|m| m.1);
    let act = |f: fn(&mut Island, PathBuf, &mut Tx)| {
        let path = path.to_path_buf();
        move |s: &mut Island, tx: &mut Tx| { close_menu(s); f(s, path.clone(), tx) }
    };
    let mut m = context_menu(format!("shelf-menu-{}", path.display()), tile, point)
        .item(MenuItem::new("Open").on_select_tx(act(|_, p, _| system::open_file(&p))))
        .item(MenuItem::new(if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }).on_select_tx(act(|_, p, _| system::reveal(&p))))
        .separator()
        .item(MenuItem::new("Rename…").on_select_tx(act(start_rename)));
    // The selection when this file is in it, else this file alone.
    let files = chosen(s, path);
    let several = files.len() > 1;
    let entry = |f: &'static Format| {
        let files = files.clone();
        MenuEntry::item(MenuItem::new(f.label).on_select(move |s: &mut Island| { close_menu(s); convert_files(s, files.clone(), f) }))
    };
    let mut formats: Vec<_> = convert::common_targets(&files).into_iter().map(entry).collect();
    let actions = convert::image_actions(&files);
    if !actions.is_empty() {
        if !formats.is_empty() { formats.push(MenuEntry::Separator) }
        formats.extend(actions.iter().copied().map(entry));
    }
    if !formats.is_empty() {
        // Rune may report the submenu after the menu has closed, which must not open it again.
        let show = |s: &mut Island, open: bool| if matches!(s.open_select, Some(MENU | CONVERT)) { s.open_select = Some(if open { CONVERT } else { MENU }) };
        m = m.item(MenuItem::new(if several { "Convert Selection To" } else { "Convert To" }).submenu(formats, s.open_select == Some(CONVERT)).on_submenu(show).on_select(move |s: &mut Island| show(s, true)));
    }
    m = m.item(MenuItem::new("Compress to ZIP").on_select_tx(act(|s, p, _| job(s, "Compressing…", vec![p.clone()], false, move || compress(&p)))));
    if is_zip(path) {
        m = m.item(MenuItem::new("Extract Here").on_select_tx(act(|s, p, _| job(s, "Extracting…", vec![p.clone()], false, move || extract(&p)))));
    }
    let label = if several { "New Folder with Selection" } else { "New Folder with File" };
    m = m.item(MenuItem::new(label).on_select_tx(act(|s, p, _| {
        let files = chosen(s, &p);
        new_folder(s, files)
    })));
    m = m.item(MenuItem::new("Send to Phone").on_select_tx(act(|s, p, _| {
        let files = chosen(s, &p);
        s.phone_send(files)
    })));
    m.item(MenuItem::new("Copy Path").on_select_tx(act(|_, p, tx| tx.copy(p.display().to_string()))))
        .separator()
        .item(MenuItem::new("Remove from Shelf").danger(true).on_select_tx(act(|s, p, _| { s.save(|c| c.shelf.retain(|f| *f != p)); s.sync_shelf() })))
        .on_close(close_menu)
        .build(&s.cfg.kit(), layer)
}

pub fn view(s: &Island, layer: &mut Vec<El>) -> El {
    // A drag over the Island still finds the drop zone.
    if !s.shelf.dropping && let Some(phone) = super::phone::view(s, s.cfg.shelf.len(), selection(s)) { return phone }
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let mut header = row().key("shelf-header").w_full().h(28.0).gap(8.0).center_y()
        .child(text("Shelf").font(s.cfg.font(17.0, 700.0)).color(fg))
        .child(icon(&icons::INBOX, 16.0).color(muted).a11y_hidden());
    // Shelf files kept off Nextcloud: each tile says so, and this says why.
    let tracked = |f: &PathBuf| s.cfg.shelf_account().is_some_and(|a| a.enabled()) && s.cfg.shelf_tracked.contains(f);
    let left = |f: &PathBuf| s.cfg.shelf_account().is_some_and(|a| a.enabled()) && s.shelf.sync.unsynced.contains(f);
    let unsynced = |f: &PathBuf| tracked(f) || left(f);
    let why = if s.cfg.shelf.iter().any(left) { "Folders and missing files don't sync" } else if s.cfg.shelf.iter().any(tracked) { "Files from tracked folders don't sync" } else { "" };
    let status = if s.shelf.status.is_empty() { s.shelf.sync.error.as_deref().unwrap_or(why) } else { &s.shelf.status };
    if !status.is_empty() {
        header = header.child(text(status).font(s.cfg.font(12.0, 400.0)).color(muted).shrink().min_w(0.0).max_lines(1));
    }
    header = header.child(el().grow(1.0));
    if let Some(undo) = undo_button(s, Tab::Shelf) { header = header.child(undo) }
    let selected = selection(s).len();
    if selected > 0 {
        let label = format!("New folder with {selected} selected");
        header = header.child(tool(s, "new-folder", &icons::FOLDER_PLUS, &label).on_press(|s: &mut Island| { let files = selection(s); new_folder(s, files) }));
    }
    header = header.child(tool(s, "phone-shelf", &icons::SMARTPHONE, "Send to or receive from a phone").on_press(|s: &mut Island| s.shelf.phone = super::Phone::Choosing));
    header = header.child(tool(s, "paste-shelf", &icons::CLIPBOARD_PASTE, "Add from clipboard").on_press(paste));
    if !s.cfg.shelf.is_empty() {
        header = header.child(tool(s, "clear-shelf", &icons::TRASH, "Clear shelf").on_press(|s: &mut Island| {
            let mut gone = Vec::new();
            s.save(|c| gone = std::mem::take(&mut c.shelf));
            s.undo = Some(Undo::Shelf(gone));
            s.sync_shelf();
        }));
    }
    let root = col().key("shelf").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(10.0).child(header);

    // The drop zone, while a drag is over the Island or nothing is stashed.
    if s.shelf.dropping || s.cfg.shelf.is_empty() {
        let line = fg.alpha(if s.shelf.dropping { 0.6 } else { 0.3 } * fg.a);
        return root.child(
            col().key("shelf-drop").w_full().grow(1.0).min_h(0.0).gap(4.0).center().radius(s.cfg.radius(16.0))
                .fill(fg.alpha(if s.shelf.dropping { 0.08 } else { 0.0 } * fg.a)).border(1.5, line).border_dash(6.0, 5.0)
                .child(icon(&icons::DOWNLOAD, 26.0).color(muted).a11y_hidden())
                .child(text("Drop files here").font(s.cfg.font(15.0, 600.0)).color(fg).mt(4.0))
                .child(text("Stash files here. Drag them out when you need them.").font(s.cfg.font(12.0, 400.0)).color(muted)),
        );
    }

    let mut files = row().key("shelf-files").gap(10.0).items_start();
    for path in &s.cfg.shelf {
        let name = file_name(path);
        let (out, moved) = (path.clone(), path.clone());
        let (remove, target, picked) = (path.clone(), path.clone(), path.clone());
        let selected = s.shelf.selected.contains(path);
        let label = if s.shelf.renaming.as_ref() == Some(path) {
            text_input(&s.shelf.name, s.cfg.font(11.0, 500.0).lh(14.0)).key("shelf-rename").label("Name").single_line().w_full()
                .color(fg).fill(fg.alpha(0.1 * fg.a)).radius(4.0)
                .on_edit(|s: &mut Island| &mut s.shelf.name).on_submit(finish_rename)
                .on_input_key(|s: &mut Island, ev: &KeyEvent, _| ev.key == Key::Escape && s.shelf.renaming.take().is_some())
        } else {
            text(&name).font(s.cfg.font(11.0, 500.0)).color(fg).w_full().align(rune::Align::Center).max_lines(2).wrap_anywhere().a11y_hidden()
        };
        let local = unsynced(path);
        let tile = col().key(format!("shelf-{}", path.display())).role("button").label(if local { format!("{name}, not synced") } else { name.clone() }).focusable(true).checked(selected)
            .w(84.0).padding(8.0).gap(6.0).items_center().radius(s.cfg.radius(12.0))
            .fill(if selected { accent::blue().alpha(0.22) } else { fg.alpha(0.0) })
            .hover(if selected { accent::blue().alpha(0.3) } else { fg.alpha(0.08 * fg.a) }).press(fg.alpha(0.14 * fg.a))
            .on_press(move |s: &mut Island, tx: &mut Tx| select(s, &picked, tx.mods()))
            .transition(Transition::opacity())
            .drag_out(move |_: &Island| Some(DragItem::new().file(&out)))
            .on_drag_end(move |s: &mut Island, outcome, _| {
                if outcome == DragOutcome::Moved { s.save(|c| c.shelf.retain(|f| *f != moved)); s.sync_shelf() }
                // Back over the Island, the drop decides.
                if !s.shelf.dropping { s.set_mode(Mode::Still) }
            })
            .on_secondary_press(move |s: &mut Island, at, _| { s.shelf.menu = Some((target.clone(), at)); s.open_select = Some(MENU) })
            .child(
                el().size(52.0, 52.0).center().radius(s.cfg.radius(12.0)).fill(fg.alpha(0.08 * fg.a))
                    .child(icon(&icons::FILE, 24.0).color(fg).a11y_hidden())
                    .child(
                        el().key("remove").role("button").label(format!("Remove {name}")).focusable(true)
                            .pin(None, Some(-4.0), Some(-4.0), None).size(18.0, 18.0).center().radius(9.0)
                            .fill(fg.alpha(0.25 * fg.a)).hover(fg.alpha(0.4 * fg.a))
                            .child(icon(&icons::X, 11.0).color(fg).a11y_hidden())
                            .on_press(move |s: &mut Island| { s.save(|c| c.shelf.retain(|f| *f != remove)); s.sync_shelf() }),
                    ),
            )
            .child(label);
        let tile = if local { tile.child(text("Not synced").font(s.cfg.font(10.0, 500.0)).color(muted).a11y_hidden()) } else { tile };
        files = files.child(menu(s, path, tile, layer));
    }
    let root = root.child(el().key("shelf-scroll").w_full().grow(1.0).min_h(0.0).scroll_x().child(files));
    if s.shelf.failed.is_empty() { root } else { root.child(failures(s)) }
}

/// The files a conversion of several left out, and why; a long list scrolls.
fn failures(s: &Island) -> El {
    let mut list = col().key("shelf-failed-list").w_full();
    for (i, (name, why)) in s.shelf.failed.iter().enumerate() {
        list = list.child(text(format!("Couldn't convert {name}: {why}")).key(format!("failed-{i}")).font(s.cfg.font(12.0, 500.0).lh(16.0)).color(accent::red()).w_full().wrap_anywhere());
    }
    row().key("shelf-failed").role("alert").w_full().gap(8.0).items_start()
        .child(el().key("shelf-failed-scroll").grow(1.0).min_w(0.0).max_h(48.0).scrolls().child(list))
        .child(tool(s, "shelf-failed-close", &icons::X, "Dismiss").on_press(|s: &mut Island| s.shelf.failed.clear()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_selects_and_new_folder_moves_the_selection_in() {
        use crate::config::{Config, ShelfSynced, Store};
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        let (a, b) = (PathBuf::from("/a"), PathBuf::from("/b"));
        select(&mut s, &a, Mods::default());
        select(&mut s, &b, Mods { shift: true, ..Mods::default() });
        assert_eq!(s.shelf.selected, [a.clone(), b.clone()]);
        select(&mut s, &a, Mods { cmd: true, ..Mods::default() });
        assert_eq!(s.shelf.selected, [b.clone()], "a modified press takes one out");
        select(&mut s, &b, Mods::default());
        assert!(s.shelf.selected.is_empty(), "pressing the only selected file clears it");

        let dir = std::env::temp_dir().join(format!("ripple-shelf-group-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for f in ["a.txt", "b.txt", "sub/a.txt"] { std::fs::write(dir.join(f), f).unwrap() }
        let clash = [dir.join("a.txt"), dir.join("sub/a.txt")];
        assert!(group(&clash).is_err() && !dir.join("New Folder").exists(), "two of one name make nothing");
        assert!(group(&[dir.join("b.txt"), dir.join("gone.txt")]).is_err());
        assert!(dir.join("b.txt").exists() && !dir.join("New Folder").exists(), "a failure puts moved files back");
        let out = group(&[dir.join("a.txt"), dir.join("b.txt")]).unwrap();
        assert_eq!(out, dir.join("New Folder"));
        assert_eq!(std::fs::read_to_string(out.join("b.txt")).unwrap(), "b.txt");
        assert_eq!(group(&[dir.join("sub/a.txt")]).unwrap(), dir.join("sub/New Folder"));

        // A file Nextcloud has too stays put: moved into a folder, the sync would delete it there.
        let mut cfg = Config::default();
        (cfg.nc_mut().url, cfg.nc_mut().user) = ("https://cloud.example".into(), "me".into());
        cfg.sync.shelf.synced_with = cfg.nc().account();
        cfg.sync.shelf.record = vec![ShelfSynced { remote: format!("{}/b.txt", cfg.nc().shelf_folder()), path: dir.join("b.txt"), ..ShelfSynced::default() }];
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        new_folder(&mut s, vec![dir.join("c.txt"), dir.join("b.txt")]);
        assert!(!s.shelf.status.is_empty() && dir.join("b.txt").exists());
        // Still so with sync turned off: turned back on, it would delete the moved file there.
        let mut cfg = s.cfg.clone();
        cfg.nc_mut().url.clear();
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        new_folder(&mut s, vec![dir.join("b.txt")]);
        assert!(!s.shelf.status.is_empty() && dir.join("b.txt").exists(), "sync off");
        // A running sync may be uploading a file it has no record of yet.
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        s.shelf.sync.running = true;
        std::fs::write(dir.join("c.txt"), "c").unwrap();
        new_folder(&mut s, vec![dir.join("c.txt")]);
        assert!(!s.shelf.status.is_empty() && dir.join("c.txt").exists(), "sync running");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tracked_files_join_once_stay_off_nextcloud_and_follow_a_rename() {
        use crate::config::{Config, Store};
        use crate::track::Found;
        let dir = PathBuf::from("/dl");
        let at = |n: &str| PathBuf::from(format!("/dl/{n}"));
        let mut s = Island::new(Store::memory(Config { shelf: vec![at("mine")], shelf_folders: vec![dir.clone()], ..Config::default() }), Vec::new());
        let report = |found: &[(&str, Option<&str>)]| Report { folder: dir.clone(), readable: true, found: found.iter().map(|(p, was)| Found { path: at(p), was: was.map(at) }).collect() };
        s.shelf_found(report(&[("a", None), ("b", None), ("mine", None)]));
        assert_eq!(s.cfg.shelf, [at("b"), at("a"), at("mine")], "newest first; one already there stays put");
        assert_eq!(s.cfg.shelf_tracked, [at("a"), at("b")], "and stays the user's");

        s.shelf_found(report(&[("a2", Some("a")), ("old2", Some("old")), ("mine2", Some("mine"))]));
        assert_eq!(s.cfg.shelf, [at("b"), at("a2"), at("mine")], "only a tracked file on the Shelf is followed to its new name");

        // What Ripple makes from a tracked file would carry its contents to Nextcloud.
        shelve(&mut s, &[at("a2")], &[], at("a2.zip"));
        shelve(&mut s, &[at("b")], &[at("b")], at("b2"));
        shelve(&mut s, &[at("mine")], &[], at("mine.zip"));
        assert_eq!(s.cfg.shelf, [at("mine.zip"), at("a2.zip"), at("b2"), at("a2"), at("mine")]);
        let tracked = |s: &Island| s.cfg.shelf.iter().filter(|f| s.cfg.shelf_tracked.contains(f)).cloned().collect::<Vec<_>>();
        assert_eq!(tracked(&s), [at("a2.zip"), at("b2"), at("a2")]);
        assert_eq!(s.shelf_syncs(), [at("mine.zip"), at("mine")]);

        // Converted together, each copy follows its own source.
        let mut both = Island::new(Store::memory(s.cfg.clone()), Vec::new());
        shelve_made(&mut both, vec![(at("a2"), at("a2.png")), (at("mine"), at("mine.png"))]);
        assert_eq!(both.cfg.shelf[..2], [at("a2.png"), at("mine.png")]);
        assert_eq!(both.shelf_syncs(), [at("mine.png"), at("mine.zip"), at("mine")]);

        // Cleared and undone, they are still tracked files; dropped by hand, the file is the user's.
        let gone = std::mem::take(&mut s.cfg.shelf);
        s.undo = Some(Undo::Shelf(gone));
        s.shelf_found(report(&[("c", None)]));
        s.undo();
        assert_eq!(tracked(&s), [at("c"), at("a2.zip"), at("b2"), at("a2")]);
        s.cfg.shelf.retain(|f| *f != at("c"));
        s.drop_files(&[at("c"), at("a2")], &mut Tx::default());
        assert_eq!(tracked(&s), [at("a2"), at("a2.zip"), at("b2")], "one already there keeps its mark: a drag that came back is no drop by hand");

        // Taken off while it converts, with another file found meanwhile: the copy still counts as tracked.
        s.shelf.jobs = 1;
        s.cfg.shelf.retain(|f| *f != at("b2"));
        s.shelf_found(report(&[("d", None)]));
        shelve(&mut s, &[at("b2")], &[], at("b2.mp3"));
        s.shelf.jobs = 0;
        assert!(!s.shelf_syncs().contains(&at("b2.mp3")));

        let many: Vec<String> = (0..TRACKED + 5).map(|i| format!("n{i}")).collect();
        s.shelf_found(report(&many.iter().map(|n| (n.as_str(), None)).collect::<Vec<_>>()));
        assert_eq!((tracked(&s).len(), s.cfg.shelf[0].clone()), (TRACKED, at(&format!("n{}", TRACKED + 4))));
        assert!([at("mine"), at("c"), at("mine.zip")].iter().all(|f| s.cfg.shelf.contains(f)), "the user's own files never leave for them");

        s.cfg.shelf_folders.clear();
        s.shelf_found(report(&[("late", None)]));
        assert!(!s.cfg.shelf.contains(&at("late")), "untracked while it looked");
    }

    #[test]
    fn a_move_to_another_drive_copies_then_deletes() {
        let dir = std::env::temp_dir().join(format!("ripple-shelf-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
        std::fs::create_dir_all(dir.join("to")).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        std::fs::write(dir.join("docs/sub/b.txt"), "world").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("sub/b.txt", dir.join("docs/link")).unwrap();
        let hidden = |d: &Path| std::fs::read_dir(d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')).count();

        move_across(&dir.join("a.txt"), &dir.join("to/a.txt")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("to/a.txt")).unwrap(), "hello");
        assert!(!dir.join("a.txt").exists());
        move_across(&dir.join("docs"), &dir.join("to/docs")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("to/docs/sub/b.txt")).unwrap(), "world");
        #[cfg(unix)]
        assert_eq!(std::fs::read_link(dir.join("to/docs/link")).unwrap(), Path::new("sub/b.txt"), "a link stays a link");
        assert!(!dir.join("docs").exists());
        assert_eq!((hidden(&dir), hidden(&dir.join("to"))), (0, 0), "no copy or set-aside original is left");

        // A failed copy leaves the source and nothing beside the destination; nothing is overwritten.
        assert!(move_across(&dir.join("to/a.txt"), &dir.join("nowhere/a.txt")).is_err());
        assert!(dir.join("to/a.txt").exists() && !dir.join("nowhere").exists());
        std::fs::write(dir.join("b.txt"), "other").unwrap();
        assert!(move_across(&dir.join("b.txt"), &dir.join("to/a.txt")).is_err());
        assert_eq!([std::fs::read_to_string(dir.join("b.txt")).unwrap(), std::fs::read_to_string(dir.join("to/a.txt")).unwrap()], ["other", "hello"]);
        assert!(move_across(&dir.join("gone.txt"), &dir.join("to/gone.txt")).is_err());
        assert_eq!(hidden(&dir.join("to")), 0, "a partial copy is removed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn image_actions_keep_originals_and_only_keep_compressed_copies_that_save_space() {
        let dir = std::env::temp_dir().join(format!("ripple-shelf-images-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("photo.BMP");
        image::RgbImage::new(128, 64).save(&src).unwrap();
        let original = std::fs::read(&src).unwrap();
        assert!(convert::image_actions(&[src.clone(), dir.join("notes.txt")]).is_empty());
        let actions = convert::image_actions(&[src.clone(), dir.join("other.jpg")]);
        let action = |ext| *actions.iter().find(|a| a.ext() == ext).unwrap();
        for ext in ["jpg", "webp"] {
            let copy = convert_to(&src, action(ext)).unwrap().unwrap();
            assert!(copy.metadata().unwrap().len() < original.len() as u64);
            assert_eq!(image::image_dimensions(copy).unwrap(), (128, 64));
        }
        let png = dir.join("clear.png");
        image::RgbaImage::new(8, 1).save(&png).unwrap();
        let quarter = actions.iter().find(|a| a.label.contains("25%")).unwrap();
        let resized = convert_to(&png, quarter).unwrap().unwrap();
        assert_eq!(resized, dir.join("clear 2.png"));
        assert_eq!(image::open(resized).unwrap().to_rgba8(), image::RgbaImage::new(2, 1));
        assert_eq!(convert_to(&png, action("jpg")).unwrap(), None);
        let bad = dir.join("bad.png");
        std::fs::write(&bad, "invalid").unwrap();
        let (made, failed) = convert_each(&[png, bad, src.clone()], action("jpg"), &Tracker::default());
        assert_eq!(made, [(src.clone(), dir.join("photo 2.jpg"))]);
        assert!(matches!(failed.as_slice(), [(name, _)] if name == "bad.png"), "{failed:?}");
        assert!(!dir.join("clear.jpg").exists());
        assert_eq!(std::fs::read(&src).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_conversion_lands_beside_its_source_and_never_over_a_file() {
        let dir = std::env::temp_dir().join(format!("ripple-shelf-convert-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("My.photo.png");
        image::RgbImage::new(2, 2).save(&src).unwrap();
        let jpeg = convert::targets(&src).find(|f| f.ext() == "jpg").unwrap();
        assert_eq!(convert_to(&src, jpeg).unwrap().unwrap(), dir.join("My.photo.jpg"));
        assert_eq!(convert_to(&src, jpeg).unwrap().unwrap(), dir.join("My.photo 2.jpg"));
        assert!(src.exists(), "the source stays");
        std::fs::write(dir.join("bad.png"), "not an image").unwrap();
        assert!(convert_to(&dir.join("bad.png"), jpeg).is_err());
        assert!(!dir.join("bad.jpg").exists(), "a failed conversion leaves nothing");

        // One bad file among good ones is named, and the ones after it are still converted.
        std::fs::copy(&src, dir.join("last.png")).unwrap();
        let (made, failed) = convert_each(&[src.clone(), dir.join("bad.png"), dir.join("last.png")], jpeg, &Tracker::default());
        assert_eq!(made, [(src, dir.join("My.photo 3.jpg")), (dir.join("last.png"), dir.join("last.jpg"))]);
        assert!(matches!(failed.as_slice(), [(name, why)] if name == "bad.png" && !why.is_empty()), "{failed:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_batch_converted_in_a_tracked_folder_is_not_found_as_new() {
        let dir = std::env::temp_dir().join(format!("ripple-batch-tracked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("photo.png");
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/icon.png"), &src).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let tracker = Tracker::default();
        tracker.set(std::slice::from_ref(&dir), move |r: Report| { let _ = tx.send(r.found); });
        // New files are written until the watcher finds one: it has had its first look by then.
        let found = |name: &str| -> Vec<PathBuf> {
            (0..40).find_map(|i| { std::fs::write(dir.join(format!("{name}{i}")), "x").unwrap(); rx.recv_timeout(std::time::Duration::from_millis(500)).ok() }).unwrap().into_iter().map(|f| f.path).collect()
        };
        found("before");
        let jpeg = convert::targets(&src).find(|f| f.label == "JPEG").unwrap();
        let (made, _) = convert_each(std::slice::from_ref(&src), jpeg, &tracker);
        // Settled for longer than what is written after it.
        let mut after = Vec::new();
        while !after.iter().any(|f: &PathBuf| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with("after"))) { after.extend(found("after")) }
        assert!(!after.contains(&made[0].1), "{after:?}");
        tracker.set(&[], |_: Report| {});
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_menu_converts_the_selection_its_file_is_in_to_formats_all_of_it_can_take() {
        use crate::config::{Config, Store};
        let labels = |files: &[&str]| convert::common_targets(&files.iter().map(PathBuf::from).collect::<Vec<_>>()).iter().map(|f| f.label).collect::<Vec<_>>();
        assert_eq!(labels(&["a.png", "b.JPG"]), ["WebP (lossless)", "TIFF"], "neither's own format");
        assert_eq!(labels(&["a.wav", "b.mp4"]), ["MP3"], "a video's sound");
        assert_eq!(labels(&["a.heic", "b.png"]), ["JPEG", "WebP (lossless)", "TIFF"]);
        assert_eq!(labels(&["a.docx", "b.xlsx"]), ["PDF"]);
        assert!(labels(&["a.docx", "b.png"]).is_empty());
        assert!(labels(&["a.png", "b.mp4"]).is_empty() && labels(&["a.png", "b.txt"]).is_empty() && labels(&[]).is_empty());

        let files = ["/a.png", "/b.png", "/c.png"].map(PathBuf::from);
        let mut s = Island::new(Store::memory(Config { shelf: files.clone().into(), ..Config::default() }), Vec::new());
        s.shelf.selected = vec![files[1].clone(), files[0].clone()];
        assert_eq!(chosen(&s, &files[1]), files[..2], "in the Shelf's order");
        assert_eq!(chosen(&s, &files[2]), files[2..], "a file outside the selection, alone");
    }

    #[test]
    fn compress_extract_and_rename_round_trip() {
        let dir = std::env::temp_dir().join(format!("ripple-shelf-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs/sub")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("docs/loop")).unwrap();
        std::fs::write(dir.join("docs/a.txt"), "hello").unwrap();
        std::fs::write(dir.join("docs/sub/b.txt"), "world").unwrap();

        let pasted = save_new(&dir.join("Pasted"), "Pasted text", ".txt", b"hi").unwrap();
        assert_eq!(save_new(&dir.join("Pasted"), "Pasted text", ".txt", b"yo").unwrap(), dir.join("Pasted/Pasted text 2.txt"));
        assert_eq!(std::fs::read_to_string(pasted).unwrap(), "hi");

        let zip = compress(&dir.join("docs")).unwrap();
        assert_eq!(zip, dir.join("docs.zip"));
        assert!(is_zip(&zip));
        // A second archive doesn't overwrite the first.
        assert_eq!(compress(&dir.join("docs")).unwrap(), dir.join("docs 2.zip"));

        let bad = dir.join("bad.zip");
        std::fs::write(&bad, "not a zip").unwrap();
        assert!(extract(&bad).is_err());
        assert!(!dir.join("bad").exists(), "a failed extract leaves nothing");

        let out = extract(&zip).unwrap();
        assert_eq!(out, dir.join("docs 2"), "the folder `docs` is taken");
        assert_eq!(std::fs::read_to_string(out.join("docs/sub/b.txt")).unwrap(), "world");

        let a = dir.join("docs/a.txt");
        assert!(rename(&a, "b/c.txt").is_err());
        assert!(rename(&a, "").is_err() && rename(&a, "C:x").is_err());
        assert!(rename(&a, "sub").is_err(), "never over an existing entry");
        assert_eq!(rename(&a, "a.txt").unwrap(), a);
        assert_eq!(rename(&a, "c.txt").unwrap(), dir.join("docs/c.txt"));
        assert_eq!(std::fs::read_to_string(dir.join("docs/c.txt")).unwrap(), "hello");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
