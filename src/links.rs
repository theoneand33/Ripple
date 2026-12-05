//! Links between notes and tasks: `[[Name]]` in a note or in a task's title names a note by its
//! title, or else a task by its title. Following one opens it; a name that matches neither
//! starts a note with that title. Typing `@` or `[[` in a note or a task shows the notes and
//! tasks to link to; picking one writes its `[[Name]]`.

use std::ops::Range;

use rune::{El, Key, KeyEvent, TextEdit, col, icon, row, text};

use crate::config::{Config, Item, Tab};
use crate::icons;
use crate::island::Island;
use crate::task::{Date, Task};

/// Each `[[Name]]` in `text`: the whole link's bytes, and the name trimmed. A name holds no
/// brackets or line breaks, and an empty one is no link.
pub fn find(text: &str) -> Vec<(Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("[[").map(|i| from + i) {
        let body = open + 2;
        let end = text[body..].find(['[', ']', '\n']).map(|i| body + i);
        match end {
            Some(end) if text[end..].starts_with("]]") && !text[body..end].trim().is_empty() => {
                out.push((open..end + 2, text[body..end].trim()));
                from = end + 2;
            }
            // `[[[Name]]` links from its last two brackets.
            _ => from = open + 1,
        }
    }
    out
}

/// `text` with each link shown as its name.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (r, name) in find(text) {
        out.push_str(&text[at..r.start]);
        out.push_str(name);
        at = r.end;
    }
    out + &text[at..]
}

/// What a link's name opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// A note, by key.
    Note(u64),
    /// A task, by key.
    Task(u64),
    /// Nothing yet: following it starts a note.
    New,
}

/// A note's title as a link names it: its first line, less a Markdown heading's `#`s and its links' brackets.
fn note_title(text: &str) -> String {
    plain(text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").trim_start_matches('#').trim())
}

/// A name as a link compares it: without case or a heading's leading `#`s, which a note's title drops.
fn bare(name: &str) -> String { name.trim().trim_start_matches('#').trim().to_lowercase() }

fn same_name(a: &str, b: &str) -> bool { bare(a) == bare(b) }

/// The note titled `name`, else the task, ignoring case.
pub fn target(cfg: &Config, name: &str, today: Date) -> Target {
    let same = |title: &str| same_name(title, name);
    if let Some(n) = cfg.notes.iter().find(|n| same(&note_title(&n.text))) { return Target::Note(n.key) }
    match cfg.tasks.iter().find(|t| same(&plain(&Task::parse(&t.text, today).title))) {
        Some(t) => Target::Task(t.key),
        None => Target::New,
    }
}

/// A link being typed before `caret`: the bytes from its `@` or `[[` to the caret, and the
/// name so far. `@` starts one at the start of a line or after a space, `[[` until its `]]`.
pub fn typing(text: &str, caret: usize) -> Option<(Range<usize>, &str)> {
    if caret > text.len() || !text.is_char_boundary(caret) { return None }
    let line = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line..caret];
    if let Some(i) = before.rfind("[[") && !before[i..].contains(']') { return Some((line + i..caret, &before[i + 2..])) }
    let i = before.rfind('@')?;
    let query = &before[i + 1..];
    let starts = before[..i].chars().next_back().is_none_or(char::is_whitespace);
    (starts && !query.contains(['[', ']'])).then_some((line + i..caret, query))
}

/// A name a link may finish with, and what it opens.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion { pub name: String, pub target: Target }

/// Up to five notes and tasks whose name holds `query`, those starting with it first; then, unless
/// one is named `query`, a new note by that name. `skip` is the note or task being written.
pub fn suggest(cfg: &Config, query: &str, today: Date, skip: Option<u64>) -> Vec<Suggestion> {
    let (query, q) = (query.trim(), bare(query));
    let notes = cfg.notes.iter().filter(|n| Some(n.key) != skip).map(|n| (note_title(&n.text), Target::Note(n.key)));
    let tasks = cfg.tasks.iter().filter(|t| Some(t.key) != skip).map(|t| (plain(&Task::parse(&t.text, today).title), Target::Task(t.key)));
    let mut found: Vec<Suggestion> = Vec::new();
    for (name, target) in notes.chain(tasks) {
        let lower = name.to_lowercase();
        // A name with brackets or nothing in it can't be written as a link; a second of a name opens the first.
        if name.is_empty() || name.contains(['[', ']']) || !lower.contains(&q) || found.iter().any(|f| f.name.to_lowercase() == lower) { continue }
        found.push(Suggestion { name, target });
    }
    found.sort_by_key(|f| !f.name.to_lowercase().starts_with(&q));
    found.truncate(5);
    if !q.is_empty() && !found.iter().any(|f| same_name(&f.name, query)) { found.push(Suggestion { name: query.to_string(), target: Target::New }) }
    found
}

