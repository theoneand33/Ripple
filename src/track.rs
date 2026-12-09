//! Tracked folders: finds files new in a folder, for the Shelf to list. It only reads: no file in
//! a tracked folder is ever written, moved or deleted here.
//!
//! A file is new when it is created in or moved into the folder while it is being watched. What
//! the first look finds is old, so nothing floods in at launch, or when an unplugged drive or a
//! deleted folder returns; files that arrive while nothing watches count as old too.

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

const EVERY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 2000 });
/// The longest wait between looks at a slow folder.
const SLOW: Duration = Duration::from_secs(60);
/// Looks a file must go unchanged, after the one that first saw it so, before it counts as written.
const SETTLED: u8 = 2;
/// Looks a name may miss and still be the same file: an editor's save can take it away for a moment.
const BLINK: u8 = 1;
/// Looks a vanished file is remembered, to tell a rename from a new file once the new name settles.
const FORGET: u8 = 5;

/// A new file, or an old one under a new name.
#[derive(Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    /// The name an earlier look knew it by, when it was renamed rather than new.
    pub was: Option<PathBuf>,
}

/// What a look at a folder has to tell: files found, or that reading it began to fail or work.
pub struct Report {
    pub folder: PathBuf,
    pub found: Vec<Found>,
    pub readable: bool,
}

/// A file's size and modified time. They change while it is written, and stay through a rename.
type Stamp = (u64, Option<SystemTime>);

struct Seen {
    stamp: Stamp,
    /// Looks in a row it hasn't changed for.
    still: u8,
    /// Looks in a row it has been gone for.
    missing: u8,
    /// Not new: there at the first look, found already, or put on the Shelf by the user.
    old: bool,
}

/// What the looks at one folder have seen.
struct Folder {
    dir: PathBuf,
    seen: HashMap<String, Seen>,
    /// The last look failed, or there was none yet: the next one that works finds only old files.
    away: bool,
    /// The filesystem the folder was on. An unmounted drive leaves an empty folder where it was,
    /// which reads fine, so its return shows only here.
    device: u64,
}

impl Folder {
    fn new(dir: PathBuf) -> Folder { Folder { dir, seen: HashMap::new(), away: true, device: 0 } }

    /// Looks once. `taken` are names in it the user has put on the Shelf, so never new.
    fn look(&mut self, taken: &[String]) -> std::io::Result<Vec<Found>> {
        let (device, now) = match self.list() { Ok(l) => l, Err(e) => { self.away = true; return Err(e) } };
        let baseline = std::mem::take(&mut self.away) || self.device != device;
        self.device = device;
        for (name, s) in &mut self.seen { if !now.contains_key(name) { s.missing = s.missing.saturating_add(1) } }
        for (name, stamp) in now {
            match self.seen.get_mut(&name).filter(|s| s.missing <= BLINK) {
                Some(s) => {
                    s.still = if s.stamp == stamp { s.still.saturating_add(1) } else { 0 };
                    (s.stamp, s.missing) = (stamp, 0);
                }
                None => { self.seen.insert(name, Seen { stamp, still: 0, missing: 0, old: baseline }); }
            }
        }
        for name in taken { if let Some(s) = self.seen.get_mut(name) { s.old = true } }
        // An empty file is a browser holding the name for a download: it arrives when it has content.
        let mut settled: Vec<(Option<SystemTime>, String)> = self.seen.iter()
            .filter(|(name, s)| !s.old && s.missing == 0 && s.still >= SETTLED && s.stamp.0 > 0 && !busy(&self.dir.join(name)))
            .map(|(name, s)| (s.stamp.1, name.clone())).collect();
        settled.sort();
        let found = settled.into_iter().map(|(_, name)| {
            let stamp = self.seen[&name].stamp;
            let was = self.seen.iter().find(|(_, s)| s.old && s.missing > BLINK && s.stamp == stamp).map(|(n, _)| n.clone());
            if let Some(was) = &was { self.seen.remove(was); }
            if let Some(s) = self.seen.get_mut(&name) { s.old = true }
            Found { path: self.dir.join(name), was: was.map(|w| self.dir.join(w)) }
        }).collect();
        self.seen.retain(|_, s| s.missing <= FORGET);
        Ok(found)
    }

