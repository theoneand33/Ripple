//! Find on screen, in Screen Text: takes a picture of every display (`shot.rs`), reads the text on
//! them (`ocr.rs`), and marks each place the typed text appears (`find.rs`) over the real screen.
//! The marks show what was there when the picture was taken, so they go as soon as the tab does.

use std::sync::atomic::{AtomicU64, Ordering};

use rune::{Color, Cx, El, Key, KeyEvent, OverlayHandle, OverlayInput, OverlayOptions, OverlayPlacement, OverlaySpec, Tx, col, el, row, text};

use super::{Scrolls, button, card, keyed_field, pill, tab_arrows, tool};
use crate::config::Tab;
use crate::icons;
use crate::island::{Host, Island};
use crate::ocr::Line;
use crate::platform::Screen;

/// Most places marked and listed: a single letter is everywhere, and helps nobody.
const MOST: usize = 200;

pub struct Find {
    pub step: Step,
    /// The displays the picture was taken of, and the lines read on each, in points on it.
    pub read: Vec<(Screen, Vec<Line>)>,
    /// The query `hits` answers.
    searched: String,
    hits: Vec<Hit>,
    /// The hit marked more strongly, and shown in the list.
    current: usize,
    /// The hit last copied, or `None` inside for all of them.
    copied: Option<Option<usize>>,
    marks: Highlights,
    /// Tells this search from one closed meanwhile.
    id: u64,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Step {
    /// The picture is being taken: the Island stays out of it.
    Capturing,
    /// Reading the displays; `true` while the model first downloads.
    Reading(bool),
    Ready,
    Failed(String),
}

/// One place the query appears: its display and line in `Find::read`, and its box there.
#[derive(Clone, PartialEq, Debug)]
struct Hit { display: usize, line: usize, rect: [f32; 4] }

/// What a display's overlay draws: boxes in points on it, the current hit's flagged.
type Marks = Vec<([f32; 4], bool)>;

/// An overlay on each display and the marks it was last given. Dropped, they leave the screen.
#[derive(Default)]
struct Highlights(Vec<(OverlayHandle<Marks>, Marks)>);

impl Drop for Highlights {
    fn drop(&mut self) { for (overlay, _) in &self.0 { overlay.close() } }
}

impl Highlights {
    /// None where they would black out the screen: the matches are still listed.
    fn over(host: &Host, screens: impl Iterator<Item = Screen>) -> Highlights {
        if !crate::platform::see_through() { return Highlights::default() }
        Highlights(screens.map(|screen| {
            let build = move || {
                let options = OverlayOptions { placement: Some(OverlayPlacement::FullScreen), display: screen.target, input: OverlayInput::None, ..Default::default() };
                (OverlaySpec::new("ripple-find", screen.size, |marks: &Marks, _: &mut Cx<Marks>| highlights(marks)).options(options), Marks::new())
            };
            let overlay = match host { Host::Window(app) => app.overlay(build), Host::Overlay(_, app, _) => app.overlay(build) };
            overlay.show();
            (overlay, Marks::new())
        }).collect())
    }

    fn set(&mut self, wanted: Vec<Marks>) {
        for ((overlay, shown), marks) in self.0.iter_mut().zip(wanted) {
            if *shown == marks { continue }
            *shown = marks.clone();
            overlay.update(move |s, _| *s = marks);
        }
    }
}

impl Find {
    pub fn new(step: Step) -> Find {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Find { step, read: Vec::new(), searched: String::new(), hits: Vec::new(), current: 0, copied: None, marks: Highlights::default(), id: NEXT.fetch_add(1, Ordering::Relaxed) }
    }

    /// Looks for `query`, unless the hits already answer it.
    fn search(&mut self, query: &str) -> bool {
        if self.searched == query { return false }
        self.searched = query.to_string();
        self.hits = self.read.iter().enumerate()
            .flat_map(|(display, (_, lines))| lines.iter().enumerate().map(move |(line, l)| (display, line, l)))
            .flat_map(|(display, line, l)| crate::find::places(l, &self.searched).into_iter().map(move |rect| Hit { display, line, rect }))
            .take(MOST).collect();
        (self.current, self.copied) = (0, None);
        true
    }

