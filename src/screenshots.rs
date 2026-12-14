//! Screenshots the OS's own tool saves: the folders each tool saves into, which new files there
//! are screenshots, and the alert for one. A click on the alert opens the file (`Island::drag`).
//!
//! - Windows: the Screenshots known folder, where Win+PrtScn and the Snipping Tool save.
//! - macOS: the folder set for screenshots (`com.apple.screencapture location`, else the Desktop).
//!   Only files the screenshot tool marked as a screen capture count.
//! - Linux: Pictures/Screenshots (GNOME, and KDE Spectacle's default), and the folders Spectacle
//!   and Flameshot are set to save into.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rune::{Pixels, Tx};

use crate::island::{Alert, Island};
use crate::track::{Report, Tracker};

/// How long the alert shows.
const SHOWN: f64 = 4.0;
/// The thumbnail's largest size, in pixels, for high-density displays.
const THUMB: (u32, u32) = (96, 64);
/// Image files only: screen recordings save beside screenshots on Windows and macOS.
const IMAGES: [&str; 8] = ["png", "jpg", "jpeg", "webp", "heic", "tif", "tiff", "bmp"];

#[derive(Default)]
pub struct Screenshots {
    tracker: Tracker,
    /// The screenshot the alert shows, and its thumbnail when the image could be read.
    pub shown: Option<(PathBuf, Option<Pixels>)>,
    /// When Ripple's own capture completed: Windows' Snipping Tool may autosave it then.
    ours: Option<SystemTime>,
}

impl Screenshots {
    /// A pending selection has saved nothing to suppress, and may be canceled.
    pub fn taking(&mut self) { self.ours = None }

    /// Only Windows autosaves Ripple's capture into a watched folder: macOS uses a temporary
    /// file, and Linux's portal file is removed after reading. Cancellation saves nothing.
    pub fn taken(&mut self, saved: bool) {
        self.ours = (saved && cfg!(windows)).then(SystemTime::now);
    }

    /// Whether a file written at `at` came from Ripple's own capture. Filesystem times can be a
    /// moment coarse, and the tool saves a moment after it hands the shot over.
    fn ours(&self, at: SystemTime) -> bool {
        self.ours.is_some_and(|completed| at + Duration::from_secs(1) >= completed && at <= completed + Duration::from_secs(3))
    }
}

impl Island {
    /// Watches the screenshot folders while the alerts are on. Finding them asks the OS (a
    /// subprocess on Linux and macOS), so it runs off the UI thread.
    pub fn screenshots_track(&mut self) {
        let Some(me) = self.me.clone() else { return };
        if !self.cfg.screenshot_alerts { return self.screenshots.tracker.set(&[], |_| {}) }
        std::thread::spawn(move || {
            let folders = folders();
            let ui = me.clone();
            let on = move |r: Report| {
                // Renamed files aren't new screenshots. The newest is the one to show.
                let Some(path) = r.found.into_iter().filter(|f| f.was.is_none() && is_screenshot(&f.path)).map(|f| f.path).next_back() else { return };
                let at = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or_else(|_| SystemTime::now());
                let thumb = thumbnail(&path);
                me.update(move |s, tx| { s.report(tx, |s, tx| s.screenshot_saved(path, at, thumb, tx)); });
            };
            // The user may have switched alerts off while the OS was answering.
            ui.update(move |s, _| {
                if s.cfg.screenshot_alerts { s.screenshots.tracker.set(&folders, on) }
            });
        });
    }

    /// A screenshot the OS saved, written at `at`: its alert shows, unless Ripple took it, the
    /// user is in Large, or it's quiet. True when it shows.
    pub fn screenshot_saved(&mut self, path: PathBuf, at: SystemTime, thumb: Option<Pixels>, tx: &mut Tx) -> bool {
        if !self.cfg.screenshot_alerts || self.screenshots.ours(at) || self.large_open() || self.quiet() { return false }
        self.screenshots.shown = Some((path, thumb));
        self.alert_mode();
        self.show_alert(Alert::Screenshot, tx.clock() + SHOWN, &[]);
        self.schedule(tx);
        true
    }

    /// Ends the visible screenshot alert and returns the file to open.
    pub fn take_screenshot_alert(&mut self) -> Option<PathBuf> {
        if self.alert() != Some(Alert::Screenshot) { return None }
        let (path, _) = self.screenshots.shown.take()?;
        self.end_alert(Alert::Screenshot);
        Some(path)
    }

    /// Opens the screenshot from either the Island's surface or its accessible Open button.
    pub fn open_screenshot_alert(&mut self) {
        if let Some(path) = self.take_screenshot_alert() {
            std::thread::spawn(move || crate::system::open_file(&path));
        }
    }
}