    /// The folder's filesystem, and each file directly in it that may go on the Shelf.
    fn list(&self) -> std::io::Result<(u64, HashMap<String, Stamp>)> {
        let device = device(&std::fs::metadata(&self.dir)?);
        let mut files = HashMap::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            // The settings are JSON: one path that isn't Unicode would keep all of them from saving.
            let Ok(name) = entry.file_name().into_string() else { continue };
            let path = entry.path();
            if name.starts_with('.') || crate::downloads::is_partial(&path) { continue }
            // On Windows a listing's size can lag while the file is written; asking the file itself doesn't.
            let meta = if self.seen.get(&name).is_some_and(|s| s.old) { entry.metadata() } else { path.symlink_metadata() };
            match meta {
                Ok(m) if m.is_file() && !hidden(&m) => { files.insert(name, (m.len(), m.modified().ok())); }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                // One file that can't be asked now (Windows says so of one being deleted) holds up no other:
                // a known one stays as it was, and another is looked at again next time.
                Err(_) if !self.away => if let Some(s) = self.seen.get(&name) { files.insert(name, s.stamp); },
                // Skipped by the first look, it would be new to the next.
                Err(e) => return Err(e),
            }
        }
        Ok((device, files))
    }
}

#[cfg(unix)]
fn device(m: &Metadata) -> u64 { std::os::unix::fs::MetadataExt::dev(m) }
/// Windows drops the path of an unplugged drive, so reading it fails.
#[cfg(not(unix))]
fn device(_: &Metadata) -> u64 { 0 }

/// Hidden by an attribute rather than a leading dot.
#[cfg(windows)]
fn hidden(m: &Metadata) -> bool { std::os::windows::fs::MetadataExt::file_attributes(m) & (0x2 | 0x4) != 0 } // HIDDEN | SYSTEM
#[cfg(target_os = "macos")]
fn hidden(m: &Metadata) -> bool { std::os::macos::fs::MetadataExt::st_flags(m) & 0x8000 != 0 } // UF_HIDDEN
#[cfg(not(any(windows, target_os = "macos")))]
fn hidden(_: &Metadata) -> bool { false }

// Whether an app still has the file open to write: a copy can stall for longer than a file takes to
// settle, and Windows copies at full size from the start. Asked only of a file about to be found.

/// An open that shares no writing fails while there is a writer.
#[cfg(windows)]
fn busy(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const SHARING_VIOLATION: i32 = 32;
    // FILE_SHARE_READ | FILE_SHARE_DELETE
    std::fs::OpenOptions::new().read(true).share_mode(1 | 4).open(path).is_err_and(|e| e.raw_os_error() == Some(SHARING_VIOLATION))
}
/// The user's own apps: another user's, and a network drive's other computers, can't be seen.
#[cfg(target_os = "linux")]
fn busy(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else { return false };
    std::fs::read_dir("/proc").into_iter().flatten().flatten().filter(|p| p.file_name().as_encoded_bytes()[0].is_ascii_digit()).any(|p| {
        std::fs::read_dir(p.path().join("fd")).into_iter().flatten().flatten().any(|fd| {
            std::fs::read_link(fd.path()).is_ok_and(|f| f == path)
                && std::fs::read_to_string(p.path().join("fdinfo").join(fd.file_name())).is_ok_and(|info| to_write(&info))
        })
    })
}
/// Whether an open file's `/proc` info says it was opened to write: its flags, in octal, end in the access mode.
#[cfg(target_os = "linux")]
fn to_write(info: &str) -> bool {
    info.lines().find_map(|l| l.strip_prefix("flags:")).and_then(|f| i32::from_str_radix(f.trim(), 8).ok()).is_some_and(|f| f & libc::O_ACCMODE != libc::O_RDONLY)
}
/// `lsof` fails when nothing has the file open; each open one's access is a line: r, w or u (both).
#[cfg(target_os = "macos")]
fn busy(path: &Path) -> bool {
    path.to_str().and_then(|p| crate::system::output("/usr/sbin/lsof", &["-w", "-Fa", "--", p])).is_some_and(|out| out.lines().any(|l| l == "aw" || l == "au"))
}