    fn line(&self, hit: &Hit) -> &str { &self.read[hit.display].1[hit.line].text }

    /// Each line with a hit once, in order.
    fn found(&self) -> String {
        let mut hits: Vec<&Hit> = self.hits.iter().collect();
        hits.dedup_by_key(|h| (h.display, h.line));
        hits.into_iter().map(|h| self.line(h)).collect::<Vec<_>>().join("\n")
    }

    /// What each display shows. Nothing is drawn over the Island, whose `parts` lie on `under`.
    fn marks(&self, under: &str, parts: &[[f32; 4]]) -> Vec<Marks> {
        let covered = |[x, y, w, h]: [f32; 4]| parts.iter().any(|p| x < p[0] + p[2] && p[0] < x + w && y < p[1] + p[3] && p[1] < y + h);
        self.read.iter().enumerate().map(|(display, (screen, _))| {
            self.hits.iter().enumerate().filter(|(_, h)| h.display == display && !(screen.name == under && covered(h.rect)))
                .map(|(i, h)| (h.rect, i == self.current)).collect()
        }).collect()
    }
}

/// `lines`, read in a picture `width` pixels wide, as they lie on `screen` in points.
fn on_screen(lines: Vec<Line>, width: u32, screen: &Screen) -> Vec<Line> {
    let k = screen.size.0 / width.max(1) as f32;
    lines.into_iter().map(|l| Line { rect: l.rect.map(|v| v * k), ..l }).collect()
}

/// Takes the picture and reads it, off the UI thread.
fn run(me: &Host, id: u64, screens: Vec<Screen>) {
    // The Island was just told to draw nothing: compositors may still fade or hold its last frame.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let shots = crate::shot::displays(&screens);
    let dir = crate::ocr::models_dir();
    let downloads = dir.as_deref().is_some_and(|d| !crate::ocr::ready(d));
    let step = match &shots { Ok(_) => Step::Reading(downloads), Err(e) => Step::Failed(e.clone()) };
    // Back at once, to type in while the text is read.
    me.update(move |s, tx| s.find_back(id, step, tx));
    let Ok(shots) = shots else { return };
    let widths: Vec<u32> = shots.iter().map(|i| i.width()).collect();
    let read = dir.ok_or_else(|| "No folder available for the OCR model.".to_string()).and_then(|dir| crate::ocr::lines(&dir, shots));
    let read = read.map(|read| read.into_iter().zip(widths).zip(screens).map(|((lines, width), screen)| { let lines = on_screen(lines, width, &screen); (screen, lines) }).collect::<Vec<_>>());
    let marks = read.as_ref().map(|read| Highlights::over(me, read.iter().map(|r| r.0.clone()))).unwrap_or_default();
    me.update(move |s, _| s.find_done(id, read, marks));
}

impl Island {
    /// Looks for text on every display. A search already open reads them again for its query.
    pub fn find_start(&mut self) {
        if self.screen_text.step != super::ScreenTextStep::Idle { return }
        if self.screen_text.find.is_none() { self.screen_text.find_query.replace_text("") }
        let find = Find::new(Step::Capturing);
        let id = find.id;
        self.screen_text.find = Some(find);
        let Some(me) = self.me.clone() else { return };
        let screens = self.screens.clone();
        std::thread::spawn(move || run(&me, id, screens));
    }

    /// The picture is taken, or failed: the Island comes back with the keyboard in its field.
    fn find_back(&mut self, id: u64, step: Step, tx: &mut Tx) {
        let Some(find) = self.screen_text.find.as_mut().filter(|f| f.id == id) else { return };
        find.step = step;
        self.open_by_hand(Tab::ScreenText);
        if !self.focused && let Some(me) = &self.me { me.take_focus(None) }
        tx.focus("find-query", true);
    }

    /// The text is read: the matches show, wherever the user went meanwhile.
    fn find_done(&mut self, id: u64, read: Result<Vec<(Screen, Vec<Line>)>, String>, marks: Highlights) {
        let Some(find) = self.screen_text.find.as_mut().filter(|f| f.id == id) else { return };
        find.step = match read { Ok(read) => { (find.read, find.marks) = (read, marks); Step::Ready } Err(e) => Step::Failed(e) };
        if !(self.finding() && self.large_open()) { self.open_by_hand(Tab::ScreenText) }
    }

