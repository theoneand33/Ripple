//! Marking up the last screenshot in Screen Text: the shot, its marks and the tools that draw them.
//! `markup.rs` puts the marks into the pixels after each edit, off the UI thread. What it returns is
//! both what the tab shows and what Copy and Save give, so the two can't differ.

use std::path::PathBuf;
use std::sync::Arc;

use rune::{ClipboardContent, ClipboardImage, Color, Cursor, Drag, El, FileDialogOptions, FileDialogResult, Image, ImageCache, Key, KeyEvent, Phase, Pixels, SurfaceFit, Tx, col, el, icon, row, text, text_input};

use super::{button, card, chip_button, tool};
use crate::config::Tab;
use crate::icons;
use crate::island::{Island, LARGE_EDGE, estimate_width};
use crate::markup::{self, Mark, Point};

/// The last screenshot and the marks on it.
pub struct Shot {
    /// This shot and no later one: work done for it finds it by this.
    id: Arc<()>,
    original: Picture,
    /// The shot with its marks, as of edit `flat`: all that leaves Ripple.
    shown: Picture,
    marks: Vec<Mark>,
    /// How many of `marks` `shown` has; the rest are drawn over it until it catches up.
    drawn: usize,
    edit: u64,
    flat: u64,
    busy: bool,
    /// What to do with `shown` once it has every mark.
    wants: Vec<Export>,
    marking: bool,
    tool: Tool,
    /// Where the press being dragged began, and the mark it would make.
    press: Option<(Point, Option<Mark>)>,
    /// Where the label being typed goes; its text is `ScreenText::label`.
    typing: Option<Point>,
    overlay: Option<Pixels>,
}

#[derive(Clone)]
struct Picture { png: ClipboardImage, preview: Option<Image> }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool { Arrow, Box, Text, Blur }

impl Tool {
    const ALL: [(Tool, &str, &str); 4] = [(Tool::Arrow, "markup-arrow", "Arrow"), (Tool::Box, "markup-box", "Box"), (Tool::Text, "markup-label", "Text"), (Tool::Blur, "markup-blur", "Blur")];

    /// What a drag from `a` to `b` draws; a label is typed instead.
    fn mark(self, a: Point, b: Point) -> Option<Mark> {
        let flat = (a[0] - b[0]).abs() < 1.0 || (a[1] - b[1]).abs() < 1.0;
        match self {
            Tool::Arrow => (a != b).then_some(Mark::Arrow(a, b)),
            Tool::Box => (!flat).then_some(Mark::Box(a, b)),
            Tool::Blur => (!flat).then_some(Mark::Blur(a, b)),
            Tool::Text => None,
        }
    }
}

enum Export { Copy, Save, SaveTo(PathBuf) }

impl Shot {
    pub fn new(png: ClipboardImage, preview: Option<Image>) -> Shot {
        let original = Picture { png, preview };
        Shot {
            id: Arc::new(()), shown: original.clone(), original, marks: Vec::new(), drawn: 0, edit: 0, flat: 0, busy: false, wants: Vec::new(),
            marking: false, tool: Tool::Arrow, press: None, typing: None, overlay: None,
        }
    }

    pub fn size(&self) -> (u32, u32) { self.original.png.size() }

    /// The shot with its marks, once its picture is loaded.
    pub fn preview(&self) -> Option<&Pixels> { self.shown.preview.as_ref().filter(|p| p.is_ready() && p.error().is_none()).map(Image::pixels) }

    /// The shot with every mark, put in `frame`: those not in its pixels yet, or that failed to get
    /// there, are drawn over it, so what a blur covers never shows.
    pub fn picture(&self, frame: El) -> El {
        let all = |key| el().key(key).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert().a11y_hidden();
        let shot = self.preview().map(|p| all("markup-shot").pixels_fit(p, SurfaceFit::Fit));
        let marks = self.overlay.as_ref().map(|p| all("markup-marks").pixels_fit(p, SurfaceFit::Fit));
        shot.into_iter().chain(marks).fold(frame, El::child)
    }

    /// A drag is drawing a mark: the Island stays open wherever the pointer goes.
    pub fn held(&self) -> bool { self.press.is_some() }