/// An image file the OS's screenshot tool saved.
fn is_screenshot(path: &Path) -> bool {
    let image = path.extension().and_then(|x| x.to_str()).is_some_and(|x| IMAGES.iter().any(|i| x.eq_ignore_ascii_case(i)));
    image && marked(path)
}

/// macOS's tool marks each screenshot, whatever its name in the user's language: the Desktop
/// holds much else.
#[cfg(target_os = "macos")]
fn marked(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: both strings are NUL-terminated; a null buffer of size 0 only asks the length.
    unsafe { libc::getxattr(path.as_ptr(), c"com.apple.metadata:kMDItemIsScreenCapture".as_ptr(), std::ptr::null_mut(), 0, 0, 0) >= 0 }
}
/// The folders watched hold only screenshots.
#[cfg(not(target_os = "macos"))]
fn marked(_: &Path) -> bool { true }

/// The screenshot shrunk to the alert's thumbnail; None when it can't be read (HEIC).
fn thumbnail(path: &Path) -> Option<Pixels> {
    let image = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let thumb = image.thumbnail(THUMB.0, THUMB.1).into_rgba8();
    Some(Pixels::from_rgba(thumb.width(), thumb.height(), thumb.into_raw()))
}

/// The folders the OS's screenshot tools save into.
fn folders() -> Vec<PathBuf> {
    #[cfg(windows)]
    { known_folder().into_iter().collect() }
    #[cfg(target_os = "macos")]
    {
        let Some(home) = rune::dirs::home() else { return Vec::new() };
        let set = crate::system::output("/usr/bin/defaults", &["read", "com.apple.screencapture", "location"]);
        vec![mac_folder(&home, set.as_deref())]
    }
    #[cfg(target_os = "linux")]
    {
        let Some(home) = rune::dirs::home() else { return Vec::new() };
        // With none set it answers the home folder.
        let pictures = crate::system::output("xdg-user-dir", &["PICTURES"]).map(PathBuf::from)
            .filter(|d| !d.as_os_str().is_empty() && *d != home).unwrap_or_else(|| home.join("Pictures"));
        let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|d| d.is_absolute()).unwrap_or_else(|| home.join(".config"));
        let read = |p: &str| std::fs::read_to_string(config.join(p)).unwrap_or_default();
        linux_folders(&home, &pictures, &read("spectaclerc"), &read("flameshot/flameshot.ini"))
    }
}

/// Windows' Screenshots folder, wherever it was moved. Created if missing: Windows makes it with
/// the first screenshot, which a folder that appears with a file in it would miss.
#[cfg(windows)]
fn known_folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Screenshots, KF_FLAG_CREATE, SHGetKnownFolderPath};
    let mut path = std::ptr::null_mut();
    // SAFETY: the GUID is a static; Windows allocates `path`, which is freed once copied, even on failure.
    unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_CREATE as u32, std::ptr::null_mut(), &mut path) >= 0 && !path.is_null();
        let dir = ok.then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, len)))
        });
        CoTaskMemFree(path.cast());
        dir
    }
}

/// The folder `defaults` names for screenshots (`set`), or the Desktop.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn mac_folder(home: &Path, set: Option<&str>) -> PathBuf {
    match set.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => crate::paths::expand_home(home, dir),
        None => home.join("Desktop"),
    }
}

