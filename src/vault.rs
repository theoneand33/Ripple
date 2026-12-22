//! An Obsidian vault's files: its Markdown notes, reading one, and saving one so that an edit made
//! elsewhere (in Obsidian, by a sync) is never lost. `tabs/obsidian.rs` shows and edits them.
//!
//! On Linux and macOS a save swaps the new file with the old in one step, then looks at what it took
//! out. If that is not the text the edit began from, someone saved in between, and theirs goes back.
//! Windows can keep others from writing a file, so there a save looks and writes while it does.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The largest note the Island's editor opens.
const MAX: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
}

/// How a save ended. `Clash` left the file alone: it holds this text instead, or is gone.
#[derive(Debug, PartialEq)]
pub enum Saved { Yes, Clash(Option<String>) }

/// Every note in the vault, newest first. Hidden files and folders (`.obsidian`, `.trash`) are left
/// out, and so are links, which could lead round in circles or out of the vault.
pub fn list(root: &Path) -> Result<Vec<Note>, String> {
    let mut notes = Vec::new();
    let mut folders = vec![std::fs::read_dir(root).map_err(|e| format!("Can't read the vault: {e}"))?];
    while let Some(folder) = folders.pop() {
        for entry in folder.flatten() {
            if entry.file_name().as_encoded_bytes().starts_with(b".") { continue }
            let (Ok(kind), path) = (entry.file_type(), entry.path()) else { continue };
            if kind.is_dir() {
                // One folder that can't be read hides no other.
                folders.extend(std::fs::read_dir(&path));
            } else if kind.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
                notes.push(Note { modified: entry.metadata().and_then(|m| m.modified()).ok(), path });
            }
        }
    }
    notes.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
    Ok(notes)
}

/// A note's path in its vault as Obsidian writes it: `/` between folders, no `.md`.
pub fn name(root: &Path, path: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path).with_extension("");
    path.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// The note `[[link]]` names, by its name or its path's end, ignoring case, a `|label` and a
/// `#heading`. Of several, the one in the fewest folders.
pub fn linked<'a>(root: &Path, notes: &'a [Note], link: &str) -> Option<&'a Note> {
    let want = link.split(['|', '#']).next()?.trim().to_lowercase();
    let want = want.strip_suffix(".md").unwrap_or(&want);
    if want.is_empty() { return None }
    notes.iter().filter(|n| {
        let name = name(root, &n.path).to_lowercase();
        name.strip_suffix(want).is_some_and(|before| before.is_empty() || before.ends_with('/'))
    }).min_by_key(|n| n.path.components().count())
}

/// Whether the vault is there. An unplugged drive takes its folder away, or leaves an empty one
/// where it was mounted: its notes aren't deleted then, and nothing may be written in its place.
fn present(root: &Path) -> Result<(), String> {
    match std::fs::read_dir(root) {
        Ok(mut entries) => if entries.next().is_some() { Ok(()) } else { Err("The vault's folder is empty".into()) },
        Err(e) => Err(format!("Can't read the vault: {e}")),
    }
}

/// A note's text, or None when it is gone. Text that isn't UTF-8 is refused: saving it would change it.
pub fn read(root: &Path, path: &Path) -> Result<Option<String>, String> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX) { return Err("This note is too large to edit here".into()) }
    contents(root, path)
}

/// `read` for a note already open, which may have grown past the limit since.
fn contents(root: &Path, path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "This note isn't UTF-8 text".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => present(root).map(|()| None),
        Err(e) => Err(format!("Can't read this note: {e}")),
    }
}

/// Saves `text` as the note, if the file still holds one of `known`: the text the edit began from,
/// or one Ripple saved since.
pub fn save(root: &Path, path: &Path, known: &[String], text: &str) -> Result<Saved, String> {
    match contents(root, path)? {
        Some(now) if now == text => return Ok(Saved::Yes),
        Some(now) if known.contains(&now) => {}
        now => return Ok(Saved::Clash(now)),
    }
    match place(path, known, text) {
        Ok(true) => Ok(Saved::Yes),
        Ok(false) => Ok(Saved::Clash(contents(root, path)?)),
        Err(e) => Err(format!("Can't save this note: {e}")),
    }
}