    /// Draws what `shown` lacks.
    fn redraw(&mut self) {
        let held = self.press.iter().filter_map(|(_, mark)| mark.as_ref());
        let marks: Vec<Mark> = self.marks[self.drawn..].iter().chain(held).cloned().collect();
        if marks.is_empty() { self.overlay = None; return }
        let img = markup::overlay(self.size(), &marks);
        // One handle for the whole drag: its picture is replaced in place.
        self.overlay.get_or_insert_with(Pixels::new).set(img.width(), img.height(), img.into_raw());
    }
}

/// The marked shot, its preview loaded: decoding here too keeps the old one showing until then.
fn flatten(png: &[u8], marks: &[Mark]) -> Result<Picture, String> {
    let png = ClipboardImage::from_png(markup::flatten(png, marks)?).ok_or("the picture is too big")?;
    let preview = ImageCache::new(Arc::new(|| {})).load(png.png().to_vec());
    let _ = preview.wait();
    Ok(Picture { png, preview: Some(preview) })
}

impl Island {
    fn shot(&mut self, id: &Arc<()>) -> Option<&mut Shot> { self.screen_text.shot.as_mut().filter(|s| Arc::ptr_eq(&s.id, id)) }

    pub fn markup_start(&mut self) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        shot.marking = true;
        self.screen_text.note = None;
        // From its Overview tile, which is too small to draw in.
        if self.tab != Tab::ScreenText { self.open_by_hand(Tab::ScreenText) }
    }

    fn markup_done(&mut self, tx: &mut Tx) {
        self.markup_label_done(tx);
        if let Some(shot) = &mut self.screen_text.shot { shot.marking = false }
        // The Island shrinks away from the button under the pointer.
        self.linger(tx);
    }

    fn markup_tool(&mut self, tool: Tool, tx: &mut Tx) {
        self.markup_label_done(tx);
        if let Some(shot) = &mut self.screen_text.shot { shot.tool = tool }
    }

    pub fn markup_edit(&mut self, edit: impl FnOnce(&mut Vec<Mark>), tx: &mut Tx) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        edit(&mut shot.marks);
        shot.edit += 1;
        shot.drawn = shot.drawn.min(shot.marks.len());
        shot.redraw();
        self.screen_text.note = None;
        self.markup_flatten(tx);
    }

    /// Brings `shown` up to the last edit, one run at a time: an edit made meanwhile runs after it.
    fn markup_flatten(&mut self, tx: &mut Tx) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        if shot.busy || shot.flat == shot.edit { return }
        let (id, edit) = (shot.id.clone(), shot.edit);
        if shot.marks.is_empty() { let original = shot.original.clone(); return self.markup_flat(&id, edit, Ok(original), tx) }
        shot.busy = true;
        let (png, marks) = (shot.original.png.clone(), shot.marks.clone());
        let work = move || flatten(png.png(), &marks);
        let Some(me) = self.me.clone() else { return self.markup_flat(&id, edit, work(), tx) };
        std::thread::spawn(move || { let flat = work(); me.update(move |s, tx| s.markup_flat(&id, edit, flat, tx)) });
    }

    /// The marks as of `edit` are in the pixels. Dropped when a later edit or shot has overtaken it.
    fn markup_flat(&mut self, id: &Arc<()>, edit: u64, flat: Result<Picture, String>, tx: &mut Tx) {
        let Some(shot) = self.shot(id) else { return };
        shot.busy = false;
        if edit != shot.edit { return self.markup_flatten(tx) }
        match flat {
            Ok(picture) => {
                (shot.shown, shot.flat, shot.drawn) = (picture, edit, shot.marks.len());
                shot.redraw();
                for export in std::mem::take(&mut shot.wants) { self.shot_export(export, tx) }
            }
            // Nothing leaves without its marks; Copy and Save try again.
            Err(e) => {
                shot.wants.clear();
                // `shown` may still have a mark undone since.
                (shot.shown, shot.drawn) = (shot.original.clone(), 0);
                shot.redraw();
                self.screen_text.note = Some(Err(format!("Couldn't mark up: {e}")));
            }
        }
    }

    /// The last mark goes, or the label being typed, blank or not.
    fn markup_undo(&mut self, tx: &mut Tx) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        if shot.typing.take().is_none() && !shot.marks.is_empty() { self.markup_edit(|marks| { marks.pop(); }, tx) }
    }

    /// Ctrl+Z or Cmd+Z while marking up, whatever has focus but the label's field.
    pub fn markup_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let undo = ev.key == Key::Command('z') && !ev.mods.shift && marking(self).is_some();
        if undo { self.markup_undo(tx) }
        undo
    }

    /// Starts a label at `at`.
    pub fn markup_type(&mut self, at: Point, tx: &mut Tx) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        (shot.tool, shot.typing) = (Tool::Text, Some(at));
        self.screen_text.label = Default::default();
        tx.focus("markup-text", false);
    }

    /// The typed label becomes a mark, unless it is blank.
    fn markup_label_done(&mut self, tx: &mut Tx) {
        let Some(at) = self.screen_text.shot.as_mut().and_then(|s| s.typing.take()) else { return };
        let label = self.screen_text.label.text.trim().replace(char::is_control, " ");
        if !label.is_empty() { self.markup_edit(|marks| marks.push(Mark::Text(at, label)), tx) }
    }

    fn markup_drag(&mut self, d: &mut Drag, tx: &mut Tx) {
        if d.phase == Phase::Down { self.markup_label_done(tx) }
        let Some(shot) = &mut self.screen_text.shot else { return };
        let at = in_shot([d.x, d.y], [d.w, d.h], shot.size());
        if d.phase == Phase::Down { shot.press = Some((at, None)) }
        let Some((from, mark)) = &mut shot.press else { return };
        // A click draws nothing.
        *mark = if d.dx.hypot(d.dy) < 4.0 { None } else { shot.tool.mark(*from, at) };
        if d.phase != Phase::Up { return shot.redraw() }
        let mark = shot.press.take().and_then(|p| p.1).filter(|_| !d.cancelled());
        if let Some(mark) = mark { self.markup_edit(|marks| marks.push(mark), tx) } else {
            shot.redraw();
            if shot.tool == Tool::Text && !d.cancelled() { self.markup_type(at, tx) }
        }
        if !(0.0..=d.w).contains(&d.x) || !(0.0..=d.h).contains(&d.y) { self.linger(tx) }
    }

    pub(super) fn screenshot_copy(&mut self, tx: &mut Tx) { self.markup_label_done(tx); self.shot_export(Export::Copy, tx) }

    pub(super) fn screenshot_save(&mut self, tx: &mut Tx) { self.markup_label_done(tx); self.shot_export(Export::Save, tx) }

    /// Copies or saves the shot with every mark on it: at once, or when they are in its pixels.
    fn shot_export(&mut self, export: Export, tx: &mut Tx) {
        let Some(shot) = &mut self.screen_text.shot else { return };
        if shot.flat != shot.edit {
            shot.wants.push(export);
            return self.markup_flatten(tx);
        }
        let image = shot.shown.png.clone();
        match export {
            Export::Copy => {
                tx.copy_rich(ClipboardContent::default().with_image(image));
                self.screen_text.note = Some(Ok("Screenshot copied".into()));
            }
            Export::Save => {
                let id = shot.id.clone();
                let options = FileDialogOptions { title: "Save screenshot".into(), file_name: Some("Screenshot.png".into()), ..Default::default() }.filter("PNG image", &["png"]);
                tx.save_file(options, move |s: &mut Island, picked: FileDialogResult, tx| match picked {
                    // With the marks made while the dialog was open; the shot it was opened for, if there is a newer one.
                    Ok(Some(path)) => if s.shot(&id).is_some() { s.shot_export(Export::SaveTo(path), tx) } else { s.shot_write(&path, &image) },
                    Ok(None) => {}
                    Err(e) => s.screen_text.note = Some(Err(format!("Couldn't save: {e}"))),
                });
            }
            Export::SaveTo(path) => self.shot_write(&path, &image),
        }
    }

    fn shot_write(&mut self, path: &std::path::Path, image: &ClipboardImage) {
        self.screen_text.note = Some(std::fs::write(path, image.png()).map(|()| "Screenshot saved".into()).map_err(|e| format!("Couldn't save: {e}")));
    }
}

