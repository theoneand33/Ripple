//! Screen Text: select part of the screen (`shot.rs`) and read the text in it (`ocr.rs`). The
//! text is copied as soon as it is read.

use rune::{El, Tx, col, icon, row, text};

use super::{Scrolls, button, card};
use crate::icons;
use crate::island::Island;

#[derive(Default)]
pub struct ScreenText {
    pub step: Step,
    /// The text last read, or why reading failed.
    pub result: Option<Result<String, String>>,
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
        if self.screen_text.step != Step::Idle { return }
        let (Some(me), Some(dir)) = (self.me.clone(), crate::ocr::models_dir()) else { return };
        self.screen_text.step = Step::Selecting;
        std::thread::spawn(move || {
            let shot = match crate::shot::capture() {
                Ok(Some(png)) => png,
                Ok(None) => return me.update(|s, _| s.screen_text.step = Step::Idle),
                Err(e) => return me.update(move |s, _| { s.screen_text.step = Step::Idle; s.screen_text.result = Some(Err(e)) }),
            };
            let downloading = !crate::ocr::ready(&dir);
            me.update(move |s, _| s.screen_text.step = Step::Reading(downloading));
            let read = crate::ocr::read(&dir, &shot);
            me.update(move |s, tx: &mut Tx| {
                s.screen_text.step = Step::Idle;
                if let Ok(t) = &read && !t.is_empty() { tx.copy(t.clone()) }
                s.screen_text.result = Some(read);
            });
        });
    }
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let (message, body) = match &s.screen_text.result {
        None => (None, "Select part of the screen to copy the text in it.".to_string()),
        Some(Ok(t)) if t.is_empty() => (None, "No text found in that part of the screen.".to_string()),
        Some(Ok(t)) => (Some("Copied"), t.clone()),
        Some(Err(e)) => (None, e.clone()),
    };
    let found = matches!(&s.screen_text.result, Some(Ok(t)) if !t.is_empty());
    let mut shown = col().key("screen-text-body").w_full().grow(1.0).min_h(0.0).radius(s.cfg.radius(14.0)).fill(card(fg))
        .child(col().key("screen-text-scroll").w_full().h_full().scrolls().scroll_edge_fade(12.0)
            .child(text(body).key("screen-text-result").font(s.cfg.font(14.0, if found { 500.0 } else { 400.0 }).lh(20.0))
                .color(if found { fg } else { muted }).w_full().wrap().pl(14.0).pr(if found { 84.0 } else { 14.0 }).py(12.0)));
    if let Some(m) = message {
        shown = shown.child(row().key("screen-text-copied").pin(None, Some(10.0), Some(10.0), None).gap(4.0).center_y()
            .child(icon(&icons::CHECK, 12.0).color(muted).a11y_hidden())
            .child(text(m).font(s.cfg.font(12.0, 600.0)).color(muted)));
    }
    let label = match s.screen_text.step {
        Step::Idle => "Capture text",
        Step::Selecting => "Select part of the screen…",
        Step::Reading(false) => "Reading text…",
        Step::Reading(true) => "Downloading the OCR model (30 MB)…",
    };
    let idle = s.screen_text.step == Step::Idle;
    col().key("screen-text").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0)
        .child(shown)
        .child(row().key("screen-text-actions").w_full().gap(8.0).center_y()
            .child(icon(&icons::SCAN_TEXT, 16.0).color(muted).a11y_hidden())
            .child(button(s, "screen-text-capture", label, idle).grow(1.0).on_press(Island::screen_text_capture)))
}
