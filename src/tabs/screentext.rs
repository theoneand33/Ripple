//! Screen Text: select part of the screen (`shot.rs`) and read the text in it (`ocr.rs`). The
//! text is copied as soon as it is read. The screenshot shortcut takes a shot without reading it;
//! either way the last shot can be copied or saved.

use rune::{ClipboardContent, ClipboardImage, El, FileDialogOptions, FileDialogResult, Image, SurfaceFit, Tx, col, el, icon, row, text};

use super::{Scrolls, button, card, tool};
use crate::config::Tab;
use crate::icons;
use crate::island::Island;

#[derive(Default)]
pub struct ScreenText {
    pub step: Step,
    /// The text last read, or why reading failed.
    pub result: Option<Result<String, String>>,
    /// The last screenshot, with its preview once loaded.
    pub shot: Option<(ClipboardImage, Option<Image>)>,
    /// What copying or saving the shot last did, or why it failed; it replaces "Copied".
    pub note: Option<Result<String, String>>,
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

impl Island {
    fn screen_text_capture(&mut self) {
        if let Some(dir) = crate::ocr::models_dir() { self.take_shot(Some(dir)) }
    }

    /// The screenshot shortcut: a shot, shown in Screen Text once taken, its text left unread.
    pub fn screenshot(&mut self) { self.take_shot(None) }

    /// Lets the user select part of the screen, keeps the shot, then reads its text with the
    /// models in `read`; with none, opens Screen Text on the shot instead.
    fn take_shot(&mut self, read: Option<std::path::PathBuf>) {
        if self.screen_text.step != Step::Idle { return }
        let Some(me) = self.me.clone() else { return };
        self.screen_text.step = Step::Selecting;
        std::thread::spawn(move || {
            let png = match crate::shot::capture() {
                Ok(Some(png)) => png,
                Ok(None) => return me.update(|s, _| s.screen_text.step = Step::Idle),
                Err(e) => return me.update(move |s, _| {
                    s.screen_text.step = Step::Idle;
                    s.screen_text.result = Some(Err(e));
                    if read.is_none() { s.open_by_hand(Tab::ScreenText) }
                }),
            };
            let downloading = read.as_deref().is_some_and(|dir| !crate::ocr::ready(dir));
            let (kept, reading) = (png.clone(), read.is_some());
            me.update(move |s, _| {
                let preview = s.images.as_ref().map(|cache| cache.load(kept.clone()));
                s.screen_text.shot = ClipboardImage::from_png(kept).map(|image| (image, preview));
                s.screen_text.note = None;
                s.screen_text.result = None;
                if reading { s.screen_text.step = Step::Reading(downloading) } else {
                    s.screen_text.step = Step::Idle;
                    s.open_by_hand(Tab::ScreenText);
                }
            });
            let Some(dir) = read else { return };
            let read = crate::ocr::read(&dir, &png);
            me.update(move |s, tx: &mut Tx| {
                s.screen_text.step = Step::Idle;
                if let Ok(t) = &read && !t.is_empty() { tx.copy(t.clone()) }
                s.screen_text.result = Some(read);
            });
        });
    }

    fn screenshot_copy(&mut self, tx: &mut Tx) {
        let Some((image, _)) = &self.screen_text.shot else { return };
        tx.copy_rich(ClipboardContent::default().with_image(image.clone()));
        self.screen_text.note = Some(Ok("Screenshot copied".into()));
    }

    fn screenshot_save(&mut self, tx: &mut Tx) {
        let Some((image, _)) = &self.screen_text.shot else { return };
        let png = image.png().to_vec();
        let options = FileDialogOptions { title: "Save screenshot".into(), file_name: Some("Screenshot.png".into()), ..Default::default() }.filter("PNG image", &["png"]);
        tx.save_file(options, move |s: &mut Island, picked: FileDialogResult, _| {
            s.screen_text.note = match picked {
                Ok(Some(path)) => Some(std::fs::write(&path, &png).map(|()| "Screenshot saved".into()).map_err(|e| format!("Couldn't save: {e}"))),
                Ok(None) => return,
                Err(e) => Some(Err(format!("Couldn't save: {e}"))),
            };
        });
    }
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let (message, body) = match &s.screen_text.result {
        None => (None, "Select part of the screen to copy the text in it.".to_string()),
        Some(Ok(t)) if t.is_empty() => (None, "No text found in that part of the screen.".to_string()),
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
        (None, Some((image, pixels))) if !matches!(s.screen_text.step, Step::Reading(_)) => Some((image.size(), pixels.as_ref().filter(|p| p.is_ready() && p.error().is_none()))),
        _ => None,
    };
    let mut shown = col().key("screen-text-body").w_full().grow(1.0).min_h(0.0).radius(s.cfg.radius(14.0)).fill(card(fg));
    shown = match preview {
        Some(((w, h), pixels)) => {
            let mut shot = el().key("screen-text-shot").role("img").label(format!("Screenshot, {w} × {h}")).w_full().h_full();
            if let Some(p) = pixels { shot = shot.pixels_fit(p.pixels(), SurfaceFit::Fit) }
            shown.px(10.0).py(10.0).child(shot)
        }
        None => shown.child(col().key("screen-text-scroll").w_full().h_full().scrolls().scroll_edge_fade(12.0)
            .child(text(body).key("screen-text-result").font(s.cfg.font(14.0, if found { 500.0 } else { 400.0 }).lh(20.0))
                .color(if found { fg } else { muted }).w_full().wrap().pl(14.0).pr(if s.screen_text.note.is_some() { 150.0 } else if found { 84.0 } else { 14.0 }).py(12.0))),
    };
    if let Some((m, done)) = message {
        let mut note = row().key("screen-text-copied").pin(None, Some(10.0), Some(10.0), None).gap(4.0).center_y();
        if done { note = note.child(icon(&icons::CHECK, 12.0).color(muted).a11y_hidden()) }
        shown = shown.child(note.child(text(m).font(s.cfg.font(12.0, 600.0)).color(muted)));
    }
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
    if s.screen_text.shot.is_some() {
        actions = actions
            .child(tool(s, "screenshot-copy", &icons::COPY, "Copy screenshot").size(34.0, 34.0).radius(s.cfg.radius(17.0)).on_press_tx(Island::screenshot_copy))
            .child(tool(s, "screenshot-save", &icons::DOWNLOAD, "Save screenshot").size(34.0, 34.0).radius(s.cfg.radius(17.0)).on_press_tx(Island::screenshot_save));
    }
    col().key("screen-text").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0).child(shown).child(actions)
}