/// The shot being marked up in the open tab, unless presenting hides it.
pub fn marking(s: &Island) -> Option<&Shot> { s.screen_text.shot.as_ref().filter(|shot| shot.marking && s.tab == Tab::ScreenText && !s.conceals(crate::config::Widget::Panel(Tab::ScreenText))) }

/// How big a `shot` draws in `room`, and the room left at each side.
fn fit(room: Point, (w, h): (u32, u32)) -> (f32, Point) {
    let k = (room[0] / w as f32).min(room[1] / h as f32);
    (k, [(room[0] - w as f32 * k) / 2.0, (room[1] - h as f32 * k) / 2.0])
}

/// The shot's pixel at `p` in the picture's panel. Beside the picture is its nearest edge, so a
/// thin shot can be boxed or blurred from edge to edge.
fn in_shot(p: Point, room: Point, size: (u32, u32)) -> Point {
    let (k, side) = fit(room, size);
    [((p[0] - side[0]) / k).clamp(0.0, size.0 as f32), ((p[1] - side[1]) / k).clamp(0.0, size.1 as f32)]
}

/// What the Large Island has around the picture: its edge, the tab's padding, and the tools below.
const CHROME: Point = [2.0 * LARGE_EDGE + 2.0 * 16.0, 2.0 * LARGE_EDGE + 2.0 * 14.0 + 12.0 + 34.0];

