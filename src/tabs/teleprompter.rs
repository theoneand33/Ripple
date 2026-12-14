//! Teleprompter: a script that scrolls up past the Island's top edge, near the camera, at a set
//! number of words a minute. The place in the script is the share of it read (0 to 1), so a new
//! text size or width keeps it. It plays only while Large shows it, and holds Large open.

use std::time::Duration;

use rune::{El, Key, KeyEvent, TextEdit, Tween, Tx, WheelEvent, col, el, row, text, text_input};
use rune_kit::Select;

use super::{Scrolls, Undo, pill, pomodoro::clock_label, shows, tool, undo_button};
use crate::config::{Config, PROMPTER_SIZE, PROMPTER_SPEED, Tab};
use crate::icons;
use crate::island::Island;

/// Line height, as a multiple of the text size.
const LEADING: f32 = 1.35;

pub struct Teleprompter {
    pub editor: TextEdit,
    /// The script shows in its editor, not as the prompt.
    pub editing: bool,
    /// The share read when it last started, paused or moved.
    pub at: f32,
    /// While it plays: when it last started or moved, and when it ends, on the app clock.
    run: Option<(f64, f64)>,
    /// The app clock at the last second, for the time left.
    now: f64,
    /// The laid-out script's height.
    height: f32,
    /// The script's offset. Rune samples it as it draws, so playing runs no timer of ours.
    slide: Tween<[f32; 2]>,
    /// Typed since the last save.
    unsaved: bool,
    /// The display is being kept on.
    awake: bool,
}

impl Teleprompter {
    pub fn new(cfg: &Config) -> Teleprompter {
        Teleprompter { editor: TextEdit::new(&cfg.prompter_text), editing: false, at: 0.0, run: None, now: 0.0, height: 0.0, slide: still(0.0), unsaved: false, awake: false }
    }
}

fn still(y: f32) -> Tween<[f32; 2]> { Tween::linear([0.0, y], [0.0, y], Duration::ZERO) }

/// How many words `script` takes to say. Chinese and Japanese put no spaces between words: two
/// of their characters count as one.
fn words(script: &str) -> f64 {
    let unspaced = |c: char| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}');
    let spaced = script.split(|c: char| c.is_whitespace() || unspaced(c)).filter(|w| w.contains(char::is_alphanumeric)).count();
    spaced as f64 + script.chars().filter(|c| unspaced(*c)).count() as f64 / 2.0
}

impl Island {
    /// Seconds the whole script takes.
    fn prompter_secs(&self) -> f64 { words(&self.prompter.editor.text) * 60.0 / f64::from(self.cfg.prompter_speed) }

    /// When the script ends, on the app clock, while it plays.
    pub(super) fn prompter_end(&self) -> Option<f64> { self.prompter.run.map(|r| r.1) }

    /// The share read at `now`.
    fn prompter_share(&self, now: f64) -> f32 {
        let at = self.prompter.at;
        match self.prompter.run {
            Some((_, end)) if now >= end => 1.0,
            Some((since, end)) => at + (1.0 - at) * ((now - since).max(0.0) / (end - since)) as f32,
            None => at,
        }
    }

    /// It plays where the user can see it: Large stays open, and alerts leave it alone.
    pub fn prompting(&self) -> bool { self.prompter.run.is_some() && shows(self, Tab::Teleprompter) }

    fn prompter_line(&self) -> f32 { LEADING * f32::from(self.cfg.prompter_size) }

    /// How far the script scrolls. It is read along the top line, so it ends with its last line there.
    fn prompter_way(&self) -> f32 { (self.prompter.height - self.prompter_line()).max(0.0) }

    /// Goes to a share of the script, still or playing on from there.
    fn prompter_go(&mut self, share: f32, now: f64) {
        let share = share.clamp(0.0, 1.0);
        let way = self.prompter_way();
        (self.prompter.at, self.prompter.now) = (share, now);
        self.prompter.slide = if self.prompter.run.is_some() {
            let left = f64::from(1.0 - share) * self.prompter_secs();
            self.prompter.run = Some((now, now + left));
            Tween::linear([0.0, -share * way], [0.0, -way], Duration::from_secs_f64(left))
        } else { still(-share * way) };
    }

    fn prompter_pause(&mut self, now: f64) {
        let share = self.prompter_share(now);
        self.prompter.run = None;
        self.prompter_go(share, now);
    }

