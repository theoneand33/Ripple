//! Screen Text: select part of the screen (`shot.rs`) and read the text in it (`ocr.rs`). The
//! text is copied as soon as it is read. Each QR code in it (`qr.rs`) shows what it says, to copy
//! or, for a web link, open. The screenshot shortcut takes a shot without reading it;
//! either way the last shot can be marked up, copied or saved (`tabs/markup.rs`). Text can also
//! be found anywhere on screen (`tabs/find.rs`).

use rune::{ClipboardImage, El, TextEdit, Tx, col, el, icon, row, text};

use super::find::{self, Find};
use super::markup::{self, Shot};
use super::{Scrolls, button, card, pill, tool};
use crate::config::Tab;
use crate::icons;
use crate::island::{Host, Island};

#[derive(Default)]
pub struct ScreenText {
    pub step: Step,
    /// Leave the clipboard image intact until the user picks text or a code to copy.
    pub from_clipboard: bool,
    /// The text last read, or why reading failed.
    pub result: Option<Result<String, String>>,
    /// What each QR code in the part last read says.
    pub qr: Vec<String>,
    /// The last screenshot. The text above is what was read in it, whatever is drawn on it since.
    pub shot: Option<Shot>,
    /// The label being typed on the shot.
    pub label: TextEdit,
    /// What copying or saving the shot last did, or why it failed; it replaces "Copied".
    pub note: Option<Result<String, String>>,
    /// Text being looked for on every display.
    pub find: Option<Find>,
    pub find_query: TextEdit,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    #[default]
    Idle,
    /// Waiting for the user to select part of the screen.
    Selecting,
    /// Reading the shot; `true` while the model first downloads.
    Reading(bool),
}

impl ScreenText {
    fn finish(&mut self, read: Result<String, String>, tx: &mut Tx) {
        self.step = Step::Idle;
        if !self.from_clipboard && let Ok(t) = &read && !t.is_empty() { tx.copy(t.clone()) }
        self.result = Some(read);
    }

    /// A mark is being dragged on the shot.
    pub fn held(&self) -> bool { self.shot.as_ref().is_some_and(Shot::held) }
}

/// Runs off the UI thread. Codes need no model and remain usable if OCR fails.
fn recognize(me: &Host, png: &[u8]) {
    let dir = crate::ocr::models_dir();
    if dir.as_deref().is_some_and(|d| !crate::ocr::ready(d)) {
        me.update(|s, _| s.screen_text.step = Step::Reading(true));
    }
    let codes = crate::qr::read(png);
    if !codes.is_empty() { me.update(move |s, _| s.screen_text.qr = codes) }
    let read = dir.ok_or_else(|| "No folder available for the OCR model.".to_string())
        .and_then(|dir| crate::ocr::read(&dir, png));
    me.update(move |s, tx| s.screen_text.finish(read, tx));
}

impl Island {
    pub(super) fn read_clip_image(&mut self, image: ClipboardImage, preview: Option<rune::Image>) {
        if self.screen_text.step != Step::Idle { return }
        self.screen_text = ScreenText {
            step: Step::Reading(false), from_clipboard: true,
            shot: Some(Shot::new(image.clone(), preview)), ..Default::default()
        };
        self.open_by_hand(Tab::ScreenText);
        // Headless scenes have no host to deliver results and must not fetch OCR models.
        if let Some(me) = self.me.clone() {
            std::thread::spawn(move || recognize(&me, image.png()));
        }
    }

    fn screen_text_capture(&mut self) { self.take_shot(true) }

    /// The screenshot shortcut opens the shot without reading it.
    pub fn screenshot(&mut self) { self.take_shot(false) }