    /// Ends the search. The pointer may be out over a mark, so the Island waits a moment for it.
    fn find_close(&mut self, tx: &mut Tx) {
        self.screen_text.find = None;
        self.linger(tx);
    }

    /// The Island stays out of the picture being taken.
    pub fn unseen(&self) -> bool { self.screen_text.find.as_ref().is_some_and(|f| f.step == Step::Capturing) }

    /// A search holds the Island open while the pointer visits what it marked.
    pub fn finding(&self) -> bool { self.screen_text.find.is_some() && super::shows(self, Tab::ScreenText) }

    /// Before every frame: looks for what was typed, and keeps the marks to what is still open.
    pub fn find_poll(&mut self) -> bool {
        let open = self.large_open() && super::shows(self, Tab::ScreenText);
        let Some(find) = &mut self.screen_text.find else { return false };
        if !matches!(find.step, Step::Ready | Step::Failed(_)) { return false }
        if !open { self.screen_text.find = None; return true }
        let changed = find.search(&self.screen_text.find_query.text);
        let (k, (x, y)) = (self.placement.zoom, self.placement.window);
        let parts: Vec<[f32; 4]> = self.parts().into_iter().map(|p| [(x + p.rect[0]) * k, (y + p.rect[1]) * k, p.rect[2] * k, p.rect[3] * k]).collect();
        let under = self.screen().name;
        if let Some(find) = &mut self.screen_text.find { let marks = find.marks(&under, &parts); find.marks.set(marks) }
        changed
    }

    fn find_go(&mut self, i: usize, tx: &mut Tx) {
        let Some(find) = &mut self.screen_text.find else { return };
        if i >= find.hits.len() { return }
        find.current = i;
        tx.scroll_into_view(format!("find-hit-{i}"));
    }

    /// Steps to the hit `by` places on, around the ends.
    fn find_step(&mut self, by: isize, tx: &mut Tx) {
        let Some(find) = &self.screen_text.find else { return };
        let count = find.hits.len() as isize;
        if count > 0 { self.find_go((find.current as isize + by).rem_euclid(count) as usize, tx) }
    }

    /// The search's keys, in its field and after a press on one of its buttons.
    pub fn find_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if !self.finding() { return false }
        match ev.key {
            Key::Down => self.find_step(1, tx),
            Key::Up => self.find_step(-1, tx),
            Key::Escape => self.find_close(tx),
            _ => return false,
        }
        true
    }

    /// Copies the line of one hit, or of every hit.
    fn find_copy(&mut self, which: Option<usize>, tx: &mut Tx) {
        let Some(find) = &mut self.screen_text.find else { return };
        let copied = match which { Some(i) => find.hits.get(i).map(|h| find.line(h).to_string()), None => Some(find.found()) };
        if let Some(t) = copied.filter(|t| !t.is_empty()) { tx.copy(t); find.copied = Some(which) }
    }
}