/// The Large Island's size while marking up, to fit the shot's shape; None otherwise.
pub fn size(s: &Island) -> Option<(f32, f32)> {
    let shot = marking(s)?;
    let (w, h) = super::size(Tab::ScreenText);
    let min = [w.max(520.0), h];
    let notch = (s.notch_inset() - LARGE_EDGE).max(0.0);
    let max = [760.0_f32.min(s.placement.max_w()).max(min[0]), (s.placement.max_h() - notch).max(min[1])];
    let (k, _) = fit([max[0] - CHROME[0], max[1] - CHROME[1]], shot.size());
    let side = |i: usize, pixels: u32| (pixels as f32 * k + CHROME[i]).ceil().clamp(min[i], max[i]);
    Some((side(0, shot.size().0), side(1, shot.size().1)))
}

pub fn view(s: &Island, shot: &Shot) -> El {
    let fg = s.cfg.text();
    let (w, h) = shot.size();
    let marks = match shot.marks.len() { 0 => String::new(), 1 => ", 1 mark".into(), n => format!(", {n} marks") };
    let mut stage = el().key("markup-stage").role("img").label(format!("Screenshot, {w} × {h}{marks}")).w_full().grow(1.0).min_h(0.0).fill(card(fg))
        .cursor(if shot.tool == Tool::Text { Cursor::Text } else { Cursor::Crosshair })
        // A swipe would change tab under the drag.
        .on_wheel(|s: &mut Island, e, tx| s.screen_text.held() || s.wheel(e, tx))
        .on_drag(Island::markup_drag);
    stage = shot.picture(stage);
    if let Some(at) = shot.typing { stage = stage.child(label_field(s, shot, at)) }
    if let Some(note) = &s.screen_text.note {
        let (Ok(m) | Err(m)) = note;
        let mut said = row().key("markup-note").pin(None, Some(8.0), Some(8.0), None).inert().h(26.0).px(10.0).gap(4.0).center_y().radius(s.cfg.radius(13.0)).fill(s.cfg.bg().alpha(1.0));
        if note.is_ok() { said = said.child(icon(&icons::CHECK, 12.0).color(fg).a11y_hidden()) }
        stage = stage.child(said.child(text(m).font(s.cfg.font(12.0, 600.0)).color(fg).max_w(400.0).truncate()));
    }
    let mut tools = row().key("markup-tools").w_full().gap(6.0).center_y();
    for (kind, key, name) in Tool::ALL {
        tools = tools.child(chip_button(s, key, name, fg, kind == shot.tool).role("button").label(name).checked(kind == shot.tool).on_press(move |s: &mut Island, tx: &mut Tx| s.markup_tool(kind, tx)));
    }
    let round = |key: &str, glyph, label: &str| tool(s, key, glyph, label).size(34.0, 34.0).radius(s.cfg.radius(17.0));
    let can_undo = !shot.marks.is_empty() || shot.typing.is_some();
    let tools = tools.child(el().grow(1.0))
        .child(round("markup-undo", &icons::UNDO, "Undo").disabled(!can_undo).focusable(can_undo).opacity(if can_undo { 1.0 } else { 0.4 }).on_press(Island::markup_undo))
        .child(round("screenshot-copy", &icons::COPY, "Copy screenshot").on_press(Island::screenshot_copy))
        .child(round("screenshot-save", &icons::DOWNLOAD, "Save screenshot").on_press(Island::screenshot_save))
        .child(button(s, "markup-done", "Done", true).on_press(Island::markup_done));
    col().key("markup").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0).child(stage).child(tools)
}