    fn take_shot(&mut self, read: bool) {
        if self.screen_text.step != Step::Idle { return }
        // A search's marks would be in the shot, and its view over the result.
        self.screen_text.find = None;
        let Some(me) = self.me.clone() else { return };
        self.screen_text.step = Step::Selecting;
        self.screenshots.taking();
        std::thread::spawn(move || {
            let shot = crate::shot::capture();
            let saved = matches!(&shot, Ok(Some(_)));
            me.update(move |s, _| s.screenshots.taken(saved));
            let png = match shot {
                Ok(Some(png)) => png,
                Ok(None) => return me.update(|s, _| s.screen_text.step = Step::Idle),
                Err(e) => return me.update(move |s, _| {
                    s.screen_text.step = Step::Idle;
                    s.screen_text.qr.clear();
                    s.screen_text.result = Some(Err(e));
                    if !read { s.open_by_hand(Tab::ScreenText) }
                }),
            };
            let kept = png.clone();
            me.update(move |s, _| {
                let preview = s.images.as_ref().map(|cache| cache.load(kept.clone()));
                s.screen_text.shot = ClipboardImage::from_png(kept).map(|image| Shot::new(image, preview));
                s.screen_text.from_clipboard = false;
                s.screen_text.note = None;
                s.screen_text.result = None;
                s.screen_text.qr.clear();
                if read { s.screen_text.step = Step::Reading(false) } else {
                    s.screen_text.step = Step::Idle;
                    s.open_by_hand(Tab::ScreenText);
                }
            });
            if read { recognize(&me, &png) }
        });
    }

    fn qr_copy(&mut self, i: usize, tx: &mut Tx) {
        let Some(says) = self.screen_text.qr.get(i) else { return };
        tx.copy(says.clone());
        self.screen_text.note = Some(Ok("QR code copied".into()));
    }

    fn qr_open(&mut self, i: usize) {
        if let Some(url) = self.screen_text.qr.get(i).and_then(|says| crate::qr::link(says)) { crate::system::open_external(url) }
    }
}