/// A text field links are typed into: its text, what follows a pick's change to it, and the note
/// or task it writes, which isn't suggested.
#[derive(Clone, Copy)]
pub struct Field {
    pub read: fn(&Island) -> &TextEdit,
    pub write: fn(&mut Island) -> &mut TextEdit,
    pub edited: fn(&mut Island),
    pub skip: fn(&Island) -> Option<u64>,
}

/// What the picker shows: the link being typed (`at`) and the names to finish it with.
pub struct Menu { pub at: Range<usize>, pub items: Vec<Suggestion> }

/// The picker's highlighted row, and the link Escape closed it on: its start and the text before it,
/// so a link at the same place in another field still shows.
#[derive(Default)]
pub struct Picker { pub pick: usize, closed: Option<(usize, String)> }

impl Island {
    /// The picker for the link being typed in `f`, while it is focused and Escape hasn't closed it.
    pub fn link_menu(&self, f: Field) -> Option<Menu> {
        let ed = (f.read)(self);
        if !ed.focused || ed.anchor != ed.focus { return None }
        let (at, query) = typing(&ed.text, ed.focus)?;
        if self.picker.closed.as_ref().is_some_and(|(start, before)| *start == at.start && *before == ed.text[..at.start]) { return None }
        let items = suggest(&self.cfg, query, self.today, (f.skip)(self));
        // An `@` and words that name nothing are likely just text.
        if ed.text[at.clone()].starts_with('@') && query.contains(char::is_whitespace) && items.iter().all(|i| i.target == Target::New) { return None }
        (!items.is_empty()).then_some(Menu { at, items })
    }

    /// Writes `[[name]]` over the link being typed at `at`, and its `]]` if typed already.
    fn pick_link(&mut self, f: Field, at: Range<usize>, name: &str) {
        let ed = (f.write)(self);
        let end = if ed.text[at.end..].starts_with("]]") { at.end + 2 } else { at.end };
        ed.set_selection(at.start, end);
        ed.insert(&format!("[[{name}]]"));
        ed.focused = true;
        self.picker = Picker::default();
        (f.edited)(self);
    }

    /// Opens what `name` links to: its note in Notes, its task for editing in Tasks, or a new note titled `name`.
    pub fn follow_link(&mut self, name: &str) {
        match target(&self.cfg, name, self.today) {
            Target::Note(key) => {
                self.set_tab(Tab::Notes);
                if let Some(i) = self.cfg.notes.iter().position(|n| n.key == key) { self.open_note(i) }
            }
            Target::Task(key) => {
                self.set_tab(Tab::Tasks);
                // A new task half typed in the field stays: the task shows in the list. An edit
                // of another task gives way, as it does whenever the tab opens.
                if self.tasks.draft.editing.is_some() || self.tasks.field.text.trim().is_empty() { crate::tabs::start_edit(self, key) }
            }
            Target::New => {
                self.save(|c| c.notes.insert(0, Item::new(format!("{name}\n"))));
                self.set_tab(Tab::Notes);
                self.open_note(0);
                self.notes.editor.set_caret(self.notes.editor.text.len());
                self.notes.editor.focused = true;
            }
        }
    }
}

/// Up, Down, Enter, Tab and Escape while the picker shows. True if it took the key.
pub fn key(s: &mut Island, f: Field, ev: &KeyEvent) -> bool {
    // No link being typed: a closed picker opens again for the next one, even at the same place.
    let ed = (f.read)(s);
    if typing(&ed.text, ed.focus).is_none() { s.picker = Picker::default() }
    let Some(menu) = s.link_menu(f) else { return false };
    let last = menu.items.len() - 1;
    match ev.key {
        Key::Down => s.picker.pick = (s.picker.pick + 1).min(last),
        Key::Up => s.picker.pick = s.picker.pick.min(last).saturating_sub(1),
        Key::Enter | Key::Tab => { let name = menu.items[s.picker.pick.min(last)].name.clone(); s.pick_link(f, menu.at, &name) }
        Key::Escape => s.picker.closed = Some((menu.at.start, (f.read)(s).text[..menu.at.start].to_string())),
        // Typing changes the names: the first is highlighted again.
        _ => { s.picker.pick = 0; return false }
    }
    true
}