    pub fn prompter_toggle(&mut self, tx: &mut Tx) {
        let now = tx.clock();
        if self.prompter.run.is_some() { return self.prompter_pause(now) }
        if self.prompter_secs() <= 0.0 { return }
        tx.blur();
        self.prompter.editing = false;
        self.prompter.run = Some((now, now));
        // Held open from here, as if opened by hand, even where the Island rests in Large.
        self.large_by_hand = true;
        // Played to the end, it starts over.
        self.prompter_go(if self.prompter.at >= 1.0 { 0.0 } else { self.prompter.at }, now);
        tx.wake_at(now);
    }

    fn prompter_restart(&mut self, tx: &mut Tx) { self.prompter_go(0.0, tx.clock()) }

    /// Changes the speed or size, keeping the place in the script.
    fn prompter_set(&mut self, tx: &Tx, f: impl FnOnce(&mut Config)) {
        let share = self.prompter_share(tx.clock());
        self.save(f);
        self.prompter_go(share, tx.clock());
    }

    fn prompter_faster(&mut self, steps: i32, tx: &Tx) { self.prompter_set(tx, |c| c.prompter_speed = PROMPTER_SPEED.step(c.prompter_speed, steps)) }

    fn prompter_larger(&mut self, steps: i32, tx: &Tx) { self.prompter_set(tx, |c| c.prompter_size = PROMPTER_SIZE.step(c.prompter_size, steps)) }

    fn prompter_edit(&mut self, tx: &mut Tx) {
        self.prompter_pause(tx.clock());
        self.prompter.editing = true;
        self.prompter.editor.focused = true;
    }

    fn prompter_edited(&mut self) {
        let script = self.prompter.editor.text.clone();
        // Once blank the editor shows anyway; typing from there must not jump to the prompt.
        self.prompter.editing = true;
        // Saved to disk once a second by `prompter_tick`, not on every key.
        self.cfg = self.store.update_unsaved(|c| c.prompter_text = script);
        self.prompter.unsaved = true;
    }

    /// Puts another script in place of this one, from its start, and gives this one back.
    pub(super) fn prompter_replace(&mut self, script: String) -> String {
        let old = std::mem::replace(&mut self.prompter.editor, TextEdit::new(&script)).text.clone();
        self.prompter.run = None;
        self.prompter_go(0.0, self.prompter.now);
        self.save(|c| c.prompter_text = script);
        old
    }

    /// Settings changed elsewhere: an import may bring another script.
    pub(super) fn prompter_reloaded(&mut self) {
        if self.cfg.prompter_text == self.prompter.editor.text { return }
        self.prompter.editor = TextEdit::new(&self.cfg.prompter_text);
        self.prompter.run = None;
        self.prompter_go(0.0, self.prompter.now);
    }

    /// Takes a copy of a note as the script; Undo brings back the one it replaces.
    fn prompter_take(&mut self, key: u64) {
        let Some(note) = self.cfg.notes.iter().find(|n| n.key == key).map(|n| crate::links::plain(&n.text)) else { return };
        let old = self.prompter_replace(note);
        self.undo = (!old.trim().is_empty()).then_some(Undo::Script(old));
    }

    /// Once a second: saves what was typed, and counts the time left down.
    pub(super) fn prompter_tick(&mut self, now: f64) -> bool {
        if std::mem::take(&mut self.prompter.unsaved) { self.store.flush() }
        self.prompter.now = now;
        self.prompting()
    }

    /// Pauses a script that went out of sight, and ends one that ran out: Large then closes as
    /// it does after the pointer leaves, with time to read the last line.
    pub(super) fn prompter_poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        let ended = self.prompter_end().is_some_and(|end| now >= end);
        if self.prompter.run.is_some() && (ended || !self.prompting()) {
            self.prompter_pause(now);
            if ended { self.pick_ended(tx) }
        }
        let playing = self.prompter.run.is_some();
        if std::mem::replace(&mut self.prompter.awake, playing) != playing { tx.set_keep_awake(playing) }
        ended
    }

    /// The tab's own keys while the prompt shows. Left and Right still change tab.
    pub fn prompter_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.tab != Tab::Teleprompter || !shows(self, Tab::Teleprompter) || editing(self) || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt { return false }
        match &ev.key {
            // A held Space is one press.
            Key::Text(t) if t == " " => if !tx.key_repeat() { self.prompter_toggle(tx) },
            Key::Up => self.prompter_faster(1, tx),
            Key::Down => self.prompter_faster(-1, tx),
            Key::Home => self.prompter_restart(tx),
            _ => return false,
        }
        true
    }

    /// The wheel moves through the script; a sideways swipe changes tab, as anywhere.
    fn prompter_wheel(&mut self, e: WheelEvent, tx: &mut Tx) -> bool {
        if self.wheel(e, tx) { return true }
        let now = tx.clock();
        // A mouse wheel's notch is most of the few lines that show: it moves one.
        let dy = if e.notch { e.dy.signum() * self.prompter_line() } else { e.dy };
        let share = self.prompter_share(now) - dy / self.prompter_way().max(1.0);
        self.prompter_go(share, now);
        true
    }
}