pub fn view(s: &Island) -> El {
    if let Some(find) = &s.screen_text.find { return find::view(s, find) }
    if let Some(shot) = markup::marking(s) { return markup::view(s, shot) }
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let (message, body) = match &s.screen_text.result {
        None if matches!(s.screen_text.step, Step::Reading(_)) => (None, "Reading the image…".into()),
        None => (None, "Select part of the screen to copy the text in it, or find text anywhere on screen.".to_string()),
        Some(Ok(t)) if t.is_empty() && !s.screen_text.qr.is_empty() => (None, format!("No text besides the QR {}.", if s.screen_text.qr.len() == 1 { "code" } else { "codes" })),
        Some(Ok(t)) if t.is_empty() => (None, "No text found in the image.".to_string()),
        Some(Ok(t)) if s.screen_text.from_clipboard => (None, t.clone()),
        Some(Ok(t)) => (Some(("Copied", true)), t.clone()),
        Some(Err(e)) => (None, e.clone()),
    };
    let message = match &s.screen_text.note {
        Some(Ok(m)) => Some((m.as_str(), true)),
        Some(Err(e)) => Some((e.as_str(), false)),
        None => message,
    };
    let found = matches!(&s.screen_text.result, Some(Ok(t)) if !t.is_empty());
    // A shot with no text read (the screenshot shortcut's) shows the shot itself; one being read shows progress.
    let preview = match (&s.screen_text.result, &s.screen_text.shot) {
        (None, Some(shot)) if !matches!(s.screen_text.step, Step::Reading(_)) => Some(shot),
        _ => None,
    };
    let mut shown = col().key("screen-text-body").w_full().grow(1.0).min_h(0.0).radius(s.cfg.radius(14.0)).fill(card(fg));
    if let Some((m, done)) = message {
        let mut note = row().key("screen-text-copied").gap(4.0).center_y();
        // Text reserves its right edge for the note. A screenshot needs a separate row.
        note = if preview.is_some() { note.w_full().justify_end() } else { note.pin(None, Some(10.0), Some(10.0), None) };
        if done { note = note.child(icon(&icons::CHECK, 12.0).color(muted).a11y_hidden()) }
        shown = shown.child(note.child(text(m).font(s.cfg.font(12.0, 600.0)).color(muted)));
    }
    shown = match preview {
        Some(shot) => {
            let (w, h) = shot.size();
            shown.px(10.0).py(10.0).gap(8.0).child(shot.picture(el().key("screen-text-shot").role("img").label(format!("Screenshot, {w} × {h}")).w_full().grow(1.0).min_h(0.0)))
        }
        None => shown.child(col().key("screen-text-scroll").w_full().h_full().scrolls().scroll_edge_fade(12.0)
            .child(text(body).key("screen-text-result").font(s.cfg.font(14.0, if found { 500.0 } else { 400.0 }).lh(20.0))
                .color(if found { fg } else { muted }).w_full().wrap().pl(14.0).pr(if s.screen_text.note.is_some() { 150.0 } else if found { 84.0 } else { 14.0 }).py(12.0))),
    };
    let label = match s.screen_text.step {
        Step::Idle => "Capture text",
        Step::Selecting => "Select part of the screen…",
        Step::Reading(false) => "Reading text…",
        Step::Reading(true) => "Downloading the OCR model (30 MB)…",
    };
    let idle = s.screen_text.step == Step::Idle;
    let mut actions = row().key("screen-text-actions").w_full().gap(8.0).center_y()
        .child(icon(&icons::SCAN_TEXT, 16.0).color(muted).a11y_hidden())
        .child(button(s, "screen-text-capture", label, idle).grow(1.0).on_press(Island::screen_text_capture));
    if found && s.screen_text.from_clipboard {
        actions = actions.child(pill(s, "copy-image-text", "Copy text").on_press(|s: &mut Island, tx: &mut Tx| {
            if let Some(Ok(t)) = &s.screen_text.result {
                tx.copy(t.clone());
                s.screen_text.note = Some(Ok("Text copied".into()));
            }
        }));
    }
    if idle {
        // The shot's own buttons leave no room for the words.
        let find = if s.screen_text.shot.is_some() { tool(s, "find-start", &icons::SEARCH, "Find text on screen").size(34.0, 34.0).radius(s.cfg.radius(17.0)) }
            else { pill(s, "find-start", "Find on screen").h(34.0).radius(s.cfg.radius(17.0)) };
        actions = actions.child(find.on_press(Island::find_start));
    }
    if s.screen_text.shot.is_some() {
        // Not while it is read: the text is copied when that ends, blurred since or not.
        actions = actions
            .child(tool(s, "markup-start", &icons::PENCIL, "Mark up screenshot").size(34.0, 34.0).radius(s.cfg.radius(17.0)).disabled(!idle).focusable(idle).opacity(if idle { 1.0 } else { 0.4 }).on_press(Island::markup_start))
            .child(tool(s, "screenshot-copy", &icons::COPY, "Copy screenshot").size(34.0, 34.0).radius(s.cfg.radius(17.0)).on_press(Island::screenshot_copy))
            .child(tool(s, "screenshot-save", &icons::DOWNLOAD, "Save screenshot").size(34.0, 34.0).radius(s.cfg.radius(17.0)).on_press(Island::screenshot_save));
    }
    let mut root = col().key("screen-text").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0);
    if !s.screen_text.qr.is_empty() {
        // Two codes show whole and a third's edge says the list scrolls; the text below keeps its room.
        let cards = s.screen_text.qr.iter().enumerate().fold(col().key("qr-list").w_full().gap(8.0), |list, (i, says)| list.child(qr_card(s, i, says)));
        root = root.child(col().key("qr-codes").w_full().max_h(120.0).scrolls().scroll_edge_fade(12.0).child(cards));
    }
    root.child(shown).child(actions)
}