/// The label as it is typed: where and how it will be drawn, though never too small to read.
fn label_field(s: &Island, shot: &Shot, at: Point) -> El {
    let (w, h) = s.size();
    let room = [w - CHROME[0], h - (s.notch_inset() - LARGE_EDGE).max(0.0) - CHROME[1]];
    let (k, side) = fit(room, shot.size());
    let font = (markup::unit(shot.size().0, shot.size().1) * markup::TEXT * k).clamp(13.0, 32.0);
    let (tall, pad) = (font * markup::LINE, font * 0.5);
    let wide = (estimate_width(&s.screen_text.label.text, font) * 1.15 + 2.0 * pad + 4.0).max(font * 6.0).min(room[0]);
    let x = (side[0] + at[0] * k - pad).min(room[0] - wide).max(0.0);
    let y = (side[1] + at[1] * k - tall / 2.0).min(room[1] - tall).max(0.0);
    let [r, g, b] = markup::INK;
    let ink = rune::color::hex(&format!("#{r:02x}{g:02x}{b:02x}")).unwrap_or(Color::BLACK);
    row().key("markup-text-field").absolute(x, y).size(wide, tall).px(pad).center_y().radius(font * 0.35).fill(ink).cursor(Cursor::Text)
        .child(text_input(&s.screen_text.label, rune::TextStyle::new(font, 600.0).lh(tall)).key("markup-text").label("Label text").single_line().grow(1.0).min_w(0.0)
            .color(Color::WHITE).placeholder("Type a label", Color::WHITE.alpha(0.75))
            .on_edit(|s: &mut Island| &mut s.screen_text.label)
            .on_submit(Island::markup_label_done)
            .on_input_key(|s: &mut Island, ev: &KeyEvent, tx: &mut Tx| match ev.key {
                Key::Escape => { if let Some(shot) = &mut s.screen_text.shot { shot.typing = None } true }
                // The field undoes its own typing first.
                Key::Command('z') if s.screen_text.label.text.is_empty() => s.markup_key(ev, tx),
                _ => false,
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use crate::island::{CANVAS, Mode, view};
    use rune::Runtime;

    /// Screen Text open on a white `w` by `h` shot, being marked up with `tool`.
    fn open(w: u32, h: u32, tool: Tool) -> Runtime<Island> {
        let mut s = Island::new(Store::memory(Config { default_tab: Tab::ScreenText, standby: false, ..Config::default() }), Vec::new());
        s.mode = Mode::Large;
        s.tab = Tab::ScreenText;
        s.screen_text.shot = Some(shot(w, h));
        s.markup_start();
        s.markup_tool(tool, &mut Tx::default());
        let window = (s.placement.canvas_w, CANVAS.1);
        let mut rt = Runtime::new(s, view, window, rune::Env { system_dark: true, scale: 1.0 });
        rt.on_key = Some(Island::key);
        step(&mut rt, 90);
        rt
    }

    fn shot(w: u32, h: u32) -> Shot { Shot::new(ClipboardImage::from_rgba(w, h, &vec![255; (w * h * 4) as usize]).unwrap(), None) }

    #[test]
    fn a_failed_run_shows_the_marks_left_and_exports_nothing_stale() {
        let mut rt = open(40, 40, Tool::Box);
        rt.update(|s, tx| {
            s.markup_edit(|m| m.extend([Mark::Box([2.0, 2.0], [9.0, 9.0]), Mark::Blur([20.0, 20.0], [30.0, 30.0])]), tx);
            let shot = s.screen_text.shot.as_mut().unwrap();
            assert_eq!(shot.drawn, 2);
            // An undo whose run fails.
            shot.marks.pop();
            (shot.edit, shot.drawn) = (shot.edit + 1, 1);
            let (id, edit) = (shot.id.clone(), shot.edit);
            s.markup_flat(&id, edit, Err("no".into()), tx);
            let shot = s.screen_text.shot.as_ref().unwrap();
            assert!(shot.shown.png == shot.original.png && shot.drawn == 0 && shot.overlay.is_some(), "the box over the bare shot");
            assert_ne!(shot.flat, shot.edit, "Copy runs it again first");
        });
    }

    fn step(rt: &mut Runtime<Island>, frames: usize) {
        for _ in 0..frames {
            rt.update(|s, tx| { let now = tx.clock(); s.poll(now, tx); });
            rt.frame(1.0 / 60.0);
        }
    }

    /// Drags by `by` from the picture's middle, calling `midway` before letting go.
    fn drag(rt: &mut Runtime<Island>, by: (f32, f32), midway: impl FnOnce(&mut Runtime<Island>)) {
        let (x, y) = rt.find("markup-stage").unwrap();
        rt.pointer_move(x, y);
        step(rt, 2);
        rt.pointer_down(x, y);
        step(rt, 1);
        rt.pointer_move(x + by.0, y + by.1);
        step(rt, 2);
        midway(rt);
        rt.pointer_up(x + by.0, y + by.1);
        step(rt, 2);
    }

    fn click(rt: &mut Runtime<Island>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} isn't there"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        step(rt, 2);
    }

    fn marks(rt: &Runtime<Island>) -> &[Mark] { &rt.state.screen_text.shot.as_ref().unwrap().marks }

    fn press(rt: &mut Runtime<Island>, key: Key) {
        let mods = rune::Mods { cmd: matches!(key, Key::Command(_)), ..Default::default() };
        rt.key(KeyEvent { key, mods });
        step(rt, 2);
    }

    #[test]
    fn a_drag_past_the_edge_draws_to_it_and_keeps_the_island_open() {
        let mut rt = open(800, 400, Tool::Blur);
        drag(&mut rt, (900.0, 900.0), |rt| {
            // Some systems report the pointer gone during the drag, not after it.
            rt.update(|s, tx| s.hover(false, tx));
            step(rt, 600);
            assert_eq!(rt.state.mode, Mode::Large, "the Island stays while the mark is drawn");
            assert!(rt.state.screen_text.held());
        });
        let [Mark::Blur(a, b)] = marks(&rt) else { panic!("{:?}", marks(&rt)) };
        assert!((a[0] - 400.0).abs() < 2.0 && (a[1] - 200.0).abs() < 2.0 && *b == [800.0, 400.0], "{a:?} {b:?}");
        assert_eq!(rt.state.mode, Mode::Large);
        step(&mut rt, 400);
        assert_eq!(rt.state.mode, Mode::Still, "it closes when the pointer doesn't come back");
        assert_eq!(marks(&rt).len(), 1, "with its marks kept");
    }

    #[test]
    fn undo_takes_the_last_mark_and_the_bare_shot_comes_back() {
        let mut rt = open(800, 400, Tool::Arrow);
        let original = rt.state.screen_text.shot.as_ref().unwrap().original.png.clone();
        let out = |rt: &Runtime<Island>| rt.state.screen_text.shot.as_ref().unwrap().shown.png.clone();
        drag(&mut rt, (80.0, 40.0), |_| {});
        let one = out(&rt);
        assert_ne!(one, original);
        click(&mut rt, "markup-box");
        drag(&mut rt, (80.0, 40.0), |_| {});
        assert!(matches!(marks(&rt), [Mark::Arrow(..), Mark::Box(..)]));
        press(&mut rt, Key::Command('z'));
        assert_eq!(out(&rt), one);
        click(&mut rt, "markup-undo");
        assert!(marks(&rt).is_empty() && out(&rt) == original);
        // A click alone, or a drag Escape ended, draws nothing.
        drag(&mut rt, (1.0, 1.0), |_| {});
        drag(&mut rt, (80.0, 40.0), |rt| press(rt, Key::Escape));
        assert!(marks(&rt).is_empty() && !rt.state.screen_text.held());
    }

    #[test]
    fn a_label_is_typed_where_pressed() {
        let mut rt = open(800, 400, Tool::Text);
        let typed = |rt: &mut Runtime<Island>, t: &str| { drag(rt, (0.0, 0.0), |_| {}); press(rt, Key::Text(t.into())) };
        typed(&mut rt, "Here");
        press(&mut rt, Key::Enter);
        assert!(matches!(marks(&rt), [Mark::Text(_, t)] if t == "Here"), "{:?}", marks(&rt));
        assert!(rt.find("markup-text").is_none());
        // Escape drops a label; another tool, Copy or Done keep it; a blank one is no mark.
        typed(&mut rt, "no");
        press(&mut rt, Key::Escape);
        typed(&mut rt, " ");
        click(&mut rt, "markup-label");
        assert_eq!(marks(&rt).len(), 1);
        // Undo closes a label's field, empty or not, before it takes a mark.
        drag(&mut rt, (0.0, 0.0), |_| {});
        press(&mut rt, Key::Command('z'));
        assert!(rt.find("markup-text").is_none() && marks(&rt).len() == 1);
        typed(&mut rt, "kept");
        click(&mut rt, "markup-done");
        assert_eq!(marks(&rt).len(), 2);
        assert!(rt.find("markup-stage").is_none());
        step(&mut rt, 90);
        assert!(rt.state.mode == Mode::Large && rt.find("markup-start").is_some(), "the smaller tab stays open though the pointer is off it");
    }

    #[test]
    fn a_flattened_shot_an_edit_or_a_new_shot_overtook_is_dropped() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        let tx = &mut Tx::default();
        s.screen_text.shot = Some(shot(60, 40));
        let late = flatten(shot(60, 40).original.png.png(), &[Mark::Arrow([0.0, 0.0], [30.0, 30.0])]).unwrap();
        // As if the first mark's run were still going when the blur is made and Copy pressed.
        let shown = s.screen_text.shot.as_mut().unwrap();
        (shown.busy, shown.edit) = (true, 1);
        shown.marks.push(Mark::Arrow([0.0, 0.0], [30.0, 30.0]));
        let id = shown.id.clone();
        s.markup_edit(|m| m.push(Mark::Blur([0.0, 0.0], [60.0, 40.0])), tx);
        s.screenshot_copy(tx);
        assert!(s.screen_text.note.is_none(), "nothing is copied before the blur is in it");
        s.markup_flat(&id, 1, Ok(late.clone()), tx);
        let after = s.screen_text.shot.as_ref().unwrap();
        assert!(after.flat == 2 && after.shown.png != late.png);
        assert_eq!(s.screen_text.note, Some(Ok("Screenshot copied".into())), "then the blurred shot is");
        s.screen_text.shot = Some(shot(60, 40));
        s.markup_flat(&id, 2, Ok(late.clone()), tx);
        let new = s.screen_text.shot.as_ref().unwrap();
        assert!(new.shown.png == new.original.png && new.marks.is_empty());
    }

    #[test]
    fn a_failed_blur_exports_nothing() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        // A PNG's header with no picture after it.
        let broken = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 0, 9, 0, 0, 0, 9]].concat();
        s.screen_text.shot = ClipboardImage::from_png(broken).map(|i| Shot::new(i, None));
        s.markup_edit(|m| m.push(Mark::Blur([0.0, 0.0], [9.0, 9.0])), &mut Tx::default());
        s.screenshot_copy(&mut Tx::default());
        assert!(matches!(&s.screen_text.note, Some(Err(e)) if e.starts_with("Couldn't mark up")), "{:?}", s.screen_text.note);
        // Nor does the tab show what it covers once the tools are closed.
        (s.mode, s.tab) = (Mode::Large, Tab::ScreenText);
        let mut rt = Runtime::new(s, view, (1120.0, CANVAS.1), rune::Env { system_dark: true, scale: 1.0 });
        step(&mut rt, 2);
        assert!(rt.find("screen-text-shot").is_some() && rt.find("markup-marks").is_some());
    }

    #[test]
    fn the_island_fits_any_shot_and_its_tools() {
        for (w, h) in [(3840, 2160), (3840, 60), (60, 3840), (8, 8), (800, 600)] {
            let rt = open(w, h, Tool::Box);
            let [x, y, iw, ih] = rt.state.rect();
            assert!(x >= 0.0 && y >= 0.0 && iw <= 760.0 && y + ih < CANVAS.1 - 50.0, "{w}x{h}: {:?}", rt.state.rect());
            for key in ["markup-arrow", "markup-done"] {
                let (bx, by) = rt.find(key).unwrap();
                assert!(bx > x + 12.0 && bx < x + iw - 12.0 && by < y + ih, "{w}x{h}: {key}");
            }
        }
        // Beside a thin shot counts as its edge.
        assert_eq!(in_shot([350.0, 0.0], [700.0, 200.0], (3500, 100)), [1750.0, 0.0]);
        assert_eq!(in_shot([350.0, 200.0], [700.0, 200.0], (3500, 100)), [1750.0, 100.0]);
    }
}