/// With no script there is nothing to prompt, so the editor shows.
fn editing(s: &Island) -> bool { s.prompter.editing || s.prompter.editor.text.trim().is_empty() }

pub fn view(s: &Island, layer: &mut Vec<El>) -> El {
    let root = col().key("prompter").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(10.0);
    if editing(s) { root.child(editor(s)).children(capture_hint(s)).child(edit_bar(s, layer)) } else { root.child(prompt(s)).child(play_bar(s)) }
}

fn prompt(s: &Island) -> El {
    let size = f32::from(s.cfg.prompter_size);
    col().key("prompt").w_full().grow(1.0).min_h(0.0).clip_fade(0.0, 6.0, 0.0, 20.0).on_wheel(Island::prompter_wheel)
        .child(
            text(&s.prompter.editor.text).key("prompt-text").w_full().wrap_anywhere()
                .font(s.cfg.font(size, 600.0).lh(s.prompter_line())).color(s.cfg.text())
                .live_offset(&s.prompter.slide)
                .on_layout_tx(|s: &mut Island, [_, _, _, h], tx| if h != s.prompter.height {
                    let share = s.prompter_share(tx.clock());
                    s.prompter.height = h;
                    s.prompter_go(share, tx.clock());
                }),
        )
}

fn play_bar(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let playing = s.prompter.run.is_some();
    let (speed, size) = (s.cfg.prompter_speed, s.cfg.prompter_size);
    let left = f64::from(1.0 - s.prompter_share(s.prompter.now)) * s.prompter_secs();
    let figure = |t: String| text(t).font(s.cfg.font(13.0, 600.0).features("'tnum' 1")).single_line();
    row().key("prompter-bar").w_full().h(28.0).gap(6.0).center_y()
        .child(tool(s, "prompter-play", if playing { &icons::PAUSE } else { &icons::PLAY }, if playing { "Pause" } else { "Play" }).on_press(Island::prompter_toggle))
        .child(tool(s, "prompter-restart", &icons::SKIP_BACK, "Back to start").on_press(Island::prompter_restart))
        .child(figure(clock_label(left.ceil())).key("prompter-left").label(format!("{} left", clock_label(left.ceil()))).color(muted).px(4.0))
        .child(el().grow(1.0))
        .child(tool(s, "prompter-slower", &icons::MINUS, "Slower").on_press(|s: &mut Island, tx: &mut Tx| s.prompter_faster(-1, tx)))
        .child(figure(format!("{speed} wpm")).key("prompter-speed").label(format!("{speed} words a minute")).color(fg))
        .child(tool(s, "prompter-faster", &icons::PLUS, "Faster").on_press(|s: &mut Island, tx: &mut Tx| s.prompter_faster(1, tx)))
        .child(el().w(6.0))
        .child(tool(s, "prompter-smaller", &icons::MINUS, "Smaller text").on_press(|s: &mut Island, tx: &mut Tx| s.prompter_larger(-1, tx)))
        .child(figure(format!("{size} pt")).key("prompter-size").label(format!("Text size {size}")).color(fg))
        .child(tool(s, "prompter-larger", &icons::PLUS, "Larger text").on_press(|s: &mut Island, tx: &mut Tx| s.prompter_larger(1, tx)))
        .child(el().w(6.0))
        .child(tool(s, "prompter-edit", &icons::PENCIL, "Edit script").on_press(Island::prompter_edit))
}