/// What a QR code says, whole (a long one scrolls), so a link can be read before it is opened.
fn qr_card(s: &Island, i: usize, says: &str) -> El {
    let fg = s.cfg.text();
    let label = if s.screen_text.qr.len() == 1 { "QR code".to_string() } else { format!("QR code {} of {}", i + 1, s.screen_text.qr.len()) };
    let mut card = row().key(format!("qr-{i}")).role("group").label(label).w_full().px(14.0).py(8.0).gap(8.0).center_y().radius(s.cfg.radius(14.0)).fill(card(fg))
        .child(icon(&icons::QR_CODE, 18.0).color(fg.alpha(0.55 * fg.a)).a11y_hidden())
        .child(col().key("qr-scroll").grow(1.0).min_w(0.0).max_h(57.0).scrolls()
            .child(text(says).key("qr-says").font(s.cfg.font(14.0, 500.0).lh(19.0)).color(fg).w_full().wrap_anywhere()))
        .child(pill(s, &format!("qr-copy-{i}"), "Copy").on_press(move |s: &mut Island, tx: &mut Tx| s.qr_copy(i, tx)));
    if crate::qr::link(says).is_some() { card = card.child(pill(s, &format!("qr-open-{i}"), "Open").on_press(move |s: &mut Island| s.qr_open(i))) }
    card
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Store};
    use crate::island::{CANVAS, Island, Mode};

    #[test]
    fn a_clipboard_scan_leaves_the_chosen_code_until_copy_text_is_pressed() {
        let mut s = Island::new(Store::memory(Config { default_tab: crate::config::Tab::ScreenText, ..Config::default() }), Vec::new());
        s.mode = Mode::Large;
        s.screen_text.from_clipboard = true;
        s.screen_text.step = super::Step::Reading(true);
        s.screen_text.qr = vec!["menu".into()];
        let mut rt = rune::Runtime::new(s, |s, _| super::view(s), crate::tabs::size(crate::config::Tab::ScreenText), rune::Env { system_dark: true, scale: 1.0 });
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.update(|s, tx| {
            s.qr_copy(0, tx);
            s.screen_text.finish(Ok("Lunch menu".into()), tx);
        });
        rt.frame(0.0);
        assert_eq!(clipboard.text().unwrap().as_str(), "menu");
        let (x, y) = rt.find("copy-image-text").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
        assert_eq!(clipboard.text().unwrap().as_str(), "Lunch menu");
        rt.update(|s, tx| s.screen_text.finish(Err("Offline".into()), tx));
        rt.frame(0.1);
        assert!(rt.find("copy-image-text").is_none());
        assert!(rt.find("qr-copy-0").is_some());
    }

    #[test]
    fn each_qr_code_offers_copy_and_only_a_web_link_open() {
        let buttons = |says: &[&str]| {
            let mut s = Island::new(Store::memory(Config { default_tab: crate::config::Tab::ScreenText, ..Config::default() }), Vec::new());
            s.mode = Mode::Large;
            s.screen_text.qr = says.iter().map(|t| t.to_string()).collect();
            let mut rt = rune::Runtime::new(s, crate::island::view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
            rt.frame(0.0);
            [0, 1].map(|i| (rt.find(&format!("qr-copy-{i}")).is_some(), rt.find(&format!("qr-open-{i}")).is_some()))
        };
        assert_eq!(buttons(&["https://example.com"]), [(true, true), (false, false)]);
        assert_eq!(buttons(&["https://example.com/\u{202e}moc", "https://example.com"]), [(true, false), (true, true)], "each by its own text");
        assert_eq!(buttons(&["file:///etc/passwd"]), [(true, false), (false, false)]);
        assert_eq!(buttons(&[]), [(false, false); 2]);
    }

    #[test]
    fn the_screenshot_starts_below_its_note() {
        let mut s = Island::new(Store::memory(Config { default_tab: crate::config::Tab::ScreenText, ..Config::default() }), Vec::new());
        s.mode = Mode::Large;
        s.screen_text.shot = rune::ClipboardImage::from_png(include_bytes!("../../assets/scenes/receipt.png").as_slice()).map(|i| super::Shot::new(i, None));
        s.screen_text.note = Some(Ok("Screenshot copied".into()));
        let mut rt = rune::Runtime::new(s, crate::island::view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let ([_, note_y, _, note_h], _) = rt.presented("screen-text-copied").expect("the note shows");
        let ([_, shot_y, _, _], _) = rt.presented("screen-text-shot").expect("the shot shows");
        assert!(shot_y >= note_y + note_h, "shot top {shot_y} under the note ending at {}", note_y + note_h);
    }

    #[test]
    fn each_qr_code_copies_its_own_text() {
        let mut s = Island::new(Store::memory(Config { default_tab: crate::config::Tab::ScreenText, ..Config::default() }), Vec::new());
        s.mode = Mode::Large;
        s.screen_text.qr = vec!["first".into(), "second".into()];
        let mut rt = rune::Runtime::new(s, crate::island::view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.update(|s, tx| s.qr_copy(1, tx));
        assert_eq!(rt.state.screen_text.note, Some(Ok("QR code copied".into())));
        assert_eq!(clipboard.text().unwrap().as_str(), "second");
    }
}