#[derive(Default)]
struct Watched {
    /// Each folder with a thread, and which start of tracking it is for; None once untracked,
    /// until the thread sees it and ends. A thread stuck on a dead network folder stays its
    /// folder's one thread however often the folder is untracked and tracked again.
    folders: HashMap<PathBuf, Option<u64>>,
    starts: u64,
    /// Files in tracked folders the user put on the Shelf since their folder's last look.
    taken: Vec<PathBuf>,
}

/// The tracked folders, each looked at on a thread of its own: a slow one holds up no other.
#[derive(Clone, Default)]
pub struct Tracker(Arc<Mutex<Watched>>);

impl Tracker {
    fn lock(&self) -> MutexGuard<'_, Watched> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }

    /// Tracks exactly `folders` from now on. `on` hears from each one's thread.
    pub fn set(&self, folders: &[PathBuf], on: impl Fn(Report) + Clone + Send + 'static) {
        let mut w = self.lock();
        w.taken.retain(|p| p.parent().is_some_and(|d| folders.iter().any(|f| f == d)));
        for (dir, start) in &mut w.folders { if !folders.contains(dir) { *start = None } }
        for dir in folders {
            if w.folders.get(dir).is_some_and(Option::is_some) { continue }
            w.starts += 1;
            let start = w.starts;
            if w.folders.insert(dir.clone(), Some(start)).is_none() {
                let (me, dir, on) = (self.clone(), dir.clone(), on.clone());
                std::thread::spawn(move || me.watch(dir, on));
            }
        }
    }

    /// The user put `files` on the Shelf: one then taken off it must not be found as new.
    pub fn taken(&self, files: &[PathBuf]) {
        let mut w = self.lock();
        let files: Vec<PathBuf> = files.iter().filter(|p| p.parent().is_some_and(|d| w.folders.get(d).is_some_and(Option::is_some))).cloned().collect();
        w.taken.extend(files);
    }