/// Pictures/Screenshots, and the folders Spectacle (`spectacle`, its settings) and Flameshot
/// (`flameshot`) are set to save into. Pictures/Screenshots is created if missing, as GNOME
/// makes it with the first screenshot, which a folder that appears with a file in it would miss.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_folders(home: &Path, pictures: &Path, spectacle: &str, flameshot: &str) -> Vec<PathBuf> {
    let default = pictures.join("Screenshots");
    if pictures.is_dir() { let _ = std::fs::create_dir(&default); }
    let value = |text: &str, keys: &[&str]| text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        keys.contains(&k.trim()).then(|| v.trim().to_string())
    }).filter(|v| !v.is_empty());
    // Spectacle keeps a URL; Plasma 5 called the key otherwise.
    let spectacle = value(spectacle, &["imageSaveLocation", "default-save-location"])
        .map(|v| v.strip_prefix("file://").map_or_else(|| v.clone(), crate::url::percent_decode));
    let flameshot = value(flameshot, &["savePath"]);
    let mut dirs = vec![default];
    for dir in [spectacle, flameshot].into_iter().flatten().map(|d| crate::paths::expand_home(home, d.trim_end_matches('/'))) {
        if dir.is_absolute() && !dirs.contains(&dir) { dirs.push(dir) }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-shots-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn linux_watches_pictures_screenshots_and_the_folders_spectacle_and_flameshot_save_to() {
        let home = temp("home");
        let pictures = home.join("Bilder");
        std::fs::create_dir(&pictures).unwrap();
        assert_eq!(linux_folders(&home, &pictures, "", ""), [pictures.join("Screenshots")]);
        assert!(pictures.join("Screenshots").is_dir(), "made, so the first screenshot isn't missed");

        let spectacle = format!("[ImageSave]\nimageSaveLocation=file://{}/My%20Shots/\n", home.display());
        let flameshot = "[General]\nsavePath=~/Flameshot\nsavePathFixed=true\n";
        assert_eq!(linux_folders(&home, &pictures, &spectacle, flameshot), [pictures.join("Screenshots"), home.join("My Shots"), home.join("Flameshot")]);
        // Plasma 5's key; a folder named twice is watched once; an empty or relative one not at all.
        let old = format!("[GuiConfig]\ndefault-save-location=file://{}/\n", pictures.join("Screenshots").display());
        assert_eq!(linux_folders(&home, &pictures, &old, "savePath=\n"), [pictures.join("Screenshots")]);
        assert_eq!(linux_folders(&home, &pictures, "", "savePath=shots"), [pictures.join("Screenshots")]);

        // No Pictures folder: nothing is made in its place.
        let none = home.join("Pictures");
        assert_eq!(linux_folders(&home, &none, "", ""), [none.join("Screenshots")]);
        assert!(!none.exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn macos_watches_the_folder_set_for_screenshots_or_the_desktop() {
        let home = Path::new("/Users/me");
        assert_eq!(mac_folder(home, None), home.join("Desktop"));
        assert_eq!(mac_folder(home, Some("\n")), home.join("Desktop"), "an empty answer is no folder");
        assert_eq!(mac_folder(home, Some("~/Pictures/Screenshots\n")), home.join("Pictures/Screenshots"));
        assert_eq!(mac_folder(home, Some("/Volumes/Shots")), PathBuf::from("/Volumes/Shots"));
    }

    #[test]
    fn only_images_count_and_each_gets_a_thumbnail() {
        let dir = temp("images");
        let png = dir.join("Screenshot 2026-12-11 101500.PNG");
        image::RgbaImage::from_pixel(1920, 1080, image::Rgba([40, 90, 200, 255])).save_with_format(&png, image::ImageFormat::Png).unwrap();
        std::fs::write(dir.join("Screen Recording 2026-12-11.mp4"), "video").unwrap();
        std::fs::write(dir.join("notes.txt"), "text").unwrap();
        // macOS asks for its tool's mark as well, which a file written here lacks.
        assert_eq!(is_screenshot(&png), cfg!(not(target_os = "macos")));
        assert!(!is_screenshot(&dir.join("Screen Recording 2026-12-11.mp4")) && !is_screenshot(&dir.join("notes.txt")));
        let thumb = thumbnail(&png).unwrap();
        assert_eq!(thumb.size(), (96, 54), "shrunk, its shape kept");
        assert!(thumbnail(&dir.join("notes.txt")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_completed_capture_suppresses_its_autosave() {
        let mut s = Screenshots::default();
        let now = SystemTime::now();
        assert!(!s.ours(now), "none taken");
        s.taking();
        assert!(!s.ours(SystemTime::now()), "a pending selection may have been canceled");
        s.taken(true);
        assert_eq!(s.ours(SystemTime::now() + Duration::from_secs(2)), cfg!(windows), "Windows saves a moment after");
        assert!(!s.ours(SystemTime::now() + Duration::from_secs(10)), "a later one is the user's");
        assert!(!s.ours(now - Duration::from_secs(10)), "and so is an earlier one");
    }

    #[test]
    fn suppression_does_not_cover_the_time_spent_selecting() {
        let mut s = Screenshots::default();
        let completed = SystemTime::now();
        // Exercise Windows' completed-capture window on every OS.
        s.ours = Some(completed);
        assert!(!s.ours(completed - Duration::from_secs(30)), "a screenshot during the wait is the user's");
        assert!(s.ours(completed - Duration::from_secs(1)), "the autosave may precede the clipboard result");
        assert!(s.ours(completed + Duration::from_secs(3)), "or follow it");
        assert!(!s.ours(completed + Duration::from_secs(4)), "a later screenshot is the user's");
        s.taking();
        assert!(!s.ours(completed), "starting another selection clears the previous suppression");
    }

    #[test]
    fn a_canceled_or_failed_capture_does_not_suppress_screenshots() {
        let mut s = Screenshots::default();
        s.taking();
        let at = SystemTime::now();
        s.taken(false);
        assert!(!s.ours(at), "even a file saved before cancellation is the user's");
        assert!(!s.ours(at + Duration::from_secs(2)), "no grace period after cancellation or failure");
    }
}