/// Writes `text` to a new file beside the note, or in the vault itself when the note's folder is gone.
pub fn copy(root: &Path, path: &Path, text: &str) -> Result<PathBuf, String> {
    present(root)?;
    copy_to(path.parent().filter(|p| p.is_dir()).unwrap_or(root), path, text)
}

/// Writes `text` to a new file in `folder`, named after the note.
pub fn copy_to(folder: &Path, path: &Path, text: &str) -> Result<PathBuf, String> {
    copy_in(folder, &path.file_stem().unwrap_or_default().to_string_lossy(), text.as_bytes()).map_err(|e| format!("Can't save a copy: {e}"))
}

fn copy_in(folder: &Path, stem: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let mut n = 1;
    loop {
        let path = folder.join(if n == 1 { format!("{stem} (Ripple copy).md") } else { format!("{stem} (Ripple copy {n}).md") });
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                let written = file.write_all(bytes).and_then(|()| file.sync_all());
                if written.is_err() { let _ = std::fs::remove_file(&path); }
                return written.map(|()| path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Makes `text` the note if it holds one of `known`; false if it doesn't, and is left as it was.
#[cfg(unix)]
fn place(path: &Path, known: &[String], text: &str) -> std::io::Result<bool> {
    // Never over a file already there: one left by a crash may be the only copy of an edit.
    let free = |n: &PathBuf| n.symlink_metadata().is_err();
    let new = (0..).map(|n| path.with_file_name(format!(".ripple-{}-{n}.tmp", std::process::id()))).find(free).unwrap_or_default();
    write_like(path, &new, text)?;
    replace(path, &new, known, text)
}

/// While the file is open here nobody else can write, move or delete it, and it doesn't open while
/// someone is writing it. (`ReplaceFileW` moves the old file out and the new one in as two steps,
/// and an edit that lands between them is lost.)
#[cfg(windows)]
fn place(path: &Path, known: &[String], text: &str) -> std::io::Result<bool> {
    use std::io::{Read, Seek};
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 1;
    let mut file = match std::fs::File::options().read(true).write(true).share_mode(FILE_SHARE_READ).open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        file => file?,
    };
    let mut old = Vec::new();
    file.read_to_end(&mut old)?;
    if !known.iter().any(|k| k.as_bytes() == old) { return Ok(false) }
    let mut write = |bytes: &[u8]| {
        // The room first: a full disk fails here, the old text still whole.
        if bytes.len() > old.len() { file.set_len(bytes.len() as u64)? }
        file.rewind()?;
        file.write_all(bytes)?;
        file.set_len(bytes.len() as u64)?;
        file.sync_all()
    };
    if let Err(e) = write(text.as_bytes()) { let _ = write(&old); return Err(e) }
    Ok(true)
}

/// Writes `text` to `new` with `path`'s permissions. Fails if `path` itself can't be written:
/// a swap would get round a note's being read-only.
#[cfg(unix)]
fn write_like(path: &Path, new: &Path, text: &str) -> std::io::Result<()> {
    let old = std::fs::File::options().write(true).open(path)?.metadata()?;
    let mut file = std::fs::File::create_new(new)?;
    let mut write = || {
        file.write_all(text.as_bytes())?;
        file.set_permissions(old.permissions())?;
        // The day a note was created shows in Obsidian.
        #[cfg(target_os = "macos")]
        if let Ok(created) = old.created() { file.set_times(std::os::macos::fs::FileTimesExt::set_created(std::fs::FileTimes::new(), created))? }
        file.sync_all()
    };
    let written = write();
    if written.is_err() { let _ = std::fs::remove_file(new); }
    written
}

/// Puts `new` in `path`'s place if `path` holds one of `known`; false if it doesn't, and `path` is
/// as whoever wrote it left it. `new` is gone after either.
#[cfg(unix)]
fn replace(path: &Path, new: &Path, known: &[String], text: &str) -> std::io::Result<bool> {
    let ours = |file: &Path| std::fs::read(file).is_ok_and(|b| known.iter().any(|k| k.as_bytes() == b));
    let done = |placed| { let _ = std::fs::remove_file(new); Ok(placed) };
    match swap(new, path) {
        Ok(()) => {}
        // A plain rename could overwrite an edit made since the read. Keep the draft instead.
        Err(e) if cant_swap(&e) => {
            let _ = std::fs::remove_file(new);
            return Err(std::io::Error::other("This drive can't safely replace notes. Ripple will save a copy on quit."));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => return done(false),
        Err(e) => { let _ = std::fs::remove_file(new); return Err(e) }
    }
    // A writer that opened the note before the swap can still be writing to the old file.
    // Check after the swap, when opening the note by name gets the new file instead.
    #[cfg(target_os = "linux")]
    if let Err(e) = no_writer(new) {
        restore(path, new, text)?;
        return if e.kind() == ErrorKind::WouldBlock { Ok(false) } else { Err(e) };
    }
    if ours(new) { return done(true) }
    restore(path, new, text)?;
    Ok(false)
}

#[cfg(unix)]
fn restore(path: &Path, new: &Path, text: &str) -> std::io::Result<()> {
    // `new` is now someone's edit, saved since the last look. It goes back, and what it takes out
    // should be what Ripple put there; anything else is an edit newer still, which goes back in turn.
    let mut placed = Some(text.as_bytes().to_vec());
    loop {
        let theirs = std::fs::read(new).ok();
        let out = swap(new, path).and_then(|()| std::fs::read(new));
        match out {
            Ok(out) if placed.as_ref() == Some(&out) => return std::fs::remove_file(new),
            Ok(_) => placed = theirs,
            // It can't go back, or what came out can't be read: `new` is an edit under a hidden name.
            Err(e) => {
                let seen = copy_in(path.parent().unwrap_or(Path::new("")), &path.file_stem().unwrap_or_default().to_string_lossy(), b"")?;
                std::fs::rename(new, seen)?;
                return Err(e);
            }
        }
    }
}

/// A Linux read lease can only be granted when no writable descriptor is open.
/// Closing the descriptor releases it immediately. macOS restricts leases to entitled apps.
#[cfg(target_os = "linux")]
fn no_writer(path: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let fd = file.as_raw_fd();
    // Use a signal ignored by default instead of SIGIO if a writer opens another hard link.
    const F_SETSIG: libc::c_int = 10;
    // SAFETY: fd stays open for both calls, which take integer arguments.
    unsafe {
        if libc::fcntl(fd, F_SETSIG, libc::SIGURG) < 0 ||
            libc::fcntl(fd, libc::F_SETLEASE, libc::F_RDLCK as libc::c_int) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Exchanges two files in one step, so neither name is ever without a file.
#[cfg(unix)]
fn swap(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (a, b) = (c(a)?, c(b)?);
    // SAFETY: both are NUL-terminated and outlive the call.
    #[cfg(target_os = "linux")]
    let failed = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) };
    #[cfg(target_os = "macos")]
    let failed = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) };
    if failed == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(unix)]
fn cant_swap(e: &std::io::Error) -> bool { matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP)) }