    fn watch(&self, dir: PathBuf, on: impl Fn(Report)) {
        let mut folder = Folder::new(dir.clone());
        let (mut start, mut readable) = (None, true);
        loop {
            {
                let mut w = self.lock();
                let now = w.folders.get(&dir).copied().flatten();
                // Forgotten under the lock, so tracking it again starts a new thread.
                if now.is_none() { w.folders.remove(&dir); return }
                if start != now { (folder, start, readable) = (Folder::new(dir.clone()), now, true) }
            }
            let began = Instant::now();
            // Not yet removed: one put on the Shelf while this look runs must reach the next.
            let taken: Vec<PathBuf> = self.lock().taken.iter().filter(|p| p.parent() == Some(&dir)).cloned().collect();
            let names: Vec<String> = taken.iter().filter_map(|p| p.file_name()?.to_str().map(String::from)).collect();
            let looked = folder.look(&names);
            if looked.is_ok() { self.lock().taken.retain(|p| !taken.contains(p)) }
            // Said once, not on every look while the folder is away.
            let was = std::mem::replace(&mut readable, looked.is_ok());
            let found = looked.unwrap_or_default();
            if was != readable || !found.is_empty() { on(Report { folder: dir.clone(), found, readable }) }
            // A huge or slow folder is looked at less often, so this stays a small part of its time.
            std::thread::sleep((began.elapsed() * 10).clamp(EVERY, SLOW));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-track-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Writes a file with a modified time of its own, as a real write has.
    fn write(path: &Path, text: &str) {
        static TICK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(850_000_000);
        std::fs::write(path, text).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(2 * TICK.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        std::fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
    }

    /// Looks until everything has settled; the names found, and those they were renamed from.
    fn looks(f: &mut Folder) -> Vec<(String, Option<String>)> {
        let name = |p: PathBuf| p.file_name().unwrap().to_str().unwrap().to_string();
        (0..4).flat_map(|_| f.look(&[]).unwrap()).map(|x| (name(x.path), x.was.map(name))).collect()
    }
    fn new(name: &str) -> (String, Option<String>) { (name.into(), None) }

    #[test]
    fn only_files_that_arrive_and_settle_are_found() {
        let dir = temp("new");
        write(&dir.join("old.txt"), "old");
        write(&dir.join("blank.txt"), "");
        let mut f = Folder::new(dir.clone());
        assert_eq!(looks(&mut f), [], "what was there doesn't flood in");
        write(&dir.join("blank.txt"), "filled");
        assert_eq!(looks(&mut f), [], "nor when it was empty until now");

        // One that keeps growing waits, and is found once it stops.
        for n in 1..6 {
            write(&dir.join("movie.mkv"), &"x".repeat(n));
            assert_eq!(f.look(&[]).unwrap(), [], "still growing");
        }
        assert_eq!(looks(&mut f), [new("movie.mkv")]);
        assert_eq!(looks(&mut f), [], "once only");
        write(&dir.join("movie.mkv"), "edited");
        write(&dir.join("old.txt"), "edited");
        assert_eq!(looks(&mut f), [], "an edit is no new file");

        // One that stalls waits too, while the app writing it has it open.
        write(&dir.join("stalled.iso"), "half");
        let writer = std::fs::File::options().append(true).open(dir.join("stalled.iso")).unwrap();
        assert_eq!(looks(&mut f), [], "still open to write");
        drop(writer);
        let reader = std::fs::File::open(dir.join("stalled.iso")).unwrap();
        assert_eq!(looks(&mut f), [new("stalled.iso")], "a reader holds up nothing");
        drop(reader);

        // Chrome's partial file; Firefox's, with the empty file that holds the name.
        write(&dir.join("Unconfirmed 1.crdownload"), "pdf");
        write(&dir.join("b.zip.part"), "zip");
        write(&dir.join("b.zip"), "");
        write(&dir.join(".hidden"), "x");
        std::fs::create_dir(dir.join("sub")).unwrap();
        write(&dir.join("sub/deep.txt"), "x");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("old.txt"), dir.join("link.txt")).unwrap();
        assert_eq!(looks(&mut f), []);
        std::fs::rename(dir.join("Unconfirmed 1.crdownload"), dir.join("a.pdf")).unwrap();
        std::fs::rename(dir.join("b.zip.part"), dir.join("b.zip")).unwrap();
        assert_eq!(looks(&mut f), [new("a.pdf"), new("b.zip")], "a finished download shows under its own name");

        // The originals are as they were.
        assert_eq!(std::fs::read_to_string(dir.join("a.pdf")).unwrap(), "pdf");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), if cfg!(unix) { 9 } else { 8 });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rename_or_a_save_is_no_new_file() {
        let dir = temp("rename");
        write(&dir.join("old.txt"), "old");
        let mut f = Folder::new(dir.clone());
        looks(&mut f);
        std::fs::rename(dir.join("old.txt"), dir.join("older.txt")).unwrap();
        assert_eq!(looks(&mut f), [("older.txt".into(), Some("old.txt".into()))]);

        // An editor's save takes the file away for a moment: a look in that gap changes nothing.
        std::fs::rename(dir.join("older.txt"), dir.join("older.txt~")).unwrap();
        assert_eq!(f.look(&[]).unwrap(), []);
        write(&dir.join("older.txt"), "saved");
        std::fs::remove_file(dir.join("older.txt~")).unwrap();
        assert_eq!(looks(&mut f), []);

        // Deleted for good, then a new file of that name: new.
        std::fs::remove_file(dir.join("older.txt")).unwrap();
        assert_eq!(looks(&mut f), []);
        write(&dir.join("older.txt"), "again");
        assert_eq!(looks(&mut f), [new("older.txt")]);

        // One the user shelved by hand (and may have taken off since) isn't found after.
        write(&dir.join("mine.txt"), "mine");
        assert_eq!(f.look(&["mine.txt".into()]).unwrap(), []);
        assert_eq!(looks(&mut f), []);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_returns_doesnt_flood() {
        let (dir, aside) = (temp("away"), temp("aside"));
        write(&dir.join("a.txt"), "a");
        let mut f = Folder::new(dir.clone());
        looks(&mut f);
        write(&dir.join("pending.txt"), "p");
        f.look(&[]).unwrap();
        std::fs::remove_dir(&aside).unwrap();
        std::fs::rename(&dir, &aside).unwrap();
        assert!(f.look(&[]).is_err() && f.look(&[]).is_err());
        for i in 0..50 { write(&aside.join(format!("{i}.txt")), "x") }
        std::fs::rename(&aside, &dir).unwrap();
        assert_eq!(looks(&mut f), [new("pending.txt")], "only the one already on its way");
        // An unmounted drive leaves an empty folder that reads fine; its return is another filesystem.
        for i in 0..52 { let _ = std::fs::remove_file(dir.join(format!("{i}.txt"))); }
        looks(&mut f); looks(&mut f);
        f.device ^= 1;
        for i in 0..50 { write(&dir.join(format!("{i}.txt")), "x") }
        assert_eq!(looks(&mut f), []);
        write(&dir.join("new.txt"), "x");
        assert_eq!(looks(&mut f), [new("new.txt")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_name_the_settings_cant_hold_is_left_out() {
        use std::os::unix::ffi::OsStrExt;
        let dir = temp("bytes");
        let mut f = Folder::new(dir.clone());
        looks(&mut f);
        std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"caf\xe9.txt")), "x").unwrap();
        write(&dir.join("café.txt"), "x");
        assert_eq!(looks(&mut f), [new("café.txt")]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_folder_has_one_thread_that_ends_when_untracked() {
        let (a, gone) = (temp("a"), temp("gone"));
        std::fs::remove_dir(&gone).unwrap();
        write(&a.join("old.txt"), "x");
        let (tx, rx) = std::sync::mpsc::channel();
        let t = Tracker::default();
        let set = |folders: &[PathBuf]| { let tx = tx.clone(); t.set(folders, move |r| { let _ = tx.send((r.folder, r.found, r.readable)); }) };
        let wait = Duration::from_secs(20);
        set(&[a.clone(), gone.clone()]);
        assert_eq!(rx.recv_timeout(wait).unwrap(), (gone.clone(), Vec::new(), false), "said once");
        std::thread::sleep(EVERY * 20);
        assert!(rx.try_recv().is_err(), "a missing folder is no loop of errors");
        // Written until one is found: the first may come before its thread's first look.
        let (folder, found, readable) = (0..40).find_map(|i| { write(&a.join(format!("new{i}.txt")), "x"); rx.recv_timeout(wait / 40).ok() }).unwrap();
        assert!(folder == a && readable && found.iter().all(|f| f.path != a.join("old.txt")));

        // Untracked and tracked again before its thread looks: still one thread, and a fresh start.
        for _ in 0..50 { set(&[]); set(std::slice::from_ref(&a)) }
        assert!(t.lock().folders.get(&a).is_some_and(Option::is_some), "tracked; the other folder's thread may have ended");
        set(&[]);
        let until = Instant::now() + wait;
        while !t.lock().folders.is_empty() { assert!(Instant::now() < until, "a thread never ended"); std::thread::sleep(EVERY) }
        // Only the threads held the rest.
        while Arc::strong_count(&t.0) > 1 { assert!(Instant::now() < until); std::thread::sleep(EVERY) }
        std::fs::remove_dir_all(&a).unwrap();
    }
}