/// The picker: a row for each name, the highlighted one filled; a press picks it.
pub fn menu_view(s: &Island, f: Field, menu: Menu) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let pick = s.picker.pick.min(menu.items.len() - 1);
    let mut list = col().key("link-menu").role("listbox").label("Link to").w_full().px(4.0).py(4.0).gap(2.0)
        .radius(s.cfg.radius(14.0)).fill(fg.alpha(0.08 * fg.a)).border(1.0, fg.alpha(0.1 * fg.a));
    for (i, item) in menu.items.into_iter().enumerate() {
        let (glyph, kind) = match item.target { Target::Note(_) => (&icons::STICKY_NOTE, "Note"), Target::Task(_) => (&icons::CHECK, "Task"), Target::New => (&icons::PLUS, "New note") };
        let at = menu.at.clone();
        let name = item.name.clone();
        list = list.child(
            row().key(format!("link-option-{i}")).role("option").label(format!("{kind}: {}", item.name)).checked(i == pick)
                .w_full().h(28.0).px(8.0).gap(8.0).center_y().radius(s.cfg.radius(10.0))
                .fill(if i == pick { fg.alpha(0.12 * fg.a) } else { rune::Color::TRANSPARENT }).hover(fg.alpha(0.08 * fg.a))
                .on_press(move |s: &mut Island| s.pick_link(f, at.clone(), &name))
                .child(icon(glyph, 13.0).color(crate::tabs::accent::blue()).a11y_hidden())
                .child(text(item.name).font(s.cfg.font(13.0, 600.0)).color(fg).shrink().min_w(0.0).truncate().a11y_hidden())
                .child(text(kind).font(s.cfg.font(12.0, 400.0)).color(muted).a11y_hidden()),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::{Field, Suggestion, Target, find, plain, suggest, target, typing};
    use crate::config::{Config, Item, Store, Tab};
    use crate::island::Island;

    #[test]
    fn links_are_names_in_double_brackets() {
        let names = |t| find(t).into_iter().map(|(_, n)| n).collect::<Vec<_>>();
        assert_eq!(names("See [[Plan]] and [[ Ship v1 ]]."), ["Plan", "Ship v1"]);
        assert_eq!(names("[[]] [[ ]] [[a\nb]] [[open [x] ]] [[unclosed"), Vec::<&str>::new());
        assert_eq!(names("[[[Plan]]]"), ["Plan"]);
        assert_eq!(find("ü [[Plan]]")[0].0, 3..11);
        assert_eq!(plain("Read [[Spec]] by [[Bob]]"), "Read Spec by Bob");
    }

    #[test]
    fn a_name_opens_its_note_else_its_task_else_a_new_note() {
        let cfg = Config {
            notes: ["# Release plan\nShip it", "Groceries", "See [[Spec]]"].map(Item::new).into(),
            tasks: ["!! Review [[Release plan]] due:2026-01-02", "groceries run"].map(Item::new).into(),
            ..Config::default()
        };
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        let (plan, groceries, review) = (s.cfg.notes[0].key, s.cfg.notes[1].key, s.cfg.tasks[0].key);
        assert_eq!(target(&s.cfg, "release PLAN", s.today), Target::Note(plan));
        assert_eq!(target(&s.cfg, "Groceries", s.today), Target::Note(groceries), "a note before a task");
        assert_eq!(target(&s.cfg, "Review Release plan", s.today), Target::Task(review));
        assert_eq!(target(&s.cfg, "Nowhere", s.today), Target::New);
        assert_eq!(target(&s.cfg, "#Release plan", s.today), Target::Note(plan), "a name written as a heading finds its note");
        assert!(suggest(&s.cfg, "# release plan", s.today, None).iter().all(|f| f.target != Target::New));
        assert_eq!(target(&s.cfg, "see spec", s.today), Target::Note(s.cfg.notes[2].key), "a title's links count as their names");

        s.follow_link("Release plan");
        assert_eq!((s.tab, s.notes.index), (Tab::Notes, 0));
        s.follow_link("Review Release plan");
        assert_eq!((s.tab, s.tasks.draft.editing, s.tasks.field.text.as_str()), (Tab::Tasks, Some(review), "Review [[Release plan]]"));
        s.tasks.draft.editing = Some(s.cfg.tasks[1].key);
        s.tasks.field.replace_text("groceries run, edited");
        s.follow_link("Review Release plan");
        assert_eq!(s.tasks.draft.editing, Some(review), "an edit of another task gives way");
        s.tasks.draft = Default::default();
        s.tasks.field.replace_text("half typed");
        s.follow_link("Review Release plan");
        assert_eq!((s.tab, s.tasks.field.text.as_str()), (Tab::Tasks, "half typed"), "a draft isn't thrown away");
        s.follow_link("Trip ideas");
        assert_eq!((s.tab, s.notes.index, s.store.get().notes[0].text.as_str()), (Tab::Notes, 0, "Trip ideas\n"));
        s.follow_link("Trip ideas");
        assert_eq!(s.cfg.notes.len(), 4, "the new note is found the next time");
    }

    #[test]
    fn a_link_is_typed_after_an_at_or_double_brackets() {
        let q = |t: &str| typing(t, t.len()).map(|(r, q)| (r, q.to_string()));
        assert_eq!(q("See @rel"), Some((4..8, "rel".into())));
        assert_eq!(q("@"), Some((0..1, String::new())));
        assert_eq!(q("x\nRead [[Rel pl"), Some((7..15, "Rel pl".into())));
        assert_eq!(q("mail me@x.com"), None, "an @ inside a word");
        assert_eq!(q("[[Plan]] done"), None);
        assert_eq!(q("@rel\nnext"), None, "only on the caret's line");
        assert_eq!(typing("[[Pl]]", 4), Some((0..4, "Pl")));
    }

    #[test]
    fn suggestions_hold_the_query_starts_first_and_offer_a_new_note() {
        let cfg = Config {
            notes: ["# Release plan", "Plans", "Groceries"].map(Item::new).into(),
            tasks: ["Review [[Release plan]] due:2026-01-02", "plans"].map(Item::new).into(),
            ..Config::default()
        };
        let names = |q, skip| suggest(&cfg, q, (2026, 1, 1), skip).into_iter().map(|s| s.name).collect::<Vec<_>>();
        assert_eq!(names("plan", None), ["Plans", "Release plan", "Review Release plan", "plan"]);
        assert_eq!(names("Plans", None), ["Plans"], "a name typed in full needs no new note");
        assert_eq!(names("plan", Some(cfg.notes[1].key)), ["plans", "Release plan", "Review Release plan", "plan"], "the note being written isn't offered");
        assert_eq!(suggest(&cfg, "trip", (2026, 1, 1), None), [Suggestion { name: "trip".into(), target: Target::New }]);
        assert_eq!(suggest(&cfg, "", (2026, 1, 1), None).len(), 4, "every name once, and no new note");
    }

    #[test]
    fn keys_pick_from_the_menu_and_escape_closes_it() {
        use rune::{Key, KeyEvent};
        const F: Field = Field { read: |s| &s.tasks.field, write: |s| &mut s.tasks.field, edited: |_| {}, skip: |_| None };
        let press = |s: &mut Island, key| super::key(s, F, &KeyEvent { key, mods: Default::default() });
        let mut s = Island::new(Store::memory(Config { notes: ["Release plan", "Retro"].map(Item::new).into(), ..Config::default() }), Vec::new());
        s.tasks.field.replace_text("Read @re");
        s.tasks.field.focused = true;
        assert_eq!(s.link_menu(F).map(|m| m.items.len()), Some(3));
        assert!(press(&mut s, Key::Down));
        assert!(press(&mut s, Key::Enter));
        assert_eq!(s.tasks.field.text, "Read [[Retro]]");
        assert!(s.link_menu(F).is_none());
        assert!(!press(&mut s, Key::Enter), "no menu, so Enter is the field's");
        s.tasks.field.replace_text("Read [[re]]");
        s.tasks.field.set_caret(9);
        assert!(press(&mut s, Key::Enter));
        assert_eq!(s.tasks.field.text, "Read [[Release plan]]", "the typed brackets are replaced, not doubled");
        s.tasks.field.replace_text("say @hi there");
        assert!(s.link_menu(F).is_none(), "words after an @ that name nothing are text");
        s.tasks.field.replace_text("@re");
        assert!(press(&mut s, Key::Escape) && s.link_menu(F).is_none());
        s.notes.editor.replace_text("@re");
        s.notes.editor.focused = true;
        const N: Field = Field { read: |s| &s.notes.editor, write: |s| &mut s.notes.editor, edited: |_| {}, skip: |_| None };
        assert!(s.link_menu(N).is_none(), "same text before the link, so still closed");
        s.tasks.field.replace_text("");
        assert!(!press(&mut s, Key::Text("@".into())), "no link typed, so the closed state goes");
        s.tasks.field.replace_text("@re");
        assert!(s.link_menu(F).is_some(), "a link typed again shows the picker");
    }
}