pub fn view(s: &Island, find: &Find) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let (hits, ready) = (&find.hits, find.step == Step::Ready);
    let typed = !s.screen_text.find_query.text.trim().is_empty();
    let round = |key: &str, glyph, label: &str, on: bool| tool(s, key, glyph, label).size(34.0, 34.0).radius(s.cfg.radius(17.0)).disabled(!on).focusable(on).opacity(if on { 1.0 } else { 0.4 });
    let many = !hits.is_empty();
    let mut bar = row().key("find-bar").w_full().gap(8.0).center_y()
        .child(keyed_field(s, "find-query", &s.screen_text.find_query, "Find text on screen", |s| &mut s.screen_text.find_query, |s: &mut Island, tx: &mut Tx| s.find_step(1, tx), |s, ev, tx| s.find_key(ev, tx) || tab_arrows(s, ev, tx)));
    if many {
        let count = format!("{} of {}{}", find.current + 1, hits.len(), if hits.len() == MOST { "+" } else { "" });
        bar = bar.child(text(count).key("find-count").font(s.cfg.font(12.0, 600.0).features("'tnum' 1")).color(muted));
    }
    let bar = bar
        .child(round("find-previous", &icons::CHEVRON_UP, "Previous match", many).on_press(|s: &mut Island, tx: &mut Tx| s.find_step(-1, tx)))
        .child(round("find-next", &icons::CHEVRON_DOWN, "Next match", many).on_press(|s: &mut Island, tx: &mut Tx| s.find_step(1, tx)))
        .child(round("find-close", &icons::X, "Close search", true).on_press(Island::find_close));

    let lines: usize = find.read.iter().map(|r| r.1.len()).sum();
    let displays = if s.screens.len() == 1 { "the screen".to_string() } else { format!("{} displays", s.screens.len()) };
    let message = match &find.step {
        Step::Capturing | Step::Reading(false) => Some(format!("Reading the text on {displays}…")),
        Step::Reading(true) => Some("Downloading the OCR model (30 MB)…".into()),
        Step::Failed(e) => Some(e.clone()),
        Step::Ready if lines == 0 => Some("No text found on screen.".into()),
        Step::Ready if !typed => Some(format!("{lines} {} of text on {displays}. Type to mark every match on screen.", if lines == 1 { "line" } else { "lines" })),
        Step::Ready if !many => Some("No match on screen.".into()),
        Step::Ready => None,
    };
    let body = col().key("find-body").w_full().grow(1.0).min_h(0.0).radius(s.cfg.radius(14.0)).fill(card(fg));
    let body = match message {
        Some(m) => body.child(text(m).key("find-message").font(s.cfg.font(14.0, 400.0).lh(20.0)).color(muted).w_full().wrap().px(14.0).py(12.0)),
        None => {
            let rows = hits.iter().enumerate().fold(col().key("find-hits").w_full().px(6.0).py(6.0).gap(2.0), |list, (i, hit)| list.child(hit_row(s, find, i, hit)));
            body.child(col().key("find-scroll").w_full().h_full().scrolls().scroll_edge_fade(12.0).child(rows))
        }
    };
    let settled = matches!(find.step, Step::Ready | Step::Failed(_));
    let mut actions = row().key("find-actions").w_full().gap(8.0).center_y()
        .child(button(s, "find-again", if settled { "Read the screen again" } else { "Reading…" }, settled).grow(1.0).on_press(Island::find_start));
    if ready && many {
        let label = if find.copied == Some(None) { "Copied" } else { "Copy all lines" };
        actions = actions.child(pill(s, "find-copy-all", label).h(34.0).radius(s.cfg.radius(17.0)).on_press(|s: &mut Island, tx: &mut Tx| s.find_copy(None, tx)));
    }
    col().key("find").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0).child(bar).child(body).child(actions)
}

/// A hit's line: a press marks it on screen, and its button copies it.
fn hit_row(s: &Island, find: &Find, i: usize, hit: &Hit) -> El {
    let fg = s.cfg.text();
    let copied = find.copied == Some(Some(i));
    let line = find.line(hit);
    let mut open = row().key(format!("find-open-{i}")).role("button").label(line).focusable(true).grow(1.0).min_w(0.0).h(32.0).pl(10.0).gap(8.0).center_y()
        .child(text(line).font(s.cfg.font(14.0, 500.0)).color(fg).single_line().truncate().grow(1.0).min_w(0.0).a11y_hidden());
    if find.read.len() > 1 {
        open = open.child(text(&find.read[hit.display].0.name).font(s.cfg.font(12.0, 400.0)).color(fg.alpha(0.5 * fg.a)).single_line().truncate().max_w(110.0));
    }
    row().key(format!("find-hit-{i}")).w_full().pr(4.0).gap(6.0).center_y().radius(s.cfg.radius(10.0))
        .fill(fg.alpha(if i == find.current { 0.12 } else { 0.0 } * fg.a)).hover(fg.alpha(0.08 * fg.a))
        .child(open.on_press(move |s: &mut Island, tx: &mut Tx| s.find_go(i, tx)))
        .child(tool(s, &format!("find-copy-{i}"), if copied { &icons::CHECK } else { &icons::COPY }, if copied { "Copied" } else { "Copy line" }).on_press(move |s: &mut Island, tx: &mut Tx| s.find_copy(Some(i), tx)))
}