fn editor(s: &Island) -> El {
    let fg = s.cfg.text();
    let input = text_input(&s.prompter.editor, s.cfg.font(14.0, 400.0).lh(20.0)).key("prompter-editor").label("Script").w_full()
        .color(fg).placeholder("Type or paste your script", fg.alpha(0.5 * fg.a))
        .on_edit(|s: &mut Island| &mut s.prompter.editor)
        .on_submit(|s: &mut Island, _| { s.prompter.editor.insert("\n"); s.prompter_edited() })
        .on_input_change(|s: &mut Island, _| s.prompter_edited());
    col().key("prompter-card").w_full().grow(1.0).min_h(0.0).px(14.0).py(10.0).radius(s.cfg.radius(18.0)).fill(super::card(fg))
        // The editor is only as tall as its text: a press on the rest of the card types into it too.
        .on_press(|s: &mut Island| s.prompter.editor.focused = true)
        .child(col().key("prompter-scroll").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(10.0).child(input))
}

/// Someone sharing their screen would share the script too. Linux has no way to hide it.
fn capture_hint(s: &Island) -> Option<El> {
    let fg = s.cfg.text();
    (cfg!(any(windows, target_os = "macos")) && !s.cfg.hide_from_capture).then(|| {
        text("Sharing your screen? Hide the Island from it in Settings → Appearance.").key("prompter-capture")
            .font(s.cfg.font(12.0, 400.0)).color(fg.alpha(0.55 * fg.a)).truncate()
    })
}

