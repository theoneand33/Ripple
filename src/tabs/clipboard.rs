//! Clipboard: the last 50 texts and 10 images copied anywhere, newest first. A click on one pastes
//! it into the window used before the Island (`paste`), or copies it where that can't be; several
//! can be picked and pasted in order. Pinned items stay on top and are kept across restarts; pinned images are saved as PNG
//! files in a `clipboard` folder beside prefs.json. A copy its source marked as secret or not to be
//! recorded, as password managers do, is left out. Text tools turn the newest copied text into
//! another form (case, Base64, JSON, URL encoding, a JWT's claims, a Unix time) and copy that.
//! A text can show as a QR code for a phone to read.

use rune::{ClipboardContent, ClipboardImage, Color, El, Image, Pixels, SurfaceFit, TextEdit, Transition, Tx, col, el, icon, row, text};

use super::{Scrolls, button, empty, field, pill, tool};
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

use sha2::{Digest, Sha256};

use crate::config::{Config, Pin, Tab};
use crate::icons;
use crate::island::Island;
use crate::paste;

const TEXTS: usize = 50;
const IMAGES: usize = 10;
/// The QR code's side: the tab's height inside its padding.
const QR_SIDE: f32 = super::size(crate::config::Tab::Clipboard).1 - 28.0;