/// A display's marks: every match boxed, the current one in a stronger colour.
fn highlights(marks: &Marks) -> El {
    let hex = |h| rune::color::hex(h).unwrap_or(Color::WHITE);
    let (found, current) = (hex("#FFD60A"), hex("#FF6A00"));
    marks.iter().enumerate().fold(el().key("highlights").w_full().h_full(), |all, (i, ([x, y, w, h], now))| {
        let ink = if *now { current } else { found };
        // Room around the letters, so the border doesn't run through them.
        all.child(el().key(format!("mark-{i}")).absolute(x - 3.0, y - 2.0).size(w + 6.0, h + 4.0).radius(4.0).fill(ink.alpha(0.25)).border(if *now { 3.0 } else { 2.0 }, ink))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use crate::island::{CANVAS, Mode};
    use rune::{Env, Runtime};

    const ENV: Env = Env { system_dark: true, scale: 1.0 };

    fn screen(name: &str) -> Screen {
        Screen { name: name.into(), target: rune::DisplayTarget::Primary, size: (1920.0, 1080.0), scale: 1.0, origin: (0.0, 0.0), extent: (1920.0, 1080.0), position: (0, 0), primary: name == "A" }
    }

    fn line(text: &str, x: f32, y: f32) -> Line { Line { text: text.into(), rect: [x, y, 200.0, 20.0] } }

    /// Screen Text open on a search for `query` in two displays' lines.
    fn searching(query: &str) -> Runtime<Island> {
        let mut s = Island::new(Store::memory(Config { default_tab: Tab::ScreenText, standby: false, ..Config::default() }), vec![screen("A"), screen("B")]);
        s.open_by_hand(Tab::ScreenText);
        assert_eq!(s.mode, Mode::Large);
        let mut find = Find::new(Step::Ready);
        find.read = vec![
            // The Large Island covers the first line on its own display.
            (screen("A"), vec![line("Order 1: order again", 860.0, 100.0), line("Order 2", 40.0, 900.0)]),
            (screen("B"), vec![line("No match", 0.0, 0.0), line("order 3", 860.0, 100.0)]),
        ];
        s.screen_text.find_query.replace_text(query);
        s.screen_text.find = Some(find);
        let window = (s.placement.canvas_w, CANVAS.1);
        let mut rt = Runtime::new(s, crate::island::view, window, ENV);
        turn(&mut rt);
        rt
    }

    /// One turn of the event loop: a poll, then a frame.
    fn turn(rt: &mut Runtime<Island>) {
        rt.update(|s, tx| { let now = tx.clock(); s.poll(now, tx); });
        rt.frame(0.1);
    }

    fn find(rt: &Runtime<Island>) -> &Find { rt.state.screen_text.find.as_ref().expect("a search is open") }

    #[test]
    fn steps_go_through_every_display_and_around() {
        let mut rt = searching("ORDER");
        assert_eq!(find(&rt).hits.len(), 4);
        rt.update(|s, tx| s.find_step(-1, tx));
        assert_eq!((find(&rt).current, find(&rt).line(&find(&rt).hits[3])), (3, "order 3"));
        rt.update(|s, tx| s.find_step(1, tx));
        assert_eq!(find(&rt).current, 0);
    }

    #[test]
    fn copies_one_line_or_each_line_once() {
        let mut rt = searching("order");
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        rt.update(|s, tx| s.find_copy(Some(3), tx));
        assert_eq!(clipboard.text().unwrap().as_str(), "order 3");
        rt.update(|s, tx| s.find_copy(None, tx));
        assert_eq!(clipboard.text().unwrap().as_str(), "Order 1: order again\nOrder 2\norder 3");
    }

    #[test]
    fn the_keys_work_after_a_press_on_a_button() {
        let mut rt = searching("order");
        rt.on_key = Some(Island::key);
        rt.click("find-copy-1");
        turn(&mut rt);
        assert_eq!(find(&rt).copied, Some(Some(1)));
        let press = |rt: &mut Runtime<Island>, key| { rt.key(KeyEvent { key, mods: rune::Mods::default() }); turn(rt) };
        press(&mut rt, Key::Down);
        assert_eq!(find(&rt).current, 1);
        press(&mut rt, Key::Escape);
        assert!(rt.state.screen_text.find.is_none());
    }

    #[test]
    fn reading_again_keeps_the_query_and_a_new_search_starts_empty() {
        let mut rt = searching("order");
        rt.update(|s, _| s.find_start());
        assert_eq!(rt.state.screen_text.find_query.text, "order");
        rt.update(|s, tx| { s.find_close(tx); s.find_start(); });
        assert_eq!(rt.state.screen_text.find_query.text, "");
    }

    #[test]
    fn changed_displays_and_a_new_shot_end_the_search() {
        let mut rt = searching("order");
        rt.update(|s, _| s.displays_changed(vec![screen("A")]));
        assert!(rt.state.screen_text.find.is_none());
        let mut rt = searching("order");
        rt.update(|s, _| s.screenshot());
        assert!(rt.state.screen_text.find.is_none());
    }

    #[test]
    fn a_new_query_replaces_the_matches() {
        let mut rt = searching("order");
        rt.update(|s, tx| { s.find_step(2, tx); s.screen_text.find_query.replace_text("order 3"); });
        turn(&mut rt);
        assert_eq!((find(&rt).hits.len(), find(&rt).current), (1, 0));
    }

    #[test]
    fn closing_the_island_takes_the_marks_off_the_screen() {
        let mut rt = searching("order");
        rt.update(|s, _| s.set_mode(Mode::Still));
        turn(&mut rt);
        assert!(rt.state.screen_text.find.is_none());
    }

    #[test]
    fn a_search_still_reading_outlives_the_island_closing() {
        let mut rt = searching("");
        let id = find(&rt).id;
        rt.update(|s, _| { s.screen_text.find.as_mut().unwrap().step = Step::Reading(false); s.set_mode(Mode::Still) });
        turn(&mut rt);
        rt.update(move |s, _| s.find_done(id + 1000, Ok(Vec::new()), Highlights::default()));
        assert_eq!(find(&rt).step, Step::Reading(false), "another search's answer is not this one's");
        rt.update(move |s, _| s.find_done(id, Ok(Vec::new()), Highlights::default()));
        turn(&mut rt);
        assert_eq!((&find(&rt).step, rt.state.mode), (&Step::Ready, Mode::Large));
    }

    #[test]
    fn nothing_is_marked_over_the_island() {
        let rt = searching("order");
        let k = rt.state.placement.zoom;
        let (x, y) = rt.state.placement.window;
        let parts: Vec<_> = rt.state.parts().iter().map(|p| [(x + p.rect[0]) * k, (y + p.rect[1]) * k, p.rect[2] * k, p.rect[3] * k]).collect();
        let marks = find(&rt).marks("A", &parts);
        assert_eq!(marks.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1], "the same place on the other display is marked");
        assert_eq!(marks[0][0].0[1], 900.0);
    }

    #[test]
    fn the_island_is_nowhere_in_the_picture() {
        let mut rt = searching("");
        assert!(rt.find("island").is_some());
        rt.update(|s, _| s.screen_text.find.as_mut().unwrap().step = Step::Capturing);
        turn(&mut rt);
        assert!(rt.find("island").is_none() && rt.state.parts().is_empty());
        assert_eq!(rt.state.mode, Mode::Large);
    }

    #[test]
    fn a_mark_lies_around_its_text_at_the_displays_scale() {
        // A 3840 pixel picture of a 1920 point display.
        let lines = on_screen(vec![Line { text: "Total".into(), rect: [200.0, 100.0, 80.0, 40.0] }], 3840, &screen("A"));
        assert_eq!(lines[0].rect, [100.0, 50.0, 40.0, 20.0]);
        let mut rt = Runtime::new(vec![(lines[0].rect, true)], |m: &Marks, _: &mut Cx<Marks>| highlights(m), (1920.0, 1080.0), ENV);
        rt.frame(0.0);
        assert_eq!(rt.presented("mark-0").unwrap().0, [97.0, 48.0, 46.0, 24.0]);
    }
}