fn edit_bar(s: &Island, layer: &mut Vec<El>) -> El {
    const MENU: &str = "prompter-note";
    // Two notes may share a title; the menu tells its choices apart by their text.
    let mut notes: Vec<(String, u64)> = Vec::new();
    for note in s.cfg.notes.iter().filter(|n| !n.text.trim().is_empty()) {
        let title = super::clip(&crate::links::plain(note.text.trim().lines().next().unwrap_or_default()), 40);
        let name = (1..).map(|n| if n == 1 { title.clone() } else { format!("{title} ({n})") }).find(|t| notes.iter().all(|o| o.0 != *t)).unwrap_or_default();
        notes.push((name, note.key));
    }
    let titles: Vec<String> = notes.iter().map(|n| n.0.clone()).collect();
    row().key("prompter-edit-bar").w_full().h(32.0).gap(8.0).center_y()
        .child(
            Select::new("prompter-note", &titles).label("Take the script from a note").width(200.0)
                .placeholder(if notes.is_empty() { "No notes yet" } else { "Take from a note" }).disabled(notes.is_empty())
                .open(s.open_select == Some(MENU))
                .on_toggle(|s: &mut Island| s.open_select = if s.open_select == Some(MENU) { None } else { Some(MENU) })
                .on_close(|s: &mut Island| s.open_select = None)
                .on_choose(move |s: &mut Island, title: &str, _: &mut Tx| {
                    s.open_select = None;
                    if let Some((_, key)) = notes.iter().find(|n| n.0 == title) { s.prompter_take(*key) }
                })
                .build(&s.cfg.kit(), layer),
        )
        .children(undo_button(s, Tab::Teleprompter))
        .child(el().grow(1.0))
        .children((!s.prompter.editor.text.trim().is_empty()).then(|| pill(s, "prompter-done", "Done").on_press(|s: &mut Island, tx: &mut Tx| { tx.blur(); s.prompter.editing = false })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Item, Store};
    use crate::island::{CANVAS, Mode};
    use rune::{Env, Mods, Runtime};

    /// The tab open on a script of `words` words, at 60 words a minute: one a second.
    fn open(words: usize, cfg: Config) -> Runtime<Island> {
        let cfg = Config { prompter_text: vec!["word"; words].join(" "), prompter_speed: 60, standby: false, ..cfg };
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        s.set_mode(Mode::Large);
        s.set_tab(Tab::Teleprompter);
        let mut rt = Runtime::new(s, crate::island::view, CANVAS, Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        rt.frame(0.0);
        rt
    }

    fn key(rt: &mut Runtime<Island>, key: Key) -> bool {
        let mut took = false;
        rt.update(|s, tx| took = s.key(&KeyEvent { key, mods: Mods::default() }, tx));
        took
    }
    fn space() -> Key { Key::Text(" ".into()) }
    fn share(rt: &mut Runtime<Island>) -> f32 {
        let mut share = 0.0;
        rt.update(|s, tx| share = s.prompter_share(tx.clock()));
        share
    }
    fn near(a: f32, b: f32) -> bool { (a - b).abs() < 0.02 }

    #[test]
    fn words_count_what_is_said() {
        assert_eq!(words("Good  morning,\n\n— everyone!"), 3.0);
        assert_eq!(words("大家早上好吗"), 3.0);
        assert_eq!(words(" — \n"), 0.0);
    }

    #[test]
    fn it_scrolls_by_time_however_few_frames_draw() {
        // At the usual size, and with the whole Island drawn larger.
        for island_scale in [100.0, 150.0] {
            let mut rt = open(100, Config { island_scale, ..Config::default() });
            let top = |rt: &Runtime<Island>| rt.presented("prompt-text").unwrap().0[1];
            let start = top(&rt);
            assert!(key(&mut rt, space()));
            rt.frame(0.0);
            // One long frame.
            rt.frame(25.0);
            assert!(near(share(&mut rt), 0.25), "{}", share(&mut rt));
            let way = rt.state.prompter_way();
            assert!(way > 5.0 * 28.0, "it wraps");
            let gone = (start - top(&rt)) / way;
            assert!(near(gone, 0.25), "drawn at {gone}");
            key(&mut rt, space());
            rt.frame(30.0);
            assert!(near(share(&mut rt), 0.25) && near((start - top(&rt)) / way, 0.25), "paused");
        }
    }

    #[test]
    fn speed_and_size_keep_the_place() {
        let mut rt = open(100, Config::default());
        key(&mut rt, space());
        rt.frame(0.0);
        rt.frame(50.0);
        key(&mut rt, Key::Up);
        assert!(near(share(&mut rt), 0.5));
        assert_eq!(rt.state.cfg.prompter_speed, 70);
        rt.update(|s, tx| s.prompter_larger(3, tx));
        rt.frame(0.0);
        assert!(near(share(&mut rt), 0.5));
        key(&mut rt, Key::Home);
        assert!(near(share(&mut rt), 0.0));
    }

    #[test]
    fn leaving_the_tab_pauses_it() {
        let mut s = Island::new(Store::memory(Config { prompter_text: "one two three four".into(), prompter_speed: 60, ..Config::default() }), Vec::new());
        let tx = &mut Tx::default();
        s.set_mode(Mode::Large);
        s.set_tab(Tab::Teleprompter);
        s.prompter_toggle(tx);
        s.set_tab(Tab::Notes);
        s.poll(1.0, tx);
        s.set_tab(Tab::Teleprompter);
        s.poll(3.0, tx);
        assert_eq!((s.prompting(), s.prompter.at), (false, 0.25));
    }

    #[test]
    fn its_keys_are_its_own_and_the_arrows_still_change_tab() {
        let mut rt = open(10, Config::default());
        key(&mut rt, Key::Left);
        assert_ne!(rt.state.tab, Tab::Teleprompter);
        assert!(!key(&mut rt, space()) && !key(&mut rt, Key::Up), "another tab's keys");
        rt.update(|s, tx| { s.set_tab(Tab::Teleprompter); s.prompter_edit(tx) });
        assert!(!key(&mut rt, space()), "the editor's Space is typed");
    }

    #[test]
    fn an_imported_script_replaces_the_one_in_the_editor() {
        let store = Store::memory(Config { prompter_text: "Mine".into(), ..Config::default() });
        let mut s = Island::new(store.clone(), Vec::new());
        store.update(|c| c.prompter_text = "Imported".into());
        s.reload();
        assert_eq!(s.prompter.editor.text, "Imported");
    }

    #[test]
    fn a_note_replaces_the_script_and_undo_brings_it_back() {
        let store = Store::memory(Config { prompter_text: "Mine".into(), notes: vec![Item::new("Talk\nSee [[Plan]]")], ..Config::default() });
        let mut s = Island::new(store, Vec::new());
        s.prompter_take(s.cfg.notes[0].key);
        assert_eq!((s.store.get().prompter_text.as_str(), s.prompter.editor.text.as_str()), ("Talk\nSee Plan", "Talk\nSee Plan"));
        s.undo();
        assert_eq!((s.store.get().prompter_text.as_str(), s.prompter.editor.text.as_str()), ("Mine", "Mine"));
        s.undo();
        assert_eq!(s.prompter.editor.text, "Talk\nSee Plan", "and back again");
    }
}