#[cfg(test)]
pub mod tests {
    use super::*;

    /// An empty vault of the test's own.
    pub fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn the_list_holds_every_note_and_nothing_hidden() {
        let dir = temp("list");
        for folder in ["Projects/2026", ".obsidian", ".trash"] { std::fs::create_dir_all(dir.join(folder)).unwrap() }
        for (i, f) in ["Home.md", "Projects/2026/Plan.MD", "Projects/Plan.md", "photo.png", ".obsidian/x.md", ".trash/old.md", ".hidden.md"].iter().enumerate() {
            std::fs::write(dir.join(f), "x").unwrap();
            std::fs::File::options().write(true).open(dir.join(f)).unwrap().set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + i as u64 * 10)).unwrap();
        }
        // A link back up would never end.
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("loop")).unwrap();
        let notes = list(&dir).unwrap();
        assert_eq!(notes.iter().map(|n| name(&dir, &n.path)).collect::<Vec<_>>(), ["Projects/Plan", "Projects/2026/Plan", "Home"], "newest first");

        let link = |l: &str| linked(&dir, &notes, l).map(|n| name(&dir, &n.path));
        assert_eq!(link("home#Today|start here").as_deref(), Some("Home"));
        assert_eq!(link("Plan").as_deref(), Some("Projects/Plan"), "the one in fewer folders");
        assert_eq!(link("2026/plan.md").as_deref(), Some("Projects/2026/Plan"));
        assert_eq!((link("lan"), link("#Heading"), link("Nothing")), (None, None, None));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(list(&dir).is_err() && read(&dir, &dir.join("Home.md")).is_err(), "a missing vault is no empty one, nor its notes deleted");
    }

    #[test]
    fn a_save_replaces_only_the_text_it_began_from() {
        let dir = temp("save");
        let note = dir.join("Note.md");
        let on_disk = || std::fs::read_to_string(&note).unwrap();
        std::fs::create_dir(dir.join(".obsidian")).unwrap();
        std::fs::write(&note, "one\r\n").unwrap();
        assert_eq!(save(&dir, &note, &["one\r\n".into()], "two\r\n").unwrap(), Saved::Yes);
        assert_eq!((on_disk().as_str(), files(&dir)), ("two\r\n", vec![".obsidian".into(), "Note.md".into()]), "line ends kept, nothing left behind");
        assert_eq!(save(&dir, &note, &["one\r\n".into()], "mine").unwrap(), Saved::Clash(Some("two\r\n".into())));
        assert_eq!(on_disk(), "two\r\n");
        std::fs::remove_file(&note).unwrap();
        assert_eq!(save(&dir, &note, &["two\r\n".into()], "mine").unwrap(), Saved::Clash(None));
        assert_eq!(files(&dir), [".obsidian"], "a deleted note isn't brought back");
        // Where a drive was mounted, an empty folder stays: that deletes no note, and takes no copy.
        std::fs::remove_dir(dir.join(".obsidian")).unwrap();
        assert!(read(&dir, &note).is_err() && save(&dir, &note, &["two\r\n".into()], "mine").is_err() && copy(&dir, &note, "mine").is_err());
        assert_eq!(files(&dir), [""; 0]);

        // Grown past what opens, a note still saves.
        std::fs::write(&note, "x").unwrap();
        let long = "x".repeat(MAX as usize + 1);
        assert_eq!(save(&dir, &note, &["x".into()], &long).unwrap(), Saved::Yes);
        assert_eq!(save(&dir, &note, &[long], "short").unwrap(), Saved::Yes);

        std::fs::write(&note, b"caf\xe9").unwrap();
        assert!(read(&dir, &note).is_err() && save(&dir, &note, &["caf".into()], "x").is_err(), "not UTF-8");
        assert_eq!(std::fs::read(&note).unwrap(), b"caf\xe9");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The gap no look can close: they save after the last look and before the swap.
    #[cfg(unix)]
    #[test]
    fn an_edit_that_lands_during_a_save_goes_back() {
        let dir = temp("race");
        let (note, new) = (dir.join("Note.md"), dir.join(".new.tmp"));
        std::fs::write(&note, "base").unwrap();
        write_like(&note, &new, "mine").unwrap();
        std::fs::write(&note, "theirs").unwrap();
        assert!(!replace(&note, &new, &["base".into()], "mine").unwrap());
        assert_eq!((std::fs::read_to_string(&note).unwrap().as_str(), files(&dir)), ("theirs", vec!["Note.md".into()]));

        // Deleted in that moment, it stays deleted.
        write_like(&note, &new, "mine").unwrap();
        std::fs::remove_file(&note).unwrap();
        assert!(!replace(&note, &new, &["theirs".into()], "mine").unwrap());
        assert_eq!(files(&dir), [""; 0]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_writer_that_opened_the_note_before_the_save_keeps_the_note() {
        let dir = temp("writer");
        let note = dir.join("Note.md");
        std::fs::write(&note, "base").unwrap();
        let mut writer = std::fs::File::options().write(true).open(&note).unwrap();
        assert_eq!(save(&dir, &note, &["base".into()], "mine").unwrap(), Saved::Clash(Some("base".into())));
        writer.write_all(b"theirs").unwrap();
        drop(writer);
        assert_eq!(read(&dir, &note).unwrap().as_deref(), Some("theirs"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A longer text, then a shorter one: nothing of the longer stays.
    #[test]
    fn a_shorter_save_leaves_no_tail() {
        let dir = temp("short");
        let note = dir.join("Note.md");
        std::fs::write(&note, "one").unwrap();
        for (known, text) in [("one", "a longer text"), ("a longer text", "b"), ("b", "")] {
            assert_eq!(save(&dir, &note, &[known.into()], text).unwrap(), Saved::Yes);
            assert_eq!(std::fs::read_to_string(&note).unwrap(), text);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another program saves over and over while Ripple does: its last save stays, or was read by
    /// Ripple before Ripple's own replaced it.
    #[test]
    fn no_edit_is_lost_while_both_save_at_once() {
        let dir = temp("both");
        let note = dir.join("Note.md");
        std::fs::write(&note, "start").unwrap();
        let writer = std::thread::spawn({
            let (dir, note) = (dir.clone(), note.clone());
            move || for i in 0..200 {
                // As a sync does: a whole new file moved over the note.
                let from = dir.join("incoming");
                std::fs::write(&from, format!("theirs {i}")).unwrap();
                // Windows refuses while Ripple has the note open for a moment.
                while std::fs::rename(&from, &note).is_err() { std::thread::yield_now() }
            }
        });
        let (mut n, mut replaced) = (0, String::new());
        while !writer.is_finished() {
            n += 1;
            let Ok(Some(known)) = read(&dir, &note) else { continue };
            if save(&dir, &note, std::slice::from_ref(&known), &format!("mine {n}")) == Ok(Saved::Yes) && known.starts_with("theirs") { replaced = known }
        }
        writer.join().unwrap();
        let last = std::fs::read_to_string(&note).unwrap();
        assert!([&last, &replaced].contains(&&"theirs 199".to_string()), "the note holds {last}, and {replaced} was the last replaced");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_never_replaces_a_file() {
        let dir = temp("copy");
        let gone = dir.join("Gone/Note.md");
        std::fs::write(dir.join("Home.md"), "x").unwrap();
        for text in ["a", "b"] { copy(&dir, &gone, text).unwrap(); }
        assert_eq!(files(&dir), ["Home.md", "Note (Ripple copy 2).md", "Note (Ripple copy).md"]);
        assert_eq!(std::fs::read_to_string(dir.join("Note (Ripple copy).md")).unwrap(), "a");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_permissions_and_respects_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("mode");
        let note = dir.join("Note.md");
        std::fs::write(&note, "one").unwrap();
        std::fs::set_permissions(&note, std::fs::Permissions::from_mode(0o640)).unwrap();
        save(&dir, &note, &["one".into()], "two").unwrap();
        assert_eq!(std::fs::metadata(&note).unwrap().permissions().mode() & 0o777, 0o640);
        std::fs::set_permissions(&note, std::fs::Permissions::from_mode(0o440)).unwrap();
        // Root may write anything.
        if unsafe { libc::geteuid() } != 0 { assert!(save(&dir, &note, &["two".into()], "three").is_err()) }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