/// Types a source offers beside a copy that is secret or not to be recorded: Linux, macOS (nspasteboard.org), Windows.
const PRIVATE: [&str; 4] = ["x-kde-passwordManagerHint", "org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "ExcludeClipboardContentFromMonitorProcessing"];
/// Windows' other one holds a number: 0 keeps the copy out of histories, 1 lets it in.
const HISTORY: &str = "CanIncludeInClipboardHistory";
/// How long after finding a new copy it is read again (see `Clipboard::settle`).
const SETTLE: f64 = 0.25;

/// Windows keeps a type's name in whichever case an app first used.
fn offers(types: &[String], name: &str) -> bool { types.iter().any(|t| t.eq_ignore_ascii_case(name)) }

/// Whether a copy of `text` with these `types` must not be recorded; `history` is what `HISTORY` holds.
/// A text has a type, so with none they couldn't be read. An image may have none: Windows' bitmaps have no name.
fn private(types: &[String], text: &str, history: Option<&[u8]>) -> bool {
    let kept_out = || !history.and_then(|h| h.first_chunk::<4>()).is_some_and(|n| *n != [0; 4]);
    types.is_empty() && !text.is_empty() || PRIVATE.iter().any(|p| offers(types, p)) || offers(types, HISTORY) && kept_out()
}

/// What a read of the clipboard found.
#[derive(Debug, PartialEq)]
enum Found {
    /// Nothing to record.
    Nothing,
    /// A new copy, to read again before it is recorded.
    Unsettled,
    /// A new copy to record.
    Copy,
}

#[derive(Clone)]
pub enum Content {
    Text(String),
    /// The copied PNG, and its decoded pixels for the row (None until the window has an image cache).
    Image(ClipboardImage, Option<Image>),
}

impl PartialEq for Content {
    fn eq(&self, other: &Content) -> bool {
        match (self, other) {
            (Content::Text(a), Content::Text(b)) => a == b,
            (Content::Image(a, _), Content::Image(b, _)) => a == b,
            _ => false,
        }
    }
}

impl Content {
    fn to_clipboard(&self) -> ClipboardContent {
        match self {
            Content::Text(t) => ClipboardContent::new(t.clone()),
            Content::Image(image, _) => ClipboardContent::default().with_image(image.clone()),
        }
    }

    /// `read` is this, read back. An image comes back from Windows encoded anew, so its size stands for it.
    fn is_in(&self, read: &ClipboardContent) -> bool {
        match self {
            Content::Text(t) => read.text() == t,
            Content::Image(image, _) => read.image().is_some_and(|i| i.size() == image.size()),
        }
    }

    /// For a screen reader.
    fn name(&self) -> String {
        match self {
            Content::Text(t) => super::clip(t, 200),
            Content::Image(image, _) => format!("image, {} × {}", image.size().0, image.size().1),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Category { Link, Image, Code, Colour, Text }

impl Category {
    fn of(content: &Content) -> Self {
        let Content::Text(text) = content else { return Self::Image };
        let t = text.trim();
        if crate::qr::link(t).is_some() { Self::Link }
        else if crate::config::parse_color(t).is_some() || picker_colour(t) { Self::Colour }
        else if looks_like_code(t) { Self::Code }
        else { Self::Text }
    }
}

/// The picker also copies HSL and OKLCH, which theme settings don't parse.
fn picker_colour(t: &str) -> bool {
    let Some((name, body)) = t.strip_suffix(')').and_then(|s| s.split_once('(')) else { return false };
    let number = |s: &str| s.parse::<f32>().is_ok_and(f32::is_finite);
    let percent = |s: &str| s.strip_suffix('%').is_some_and(number);
    let mut parts = body.split([',', ' ']).filter(|p| !p.is_empty());
    let (Some(x), Some(y), Some(z), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return false };
    name.eq_ignore_ascii_case("hsl") && number(x) && percent(y) && percent(z)
        || name.eq_ignore_ascii_case("oklch") && percent(x) && number(y) && number(z)
}

/// Prefer syntax over keywords alone so ordinary sentences stay in Text.
fn looks_like_code(t: &str) -> bool {
    if t.starts_with(['{', '[']) && serde_json::from_str::<serde::de::IgnoredAny>(t).is_ok() { return true }
    if t.starts_with('<') && t.ends_with('>') && t.contains("</") { return true }
    t.lines().take(32).any(|line| {
        let line = line.trim();
        let first = line.split_whitespace().next().unwrap_or_default();
        line.starts_with("#!") || line.starts_with("#include ") || line.starts_with("```")
            || line.contains("=>") || line.contains(":= ")
            || line.contains('(') && (line.ends_with(");") || line.ends_with('{') || line.ends_with("):"))
            || line.ends_with(')') && line.split_once('(').is_some_and(|(f, _)| !f.is_empty() && !f.contains(char::is_whitespace))
            || matches!(first, "let" | "const" | "var" | "val" | "static") && line.contains('=')
            || matches!(first, "fn" | "def" | "function" | "func") && line[first.len()..].split_once('(').is_some_and(|(name, _)| {
                let name = name.trim();
                name.starts_with(|c: char| c == '_' || c.is_alphabetic()) && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            })
            || matches!(first, "use" | "return" | "import") && line.ends_with(';')
            || first.eq_ignore_ascii_case("select") && (line.contains('*') || line.ends_with(';'))
                && line.split_whitespace().any(|w| w.eq_ignore_ascii_case("from"))
    })
}

#[derive(Clone)]
pub struct Clip {
    category: Category,
    pub content: Content,
    pub pinned: bool,
}

impl Clip {
    fn new(content: Content, pinned: bool) -> Self {
        Self { category: Category::of(&content), content, pinned }
    }
}

#[derive(Default)]
pub struct Clipboard {
    pub category: Option<Category>,
    /// Pinned items first, in the order pinned; then the rest, newest first.
    pub items: Vec<Clip>,
    /// The row whose button reads "Copied", and until when.
    pub copied: Option<(usize, f64)>,
    pub search: TextEdit,
    /// Keep the native subscription alive for the lifetime of the Island.
    watch: Option<rune::ClipboardSubscription>,
    changed: Arc<AtomicBool>,
    /// Wayland without data control, or XWayland bridging native apps.
    pub focused_only: bool,
    reading: bool,
    next_read: f64,
    /// The copy last recorded: an unchanged clipboard is not pushed again, so a copy holding
    /// both text and an image doesn't reshuffle the list every poll.
    last_read: Option<ClipboardContent>,
    /// A new copy the last read found, not recorded yet.
    unsettled: Option<ClipboardContent>,
    /// Where pinned images are saved; None keeps them only this run (headless).
    dir: Option<PathBuf>,
    /// The text tools show under the search.
    pub tools: bool,
    /// Why the last text tool couldn't run.
    pub tool_error: Option<String>,
    /// A press on a row picks it for pasting in order.
    pub ordering: bool,
    /// The items picked, in the order to paste them.
    picks: Vec<Content>,
    /// Why the last press only copied, or where a paste in order stopped.
    pub note: Option<String>,
    /// A paste runs: the clipboard changes by Ripple's own hand, so it isn't read.
    pasting: bool,
    /// What the last paste put on the clipboard: reading it back doesn't reorder the history.
    pasted: Vec<Content>,
    /// When to look again which window has focus, while the tab shows.
    next_follow: f64,
    /// The text shown as a QR code in place of the list, and the code; None when the text is too long for one.
    pub qr: Option<(String, Option<Pixels>)>,
}

type TextTool = fn(&str) -> Result<String, String>;

/// Each text tool's label and what it makes of a text.
pub const TOOLS: [(&str, TextTool); 10] = [
    ("UPPER", |t| Ok(t.to_uppercase())),
    ("lower", |t| Ok(t.to_lowercase())),
    ("Title", |t| Ok(title_case(t))),
    ("Base64", |t| { use base64::Engine; Ok(base64::engine::general_purpose::STANDARD.encode(t)) }),
    ("From Base64", |t| from_base64(t.trim(), false)),
    ("JSON", pretty_json),
    ("URL encode", |t| Ok(crate::url::percent_encode(t))),
    ("URL decode", |t| String::from_utf8(crate::url::percent_decode_bytes(&t.replace('+', " "))).map_err(|_| "it doesn't decode to UTF-8 text".into())),
    ("JWT", jwt),
    ("Unix time", unix_time),
];

/// Only decode names for matching. Re-encoding the remaining query could change its meaning.
fn clean_link(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.get(..4)?.eq_ignore_ascii_case("http") { return None }
    let (before_fragment, fragment) = text.split_at(text.find('#').unwrap_or(text.len()));
    let (base, query) = before_fragment.split_once('?')?;
    crate::qr::link(text)?;
    let authority = base.split_once("://")?.1.split('/').next()?;
    if authority.is_empty() { return None }
    let mut removed = false;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        let name = pair.split_once('=').map_or(pair, |(name, _)| name);
        let key = crate::url::percent_decode(name).to_ascii_lowercase();
        if key.starts_with("utm_") || matches!(key.as_str(),
            "fbclid" | "gclid" | "dclid" | "msclkid" | "twclid" | "ttclid" | "gbraid" | "wbraid" | "mc_cid" | "mc_eid") {
            removed = true;
        } else {
            kept.push(pair);
        }
    }
    if !removed { return None }
    let separator = if kept.is_empty() { "" } else { "?" };
    Some(format!("{base}{separator}{}{fragment}", kept.join("&")))
}

/// Each word's first letter upper case, the rest lower.
fn title_case(t: &str) -> String {
    let mut start = true;
    t.chars().flat_map(|c| {
        let out: Vec<char> = if start { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
        start = !c.is_alphanumeric() && c != '\'';
        out
    }).collect()
}

/// Base64, standard or URL-safe, padded or not, as UTF-8 text.
fn from_base64(t: &str, url: bool) -> Result<String, String> {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let t = t.trim_end_matches('=');
    let bytes = if url || t.contains(['-', '_']) { URL_SAFE_NO_PAD.decode(t) } else { STANDARD_NO_PAD.decode(t) };
    String::from_utf8(bytes.map_err(|_| "Not Base64")?).map_err(|_| "Not text once decoded".into())
}

/// A JWT's header and claims, as formatted JSON; the signature isn't checked.
fn jwt(t: &str) -> Result<String, String> {
    let parts: Vec<&str> = t.trim().split('.').collect();
    let [header, claims, _] = parts[..] else { return Err("Not a JWT".into()) };
    let (header, claims) = (from_base64(header, true)?, from_base64(claims, true)?);
    // Each is one JSON object on its own, so the splice below can't be fooled by a part that closes early.
    if ![&header, &claims].iter().all(|p| matches!(serde_json::from_str(p), Ok(serde_json::Value::Object(_)))) { return Err("Not a JWT".into()) }
    pretty_json(&format!(r#"{{"header":{header},"claims":{claims}}}"#)).map_err(|_| "Not a JWT".into())
}

/// JSON indented by two spaces, its keys and numbers exactly as written: checked, not re-encoded,
/// which would sort the keys and round big numbers.
fn pretty_json(t: &str) -> Result<String, String> {
    serde_json::from_str::<serde::de::IgnoredAny>(t).map_err(|_| "Not JSON")?;
    let (mut out, mut depth, mut in_str, mut escaped) = (String::new(), 0, false, false);
    let line = |out: &mut String, depth: usize| { out.push('\n'); out.push_str(&"  ".repeat(depth)) };
    let mut chars = t.trim().chars().peekable();
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            (escaped, in_str) = (!escaped && c == '\\', escaped || c != '"');
            continue;
        }
        match c {
            '"' => { in_str = true; out.push(c) }
            '{' | '[' => {
                while chars.next_if(|c| c.is_whitespace()).is_some() {}
                out.push(c);
                // An empty one stays on its line.
                match chars.next_if(|c| matches!(c, '}' | ']')) { Some(end) => out.push(end), None => { depth += 1; line(&mut out, depth) } }
            }
            '}' | ']' => { depth -= 1; line(&mut out, depth); out.push(c) }
            ',' => { out.push(c); line(&mut out, depth) }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Unix seconds (or milliseconds, past the year 5138) as the date and time on this clock.
fn unix_time(t: &str) -> Result<String, String> {
    let n: i64 = t.trim().parse().map_err(|_| "Not a Unix time")?;
    let ms = if n.unsigned_abs() >= 100_000_000_000 { n } else { n.saturating_mul(1000) };
    // 0001-01-01 to 9999-12-31 UTC, so the local offset never leaves four-digit years.
    if !(-62_135_596_800_000..=253_402_214_400_000).contains(&ms) { return Err("Not a Unix time".into()) }
    let l = rune::time::LocalTime::at(ms);
    let off = l.offset / 60;
    Ok(format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}{:02}:{:02}", l.year, l.month, l.day, l.hour, l.minute, l.second, if off < 0 { '-' } else { '+' }, off.abs() / 60, off.abs() % 60))
}

/// A pinned image's file name: its PNG's hash, so the same image is one file.
fn file_name(image: &ClipboardImage) -> String {
    let hash: String = Sha256::digest(image.png()).iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("{hash}.png")
}

/// Only names `file_name` makes are read: the prefs file can be edited by hand.
fn load_image(dir: &Path, name: &str) -> Option<ClipboardImage> {
    let stem = name.strip_suffix(".png")?;
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_hexdigit()) { return None }
    ClipboardImage::from_png(std::fs::read(dir.join(name)).ok()?)
}

impl Island {
    /// Reads after a copy, at startup and to confirm a copy. Also ends the "Copied" label.
    pub fn clipboard_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        // A click pastes into the window focused then, not when the pointer came.
        if now >= self.clipboard.next_follow && super::shows(self, Tab::Clipboard) && paste::possible() && !rune::is_headless() {
            self.clipboard.next_follow = now + 0.25;
            tx.wake_at(self.clipboard.next_follow);
            self.follow_prior();
        }
        if self.clipboard.watch.is_some() && self.clipboard.read_due(now) {
            // A slow retry covers missed notifications and temporary clipboard failures.
            // Keep the old cadence when background notifications aren't available.
            let watching = !self.clipboard.focused_only && rune::clipboard::revision().is_some();
            self.clipboard.next_read = now + if watching { 30.0 } else { 2.0 };
            tx.wake_at(self.clipboard.next_read);
            tx.read_clipboard(|s: &mut Island, content, tx| {
                let types = content.offered_types();
                if !offers(types, HISTORY) { return s.clipboard_found(content, private(types, content.text(), None), tx) }
                let content = content.clone();
                tx.read_clipboard_format(HISTORY, move |s: &mut Island, history, tx| s.clipboard_found(&content, private(content.offered_types(), content.text(), history.as_deref()), tx));
            });
        }
        let ended = self.clipboard.copied.is_some_and(|c| now >= c.1);
        if ended { self.clipboard.copied = None }
        ended
    }

    fn clipboard_found(&mut self, content: &ClipboardContent, private: bool, tx: &mut Tx) {
        self.clipboard.reading = false;
        if self.clipboard.pasting || self.clipboard.changed.load(Ordering::Relaxed) {
            self.clipboard.unsettled = None;
            tx.wake_at(tx.clock());
            return
        }
        if self.clipboard.own_paste(content) { return }
        match self.clipboard.settle(content, private) {
            Found::Nothing => {}
            Found::Unsettled => { self.clipboard.next_read = tx.clock() + SETTLE; tx.wake_at(self.clipboard.next_read) }
            // A copy from a spreadsheet or browser can carry both; the text goes on top.
            Found::Copy => {
                if let Some(image) = content.image() { self.clipboard_image(image.clone()); }
                self.clipboard.push(Content::Text(content.text().to_string()));
            }
        }
    }

    /// Adds a copied image, decoding it only when it is new.
    pub fn clipboard_image(&mut self, image: ClipboardImage) -> bool {
        let known = self.clipboard.items.iter().any(|c| matches!(&c.content, Content::Image(i, _) if *i == image));
        let pixels = if known { None } else { self.images.as_ref().map(|cache| cache.load(image.png().to_vec())) };
        self.clipboard.push(Content::Image(image, pixels))
    }

    fn copy_clip(&mut self, i: usize, tx: &mut Tx) {
        let Some(clip) = self.clipboard.items.get(i) else { return };
        tx.copy_rich(clip.content.to_clipboard());
        (self.clipboard.copied, self.clipboard.note) = (Some((i, tx.clock() + 2.0)), None);
    }

    /// A press on a row: picks it while ordering, else pastes it, or copies it and says why.
    fn press_clip(&mut self, i: usize, tx: &mut Tx) {
        if self.clipboard.ordering { return self.clipboard.pick(i) }
        let Some(clip) = self.clipboard.items.get(i) else { return };
        if let Err(why) = self.paste_clips(vec![clip.content.clone()], tx) {
            self.copy_clip(i, tx);
            self.clipboard.note = Some(format!("Copied. {why}"));
        }
    }

    fn paste_picks(&mut self, tx: &mut Tx) {
        if let Err(why) = self.paste_clips(self.clipboard.picks.clone(), tx) { self.clipboard.note = Some(format!("Nothing pasted. {why}")) }
    }

    /// Closes the Island and pastes `clips` into the window used before it, off the UI thread.
    /// An error is what to tell the user: nothing was done.
    fn paste_clips(&mut self, clips: Vec<Content>, tx: &mut Tx) -> Result<(), String> {
        if self.clipboard.pasting || clips.is_empty() { return Ok(()) }
        let target = paste::Target::of(self.prior())?;
        let me = self.me.clone().ok_or("No window to paste into")?;
        (self.clipboard.pasting, self.clipboard.note) = (true, None);
        self.close(tx);
        std::thread::spawn(move || {
            let items: Vec<ClipboardContent> = clips.iter().map(Content::to_clipboard).collect();
            let outcome = target.paste(&items);
            me.update(move |s, tx| s.paste_ended(clips, outcome, target.keys(), tx));
        });
        Ok(())
    }

    /// What couldn't be pasted is said on the tab, and by an alert while the Island is closed.
    fn paste_ended(&mut self, clips: Vec<Content>, outcome: paste::Outcome, keys: &str, tx: &mut Tx) {
        let c = &mut self.clipboard;
        let (done, all) = (outcome.pasted, clips.len());
        // Those pasted are done with; the rest stay picked, to go on from there.
        c.picks.retain(|p| !clips[..done].contains(p));
        c.ordering &= !c.picks.is_empty();
        (c.pasting, c.pasted, c.next_read) = (false, clips, 0.0);
        tx.wake_at(tx.clock());
        let Some(stop) = outcome.stopped else { return };
        let copied = !matches!(stop, paste::Stop::Replaced | paste::Stop::Clipboard);
        let (note, alert) = match all {
            1 if copied => (format!("Copied. Press {keys} to paste"), "Copied only"),
            1 => (format!("Not pasted: {}", stop.reason()), "Not pasted"),
            _ => (format!("Pasted {done} of {all}, then {}{}", stop.reason(), if copied { ". The next one is copied" } else { "" }), "Paste stopped"),
        };
        c.note = Some(note);
        if !self.large_open() {
            self.show_reminder(crate::reminders::Alert { tab: Some(Tab::Clipboard), ..crate::reminders::Alert::new(alert.into(), None) }, tx.clock());
            tx.animated();
        }
    }

    /// Runs a text tool on the newest copied text (`Clipboard::tool_source`), then copies its answer.
    fn run_tool(&mut self, tool: usize, tx: &mut Tx) {
        let c = &mut self.clipboard;
        let Some(source) = c.tool_source().map(str::to_string) else { c.tool_error = Some("Copy some text first".into()); return };
        match (TOOLS[tool].1)(&source) {
            Ok(out) if out.is_empty() => c.tool_error = Some(format!("{}: the result is empty", TOOLS[tool].0)),
            Ok(out) => self.copy_result(out, tx),
            Err(e) => c.tool_error = Some(format!("{}: {e}", TOOLS[tool].0)),
        }
    }

    fn copy_result(&mut self, out: String, tx: &mut Tx) {
        let c = &mut self.clipboard;
        c.push(Content::Text(out.clone()));
        // A matching pin stays in place, so find the result before showing "Copied".
        if let Some(i) = c.items.iter().position(|item| matches!(&item.content, Content::Text(t) if *t == out)) {
            c.tool_error = None;
            self.copy_clip(i, tx);
        }
    }

    fn toggle_clip_pin(&mut self, i: usize) {
        self.clipboard.toggle_pin(i);
        let pins = self.clipboard.pins();
        if pins == self.cfg.clipboard_pins { return }
        // An image no longer pinned loses its file.
        if let Some(dir) = &self.clipboard.dir {
            for old in &self.cfg.clipboard_pins {
                if let Pin::Image { image } = old && !pins.contains(old) && load_image(dir, image).is_some() { let _ = std::fs::remove_file(dir.join(image)); }
            }
        }
        self.save(|c| c.clipboard_pins = pins);
    }

    /// Decodes the pinned images loaded at start, once the window has an image cache.
    pub fn clipboard_decode(&mut self) {
        let Some(cache) = &self.images else { return };
        for clip in &mut self.clipboard.items {
            if let Content::Image(image, pixels @ None) = &mut clip.content { *pixels = Some(cache.load(image.png().to_vec())) }
        }
    }
}

impl Clipboard {
    pub fn watch(&mut self, wake: rune::Waker) {
        self.watch = Some(rune::clipboard::on_changed(self.notifier(wake)));
        self.next_read = 0.0;
    }

    fn notifier(&self, wake: rune::Waker) -> impl Fn() + Send + Sync + 'static {
        let changed = self.changed.clone();
        move || if !changed.swap(true, Ordering::Relaxed) { wake() }
    }

    /// Coalesce notifications while a read (including its privacy formats) or paste is in flight.
    /// A new selection must pass its own two reads, even when its text matches the previous one.
    fn read_due(&mut self, now: f64) -> bool {
        if self.pasting || self.reading { return false }
        if self.changed.swap(false, Ordering::Relaxed) {
            self.unsettled = None;
        } else if now < self.next_read { return false }
        self.reading = true;
        true
    }

    /// The items pinned last time; `dir` is the settings folder. An image whose file is gone is left out.
    pub fn new(cfg: &Config, dir: Option<&Path>) -> Clipboard {
        let dir = dir.map(|d| d.join("clipboard"));
        let items = cfg.clipboard_pins.iter().filter_map(|pin| Some(Clip::new(match pin {
            Pin::Text(t) => Content::Text(t.clone()),
            Pin::Image { image } => Content::Image(load_image(dir.as_deref()?, image)?, None),
        }, true))).collect();
        Clipboard { items, dir, ..Clipboard::default() }
    }

    /// Takes in one read. A copy and its types are read one after the other, so a password copied in
    /// between can come with the types of the copy before it or after it, and an app may add its mark
    /// a moment after the text. So a copy counts once two reads in a row find it, neither `private`.
    fn settle(&mut self, content: &ClipboardContent, private: bool) -> Found {
        // Only what the history keeps: some apps write the HTML anew for each read.
        let same = |other: &Option<ClipboardContent>| other.as_ref().is_some_and(|o| o.text() == content.text() && o.image() == content.image());
        let before = self.unsettled.take();
        if private || same(&self.last_read) { return Found::Nothing }
        if !same(&before) { self.unsettled = Some(content.clone()); return Found::Unsettled }
        self.last_read = before;
        Found::Copy
    }

    fn pinned(&self) -> usize { self.items.iter().take_while(|c| c.pinned).count() }

    /// What the text tools and Translate take: the newest copied text, the first below the pins; with none
    /// there, the first pinned text. The tools row shows it, so it is never a guess.
    pub fn tool_source(&self) -> Option<&str> {
        self.items[self.pinned()..].iter().chain(&self.items).find_map(|c| match &c.content { Content::Text(t) => Some(t.as_str()), Content::Image(..) => None })
    }

    /// Adds a copy below the pinned items; one already listed moves up there, a pinned one stays.
    /// False when nothing changed.
    pub fn push(&mut self, mut content: Content) -> bool {
        if matches!(&content, Content::Text(t) if t.is_empty()) { return false }
        let top = self.pinned();
        match self.items.iter().position(|c| c.content == content) {
            Some(i) if i <= top => return false,
            // A known image keeps the pixels it already decoded.
            Some(i) => if let (Content::Image(_, pixels @ None), Content::Image(_, Some(old))) = (&mut content, self.items.remove(i).content) { *pixels = Some(old) },
            None => {}
        }
        self.items.insert(top, Clip::new(content, false));
        // Unpinned texts and images each keep their newest few.
        let (mut texts, mut images) = (0, 0);
        self.items.retain(|c| {
            if c.pinned { return true }
            let n = if matches!(c.content, Content::Text(_)) { &mut texts } else { &mut images };
            *n += 1;
            *n <= if matches!(c.content, Content::Text(_)) { TEXTS } else { IMAGES }
        });
        let items = &self.items;
        self.picks.retain(|p| items.iter().any(|c| c.content == *p));
        // A tool's error was about the text before.
        (self.copied, self.tool_error) = (None, None);
        true
    }

    /// Whether the first read after a paste finds what it left there: known, so not recorded again.
    fn own_paste(&mut self, content: &ClipboardContent) -> bool {
        let own = std::mem::take(&mut self.pasted).iter().any(|c| c.is_in(content));
        if own { self.last_read = Some(content.clone()) }
        own
    }

    /// Picks an item to paste after those picked before, or takes it out again.
    pub fn pick(&mut self, i: usize) {
        let Some(clip) = self.items.get(i) else { return };
        self.note = None;
        match self.picks.iter().position(|p| *p == clip.content) {
            Some(at) => { self.picks.remove(at); }
            None => self.picks.push(clip.content.clone()),
        }
    }

    /// Shows a text as a QR code, made here: nothing is sent anywhere.
    pub fn show_qr(&mut self, text: &str) {
        self.qr = Some((text.into(), crate::qr::draw(text).map(|c| Pixels::from_rgba(c.side, c.side, c.rgba))));
    }

    /// Pins an item at the end of the pinned ones, or unpins it to the top of the rest.
    pub fn toggle_pin(&mut self, i: usize) {
        if i >= self.items.len() { return }
        let mut clip = self.items.remove(i);
        clip.pinned = !clip.pinned;
        // Unpinned, it goes first below the pins, which no longer count it.
        let at = self.pinned();
        self.items.insert(at, clip);
        self.copied = None;
    }

    /// The pinned items to save, writing each pinned image's file if it isn't there yet. An
    /// image that can't be written stays pinned only this run.
    fn pins(&self) -> Vec<Pin> {
        self.items.iter().filter(|c| c.pinned).filter_map(|c| match &c.content {
            Content::Text(t) => Some(Pin::Text(t.clone())),
            Content::Image(image, _) => {
                let (dir, name) = (self.dir.as_ref()?, file_name(image));
                let path = dir.join(&name);
                if !path.exists() {
                    std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, image.png())).map_err(|e| eprintln!("Ripple: could not save a pinned image: {e}")).ok()?;
                }
                Some(Pin::Image { image: name })
            }
        }).collect()
    }

    /// The items the search matches, by index; images only show with no search.
    pub fn listed(&self) -> Vec<usize> {
        let query = self.search.text.trim().to_lowercase();
        (0..self.items.len()).filter(|i| self.category.is_none_or(|cat| cat == self.items[*i].category))
            .filter(|i| query.is_empty() || matches!(&self.items[*i].content, Content::Text(t) if t.to_lowercase().contains(&query)))
            .collect()
    }
}

/// The QR code of a copied text, as large as the tab allows, beside the text.
fn qr_view(s: &Island, says: &str, code: Option<&Pixels>) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let back = tool(s, "qr-back", &icons::CHEVRON_LEFT, "Back to the clipboard").on_press(|s: &mut Island| s.clipboard.qr = None);
    let root = row().key("clipboard-qr").w_full().h_full().px(14.0).pt(14.0).pb(14.0).gap(14.0);
    let Some(code) = code else {
        return root.items_start().child(back).child(col().key("qr-too-long").role("alert").grow(1.0).h_full().center().gap(6.0).pr(28.0)
            .child(icon(&icons::QR_CODE, 26.0).color(muted).a11y_hidden())
            .child(text("Too long for a QR code").font(s.cfg.font(15.0, 600.0)).color(fg))
            .child(text(format!("This text is {} bytes. A QR code holds up to 2953.", says.len())).font(s.cfg.font(12.0, 400.0)).color(muted)));
    };
    root
        .child(col().key("qr-side").grow(1.0).min_w(0.0).h_full().gap(10.0)
            .child(back)
            .child(text(says).key("qr-says").font(s.cfg.font(13.0, 400.0).lh(18.0)).color(fg).w_full().wrap_anywhere().max_lines(9)))
        // Narrower as a tile on the Overview, where the code shrinks with it.
        .child(el().key("qr-code").role("img").label("QR code of the copied text").w(QR_SIDE).shrink().min_w(0.0).h_full().radius(s.cfg.radius(12.0))
            .pixels_fit(code, SurfaceFit::Fit))
}

pub fn view(s: &Island) -> El {
    if let Some((says, code)) = &s.clipboard.qr { return qr_view(s, says, code.as_ref()) }
    let fg = s.cfg.text();
    let mut list = col().key("clipboard-list").w_full().gap(8.0);
    let listed = s.clipboard.listed();
    if s.clipboard.items.is_empty() { list = list.child(empty(s, "Clipboard is empty")) }
    else if listed.is_empty() { list = list.child(empty(s, "No matches")) }
    let pastes = paste::possible() && s.prior().is_some();
    for i in listed {
        let clip = &s.clipboard.items[i];
        let copied = s.clipboard.copied.is_some_and(|c| c.0 == i);
        let copy = el().key("copy").role("button").label("Copy").focusable(true)
            .px(10.0).h(24.0).center().radius(s.cfg.radius(12.0))
            .fill(if copied { Color { r: 0.03, g: 0.57, b: 0.1, a: 0.4 } } else { Color::WHITE.alpha(0.15) })
            .hover(fg.alpha(0.1 * fg.a)).press(fg.alpha(0.2 * fg.a))
            .child(text(if copied { "Copied" } else { "Copy" }).key(if copied { "copied" } else { "copy-label" }).font(s.cfg.font(11.0, 500.0)).color(fg).a11y_hidden()
                .transition(Transition::blur_replace()))
            .on_press(move |s: &mut Island, tx: &mut Tx| s.copy_clip(i, tx));
        let pin = tool(s, "pin", &icons::STAR, if clip.pinned { "Unpin" } else { "Pin" }).checked(clip.pinned)
            .on_press(move |s: &mut Island| s.toggle_clip_pin(i));
        let pin = if clip.pinned { pin.fill(super::accent::orange().alpha(0.3)) } else { pin };
        let action = match &clip.content {
            Content::Text(_) => tool(s, "qr", &icons::QR_CODE, "Show as a QR code").on_press(move |s: &mut Island| {
                if let Some(Clip { content: Content::Text(t), .. }) = s.clipboard.items.get(i) { let t = t.clone(); s.clipboard.show_qr(&t) }
            }),
            Content::Image(image, pixels) => {
                let idle = s.screen_text.step == super::ScreenTextStep::Idle;
                let (image, pixels) = (image.clone(), pixels.clone());
                tool(s, "scan-image", &icons::SCAN_TEXT, "Read text and QR codes")
                    .disabled(!idle).focusable(idle).opacity(if idle { 1.0 } else { 0.4 })
                    .on_press(move |s: &mut Island| s.read_clip_image(image.clone(), pixels.clone()))
            }
        };
        let clean = match &clip.content {
            Content::Text(t) => clean_link(t).map(|url| pill(s, "clean-link", "Copy clean link")
                .on_press(move |s: &mut Island, tx: &mut Tx| s.copy_result(url.clone(), tx))),
            Content::Image(..) => None,
        };
        let content = match &clip.content {
            Content::Text(t) => text(t).a11y_hidden().font(s.cfg.font(13.0, 400.0).lh(18.0)).color(fg).grow(1.0).min_w(0.0).wrap_anywhere().max_lines(4),
            Content::Image(image, pixels) => {
                let (w, h) = image.size();
                let mut thumb = el().key("thumb").a11y_hidden().h(64.0).w(96.0).radius(s.cfg.radius(8.0)).fill(fg.alpha(0.06 * fg.a));
                if let Some(p) = pixels.as_ref().filter(|p| p.is_ready() && p.error().is_none()) { thumb = thumb.pixels_fit(p.pixels(), SurfaceFit::Fit) }
                row().grow(1.0).min_w(0.0).gap(10.0).center_y().child(thumb)
                    .child(text(format!("{w} × {h}")).font(s.cfg.font(12.0, 500.0).features("'tnum' 1")).color(fg.alpha(0.55 * fg.a)).a11y_hidden())
            }
        };
        let name = clip.content.name();
        let mut body = row().key("paste").focusable(true).grow(1.0).min_w(0.0).pl(14.0).pr(10.0).py(10.0).gap(10.0).items_start()
            .radius(s.cfg.radius(16.0)).hover(fg.alpha(0.07 * fg.a)).press(fg.alpha(0.12 * fg.a))
            // Inside its edge: the list clips what is drawn around it.
            .press_on_return().focus_ring(2.0, -2.0, super::accent::blue())
            .on_press(move |s: &mut Island, tx: &mut Tx| s.press_clip(i, tx));
        body = if s.clipboard.ordering {
            let at = s.clipboard.picks.iter().position(|p| *p == clip.content).map(|at| at + 1);
            body.role("checkbox").checked(at.is_some()).label(at.map_or_else(|| name.clone(), |n| format!("{n}: {name}"))).child(number(s, at))
        } else { body.role("button").label(format!("{} {name}", if pastes { "Paste" } else { "Copy" })) };
        list = list.child(
            row().key(format!("clip-{i}")).w_full().items_stretch()
                .radius(s.cfg.radius(16.0))
                .fill(super::card(fg))
                .child(body.child(content))
                .child(col().key("clip-tools").pl(4.0).pr(14.0).py(10.0).gap(6.0)
                    .child(row().gap(8.0).items_start().child(action).child(pin).child(copy))
                    .children(clean)),
        );
    }
    let tools = tool(s, "text-tools", &icons::TYPE, "Text tools").checked(s.clipboard.tools).on_press(|s: &mut Island| s.clipboard.tools = !s.clipboard.tools);
    let order = tool(s, "paste-order", &icons::LIST_ORDERED, "Paste in order").checked(s.clipboard.ordering).on_press(|s: &mut Island| {
        s.clipboard.ordering = !s.clipboard.ordering;
        (s.clipboard.picks, s.clipboard.note) = (Vec::new(), None);
    });
    let order = if s.clipboard.ordering { order.fill(fg.alpha(0.26 * fg.a)) } else { order };
    let mut root = col().key("clipboard").w_full().h_full().px(14.0).pt(14.0).pb(14.0).gap(10.0)
        .child(row().key("clipboard-search-row").w_full().gap(8.0).center_y()
            .child(field(s, "clipboard-search", &s.clipboard.search, "Search clipboard", |s: &mut Island| &mut s.clipboard.search, |_, _| {}))
            .children(paste::possible().then_some(order))
            .child(if s.clipboard.tools { tools.fill(fg.alpha(0.26 * fg.a)) } else { tools }));
    let mut filters = row().key("clipboard-filters").role("group").label("Clipboard category").w_full().gap(5.0);
    for (label, category) in [
        ("All", None), ("Links", Some(Category::Link)), ("Images", Some(Category::Image)),
        ("Code", Some(Category::Code)), ("Colours", Some(Category::Colour)), ("Text", Some(Category::Text)),
    ] {
        let on = s.clipboard.category == category;
        filters = filters.child(super::chip_button(s, label, label, super::accent::blue(), on)
            .px(8.0).grow(1.0).role("button").label(label).checked(on)
            .on_press(move |s: &mut Island| s.clipboard.category = category));
    }
    root = root.child(el().key("clipboard-filter-scroll").w_full().scroll_x().child(filters));
    if s.clipboard.tools {
        let source = s.clipboard.tool_source().map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "));
        root = root.child(text(source.as_deref().map_or("Copy some text to use the tools".into(), |t| format!("On: {t}"))).key("tool-source")
            .font(s.cfg.font(12.0, 500.0)).color(fg.alpha(0.55 * fg.a)).w_full().single_line().truncate());
        let mut chips = row().key("text-tool-chips").role("group").label("Text tools: run on the newest copied text").w_full().gap(6.0).flex_wrap();
        for (i, (label, _)) in TOOLS.iter().enumerate() {
            chips = chips.child(pill(s, &format!("tool-{i}"), label).on_press(move |s: &mut Island, tx: &mut Tx| s.run_tool(i, tx)));
        }
        root = root.child(chips);
        if let Some(e) = &s.clipboard.tool_error {
            root = root.child(text(e).key("tool-error").role("alert").font(s.cfg.font(12.0, 500.0)).color(super::accent::red()));
        }
    }
    let note = s.clipboard.note.as_ref().map(|note| text(note).key("clipboard-note").role("status").font(s.cfg.font(12.0, 500.0)).color(super::accent::orange()).min_w(0.0).wrap_anywhere().max_lines(3));
    if s.clipboard.ordering {
        let n = s.clipboard.picks.len();
        let hint = || text("Click items in the order to paste them").font(s.cfg.font(12.0, 500.0)).color(fg.alpha(0.55 * fg.a)).min_w(0.0).single_line().truncate();
        root = root.child(row().key("order-bar").w_full().gap(10.0).center_y()
            .child(note.unwrap_or_else(hint).grow(1.0))
            .child(button(s, "paste-picks", &if n == 0 { "Paste".into() } else { format!("Paste {n}") }, n > 0).on_press(Island::paste_picks)));
    } else { root = root.children(note.map(|n| n.w_full())) }
    root
        .child(col().key("clipboard-scroll").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(12.0).child(list))
}

/// An item's place in the order to paste; an empty ring until it is picked.
fn number(s: &Island, at: Option<usize>) -> El {
    let fg = s.cfg.text();
    let badge = el().key("order").size(20.0, 20.0).center().radius(s.cfg.radius(10.0)).a11y_hidden();
    match at {
        Some(n) => badge.fill(fg).child(text(n.to_string()).font(s.cfg.font(11.0, 700.0).features("'tnum' 1")).color(s.cfg.bg().alpha(1.0))),
        None => badge.border(1.5, fg.alpha(0.4 * fg.a)),
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Category, Clipboard, Content, Found, Island, PRIVATE, SETTLE, Tab, Tx, clean_link, private};
    use rune::ClipboardContent;

    fn texts(c: &Clipboard) -> Vec<String> {
        c.items.iter().map(|i| match &i.content { Content::Text(t) => t.clone(), Content::Image(..) => "<image>".into() }).collect()
    }

    #[test]
    fn a_copy_marked_by_its_source_is_private() {
        let is = |types: &[&str], history: Option<&[u8]>| private(&types.iter().map(|t| t.to_string()).collect::<Vec<_>>(), "hunter2", history);
        let text = "text/plain;charset=utf-8";
        assert!(!is(&[text, "text/html"], None));
        for mark in ["x-kde-passwordManagerHint", "org.nspasteboard.ConcealedType", "org.nspasteboard.TransientType", "ExcludeClipboardContentFromMonitorProcessing", "excludeclipboardcontentfrommonitorprocessing"] {
            assert!(is(&[text, mark], None), "{mark}");
        }
        let history = [text, "CanIncludeInClipboardHistory"];
        assert!(is(&history, Some(&[0, 0, 0, 0])));
        assert!(!is(&history, Some(&[1, 0, 0, 0])), "1 asks for it to be kept");
        assert!(is(&history, None) && is(&history, Some(&[1])), "unreadable");
        assert!(is(&[], None), "the types couldn't be read");
        assert!(!private(&[], "", None), "Print Screen on Windows");
    }

    #[test]
    fn notifications_coalesce_and_never_confirm_a_copy_early() {
        let mut rt = rune::Runtime::new(island(&[]), crate::island::view, crate::island::CANVAS, rune::Env::default());
        let memory = rune::clipboard::memory();
        rt.use_clipboard(&memory);
        let (wake, wakes) = std::sync::mpsc::channel();
        let c = &mut rt.state.clipboard;
        c.watch = Some(memory.on_changed(c.notifier(Arc::new(move || wake.send(()).unwrap()))));
        c.focused_only = true;
        let step = |rt: &mut rune::Runtime<Island>, dt| {
            rt.frame(dt);
            rt.update(|s, tx| { s.clipboard_poll(tx.clock(), tx); });
            rt.frame(0.0);
        };
        step(&mut rt, 0.0);
        memory.set_text("one");
        memory.set_text("two");
        assert_eq!(wakes.try_iter().count(), 1);
        step(&mut rt, 0.01);
        memory.set_text("three");
        memory.set_text("two");
        step(&mut rt, 0.01);
        assert!(rt.state.clipboard.items.is_empty(), "same text, new selection");
        step(&mut rt, SETTLE + 0.01);
        assert_eq!(texts(&rt.state.clipboard), ["two"]);
        memory.set_text("private");
        step(&mut rt, 0.01);
        memory.set_content(ClipboardContent::new("private").with_offered_types(vec![PRIVATE[0].into()]));
        step(&mut rt, SETTLE + 0.01);
        step(&mut rt, SETTLE + 0.01);
        assert_eq!(texts(&rt.state.clipboard), ["two"], "a late privacy mark wins");
    }

    #[test]
    fn a_secret_is_never_recorded_even_when_the_clipboard_changes_mid_read() {
        let [a, b, secret] = ["a", "b", "hunter2"].map(ClipboardContent::new);
        let mut c = Clipboard::default();
        // An ordinary copy: found, then confirmed, then nothing new.
        assert_eq!([c.settle(&a, false), c.settle(&a, false), c.settle(&a, false)], [Found::Unsettled, Found::Copy, Found::Nothing]);
        assert_eq!([c.settle(&secret, true), c.settle(&secret, true)], [Found::Nothing, Found::Nothing]);
        // Read with the types of the copy before it, or before its mark was added.
        assert_eq!([c.settle(&secret, false), c.settle(&secret, true), c.settle(&secret, true)], [Found::Unsettled, Found::Nothing, Found::Nothing]);
        assert!(c.unsettled.is_none() && c.last_read.as_ref() == Some(&a), "and it isn't held on to");
        // Read with the types of the copy after it.
        assert_eq!([c.settle(&secret, false), c.settle(&b, false), c.settle(&b, false)], [Found::Unsettled, Found::Unsettled, Found::Copy]);
        // Two such reads apart are no confirmation.
        assert_eq!([c.settle(&secret, false), c.settle(&b, false), c.settle(&secret, false), c.settle(&secret, true)], [Found::Unsettled, Found::Nothing, Found::Unsettled, Found::Nothing]);
        // The same text copied again without a mark is an ordinary copy.
        assert_eq!([c.settle(&secret, false), c.settle(&secret, false)], [Found::Unsettled, Found::Copy]);
    }

    #[test]
    fn a_copy_whose_html_differs_on_each_read_settles() {
        let read = |n: u32| ClipboardContent::new("cell").with_html(format!("<b id=\"{n}\">cell</b>"));
        let mut c = Clipboard::default();
        assert_eq!([c.settle(&read(1), false), c.settle(&read(2), false), c.settle(&read(3), false)], [Found::Unsettled, Found::Copy, Found::Nothing]);
    }

    #[test]
    fn text_tools_convert_and_refuse_what_they_cannot_read() {
        let run = |label: &str, t: &str| (super::TOOLS.iter().find(|x| x.0 == label).unwrap().1)(t);
        assert_eq!(run("UPPER", "Hi there").unwrap(), "HI THERE");
        assert_eq!(run("Title", "hello wORLD, it's me").unwrap(), "Hello World, It's Me");
        assert_eq!(run("Base64", "hi?").unwrap(), "aGk/");
        assert_eq!(run("From Base64", " aGk/ ").unwrap(), "hi?");
        assert!(run("From Base64", "@@").is_err());
        assert_eq!(run("JSON", r#"{"a":[1]}"#).unwrap(), "{\n  \"a\": [\n    1\n  ]\n}");
        assert!(run("JSON", "{").is_err());
        assert_eq!(run("JSON", r#" {"b":1,"a":12345678901234567890123,"s":"x,\\\"{y}","e":{},"l":[ ]} "#).unwrap(),
            "{\n  \"b\": 1,\n  \"a\": 12345678901234567890123,\n  \"s\": \"x,\\\\\\\"{y}\",\n  \"e\": {},\n  \"l\": []\n}", "keys, numbers and strings as written");
        assert_eq!(run("URL encode", "a b&c").unwrap(), "a%20b%26c");
        assert_eq!(run("URL decode", "a+b%26c").unwrap(), "a b&c");
        assert!(run("URL decode", "caf%E9").is_err(), "Latin-1 isn't UTF-8");
        assert!(run("JWT", "e30sICJwYWQiOiB7fQ.e30.").is_err(), "a header that closes early");
        // {"alg":"none"}.{"sub":"me"}.
        let claims = run("JWT", "eyJhbGciOiJub25lIn0.eyJzdWIiOiJtZSJ9.").unwrap();
        assert!(claims.contains(r#""sub": "me""#) && claims.contains(r#""alg": "none""#), "{claims}");
        assert!(run("JWT", "a.b").is_err());
        assert!(run("JWT", "MQ.Mg.").is_err(), "1 and 2 are JSON, not a header and claims");
        let t = run("Unix time", "0").unwrap();
        assert!(t.starts_with("1970-01-01") || t.starts_with("1969-12-31"), "{t}");
        assert_eq!(run("Unix time", "1767225600000").unwrap()[..7], run("Unix time", "1767225600").unwrap()[..7], "milliseconds too");
        assert!(run("Unix time", "soon").is_err());
        assert!(run("Unix time", "-9223372036854775808").is_err());
        assert!(run("Unix time", "9223372036854775807").is_err());
        assert!(run("Unix time", "-62135596801").is_err());
    }

    #[test]
    fn text_tools_run_on_the_newest_copy_then_a_pinned_one() {
        let t = |s: &str| Content::Text(s.into());
        let mut c = Clipboard::default();
        assert_eq!(c.tool_source(), None);
        c.push(t("pinned"));
        c.toggle_pin(0);
        assert_eq!(c.tool_source(), Some("pinned"), "only pins: the first one");
        c.push(t("newest"));
        assert_eq!(c.tool_source(), Some("newest"), "the newest copy, below the pins");
    }

    #[test]
    fn history_keeps_the_newest_first_without_repeats() {
        let t = |s: &str| Content::Text(s.into());
        let mut c = Clipboard::default();
        assert!(c.push(t("a")) && c.push(t("b")));
        assert!(!c.push(t("b")) && !c.push(t("")));
        assert!(c.push(t("a")));
        assert_eq!(texts(&c), ["a", "b"]);
        for i in 0..60 { c.push(t(&i.to_string())); }
        assert_eq!(c.items.len(), 50);
    }

    #[test]
    fn categories_filter_original_indices_and_search_including_restored_pins() {
        let cfg = crate::config::Config {
            clipboard_pins: vec![crate::config::Pin::Text(" HTTPS://example.org/Keep ".into())],
            ..Default::default()
        };
        let mut c = Clipboard::new(&cfg, None);
        for t in ["https://example.org/other", "Keep this https://example.org", "const keep = 1;", "#abc"] {
            c.push(Content::Text(t.into()));
        }
        let image = rune::ClipboardImage::from_png(include_bytes!("../../assets/icons/icon.png").as_slice()).unwrap();
        c.push(Content::Image(image, None));
        assert_eq!(c.listed(), [0, 1, 2, 3, 4, 5]);
        for (category, indices) in [
            (Category::Link, &[0, 5][..]), (Category::Image, &[1]), (Category::Colour, &[2]),
            (Category::Code, &[3]), (Category::Text, &[4]),
        ] {
            c.category = Some(category);
            assert_eq!(c.listed(), indices);
        }
        c.search.replace_text(" KEEP ");
        c.category = Some(Category::Link);
        assert_eq!(c.listed(), [0]);
        c.category = Some(Category::Image);
        assert!(c.listed().is_empty());
        c.category = None;
        assert_eq!(c.listed(), [0, 3, 4]);
    }

    #[test]
    fn code_and_picker_colours_are_distinct_from_prose() {
        let mut c = Clipboard::default();
        for t in ["#FF0000", "rgb(255, 0, 0)", "hsl(0, 100%, 50%)", "oklch(62.8% 0.258 29.2)",
            "fn main() {}", "def greet():\n    print('hello')", r#"{"key":42}"#, "let us meet tomorrow", "#notes", "one\ntwo"] {
            c.push(Content::Text(t.into()));
        }
        c.category = Some(Category::Colour);
        assert_eq!(c.listed(), [6, 7, 8, 9]);
        c.category = Some(Category::Code);
        assert_eq!(c.listed(), [3, 4, 5]);
        c.category = Some(Category::Text);
        assert_eq!(c.listed(), [0, 1, 2]);
    }

    #[test]
    fn sql_and_function_keywords_alone_do_not_make_prose_code() {
        let mut c = Clipboard::default();
        for t in ["Select one from the list", "Function (see below)", "function (see below)", "function of time (seconds)",
            "SELECT * FROM clips", "select name from clips;", "function greet(name)"] {
            c.push(Content::Text(t.into()));
        }
        c.category = Some(Category::Text);
        assert_eq!(c.listed(), [3, 4, 5, 6]);
        c.category = Some(Category::Code);
        assert_eq!(c.listed(), [0, 1, 2]);
    }

    #[test]
    fn pinned_items_stay_on_top_past_the_limit_and_search_filters() {
        let t = |s: &str| Content::Text(s.into());
        let mut c = Clipboard::default();
        c.push(t("keep"));
        c.push(t("other"));
        c.toggle_pin(1);
        assert_eq!((texts(&c), c.pins()), (vec!["keep".to_string(), "other".into()], vec![crate::config::Pin::Text("keep".into())]));
        for i in 0..60 { c.push(t(&format!("n{i}"))); }
        assert_eq!((c.items.len(), texts(&c)[0].as_str(), texts(&c)[1].as_str()), (51, "keep", "n59"));
        assert!(!c.push(t("keep")), "copying a pinned text again leaves it in place");
        c.search.replace_text("KEE");
        assert_eq!(c.listed(), [0]);
        c.toggle_pin(0);
        assert!(c.pins().is_empty() && texts(&c)[0] == "keep");
    }

    fn island(texts: &[&str]) -> Island {
        let mut s = Island::new(crate::config::Store::memory(crate::config::Config { standby: false, ..Default::default() }), Vec::new());
        for t in texts { s.clipboard.push(Content::Text(t.to_string())); }
        (s.mode, s.tab) = (crate::island::Mode::Large, Tab::Clipboard);
        s
    }

    #[test]
    fn clean_links_keep_the_raw_query_and_fragment() {
        let url = "https://example.org/a?UTM_Source=x&q=a+b%2Fc&q=&flag&%67clid=y&ref=abc&si=1#part?fbclid=z";
        assert_eq!(clean_link(url).as_deref(), Some("https://example.org/a?q=a+b%2Fc&q=&flag&ref=abc&si=1#part?fbclid=z"));
        assert_eq!(clean_link("http://example.org?fbclid&msclkid=1#top").as_deref(), Some("http://example.org#top"));
        for text in ["https://example.org/?source=x&ref=y", "https://example.org/#?utm_source=x",
            "see https://example.org/?gclid=x", "ftp://example.org/?fbclid=x", "https://?gclid=x"] {
            assert_eq!(clean_link(text), None, "{text}");
        }
    }

    #[test]
    fn copying_a_clean_link_keeps_the_original_and_reuses_a_pin() {
        let original = "https://example.org/?v=42&utm_medium=email";
        let clean = "https://example.org/?v=42";
        let mut s = island(&[original, clean]);
        s.clipboard.toggle_pin(0);
        s.copy_result(clean_link(original).unwrap(), &mut Tx::default());
        assert_eq!(texts(&s.clipboard), [clean, original]);
        assert_eq!(s.clipboard.copied.map(|c| c.0), Some(0));
    }

    #[test]
    fn picks_keep_their_order_and_follow_their_items() {
        let picks = |s: &Island| s.clipboard.picks.iter().map(Content::name).collect::<Vec<_>>();
        let mut s = island(&["c", "b", "a"]);
        s.clipboard.ordering = true;
        for i in [2, 0, 1] { s.press_clip(i, &mut Tx::default()) }
        assert_eq!(picks(&s), ["c", "a", "b"]);
        s.clipboard.push(Content::Text("new".into()));
        s.press_clip(1, &mut Tx::default());
        assert_eq!(picks(&s), ["c", "b"], "a moved down one, and a second press takes it out");
        for i in 0..60 { s.clipboard.push(Content::Text(i.to_string())); }
        assert!(picks(&s).is_empty(), "gone from the history, gone from the order");
    }

    #[test]
    fn with_no_window_to_paste_into_a_press_copies_and_says_so() {
        let mut s = island(&["b", "a"]);
        s.press_clip(1, &mut Tx::default());
        assert_eq!(s.clipboard.copied.map(|c| c.0), Some(1));
        let why = crate::paste::Target::of(None).err().unwrap();
        assert_eq!((s.clipboard.note.clone(), s.mode), (Some(format!("Copied. {why}")), crate::island::Mode::Large));
        s.copy_clip(0, &mut Tx::default());
        assert_eq!(s.clipboard.note, None);
    }

    #[test]
    fn a_stopped_order_keeps_the_rest_and_the_history_as_it_was() {
        use crate::paste::{Outcome, Stop};
        let mut s = island(&["c", "b", "a"]);
        s.clipboard.ordering = true;
        for i in 0..3 { s.clipboard.pick(i) }
        let clips = s.clipboard.picks.clone();
        s.clipboard.pasting = true;
        s.paste_ended(clips.clone(), Outcome { pasted: 1, stopped: Some(Stop::Focus) }, "Ctrl+V", &mut Tx::default());
        assert!(s.clipboard.ordering && !s.clipboard.pasting && s.clipboard.picks == clips[1..]);
        assert_eq!(s.clipboard.note.as_deref(), Some("Pasted 1 of 3, then the window lost focus. The next one is copied"));
        // Read back, the paste changes nothing; the user's next copy does.
        s.clipboard_found(&ClipboardContent::new("b"), false, &mut Tx::default());
        assert_eq!(texts(&s.clipboard), ["a", "b", "c"]);
        for _ in 0..2 { s.clipboard_found(&ClipboardContent::new("c"), false, &mut Tx::default()) } // settled on the second look
        assert_eq!(texts(&s.clipboard), ["c", "a", "b"]);
        s.paste_ended(clips[1..].to_vec(), Outcome { pasted: 2, stopped: None }, "Ctrl+V", &mut Tx::default());
        assert!(!s.clipboard.ordering && s.clipboard.picks.is_empty());
    }

    #[test]
    fn scanning_an_image_opens_that_copy_in_screen_text() {
        let mut s = island(&[]);
        let image = rune::ClipboardImage::from_png(include_bytes!("../../assets/scenes/receipt.png").as_slice()).unwrap();
        let size = image.size();
        s.clipboard_image(image);
        s.clipboard.push(Content::Text("newer copy".into()));
        s.screen_text.qr.push("previous code".into());
        let mut rt = rune::Runtime::new(s, |s, _| super::view(s), crate::tabs::size(Tab::Clipboard), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("scan-image").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        assert_eq!(rt.state.tab, Tab::ScreenText);
        let scan = &rt.state.screen_text;
        assert!(scan.from_clipboard && scan.qr.is_empty());
        assert!(matches!(scan.step, crate::tabs::ScreenTextStep::Reading(_)));
        assert_eq!(scan.shot.as_ref().unwrap().size(), size);
    }

    #[test]
    fn a_known_image_copied_again_keeps_its_pixels() {
        let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 2, 0, 0, 0, 3]].concat();
        let image = rune::ClipboardImage::from_png(png).unwrap();
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let mut c = Clipboard::default();
        c.push(Content::Image(image.clone(), Some(cache.load(image.png().to_vec()))));
        c.push(Content::Text("after".into()));
        assert!(c.push(Content::Image(image, None)));
        assert!(matches!(&c.items[0].content, Content::Image(_, Some(_))));
    }

    #[test]
    fn pinned_images_are_saved_and_load_next_time() {
        use crate::config::{Config, Pin};
        let dir = std::env::temp_dir().join(format!("ripple-clips-{}", std::process::id()));
        let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 2, 0, 0, 0, 3]].concat();
        let image = rune::ClipboardImage::from_png(png).unwrap();
        let mut c = Clipboard::new(&Config::default(), Some(&dir));
        c.push(Content::Image(image.clone(), None));
        c.toggle_pin(0);
        let pins = c.pins();
        let cfg = Config { clipboard_pins: [pins.clone(), vec![Pin::Image { image: "../prefs.json".into() }, Pin::Image { image: "ff.png".into() }]].concat(), ..Config::default() };
        let again = Clipboard::new(&cfg, Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(matches!(&pins[..], [Pin::Image { image }] if image.len() == 36));
        assert_eq!(again.items.len(), 1, "files outside the folder or gone are left out");
        assert!(matches!(&again.items[0].content, Content::Image(i, None) if *i == image) && again.items[0].pinned);
    }
}
