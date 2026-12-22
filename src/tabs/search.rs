//! Search, Spotlight-style: one field, for sums, Ripple tools and settings, apps, files and the web.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rune::{El, Key, KeyEvent, Tx, col, icon, row, text, text_input};

use super::{Scrolls, tab_arrows};
use crate::config::{QuickApp, Tab};
use crate::settings::{self, Destination};
use crate::icons;
use crate::island::{Island, Mode};
use crate::system;

/// Most rows each kind shows.
const PER_KIND: usize = 3;

#[derive(Default)]
pub struct Finder {
    pub field: rune::TextEdit,
    /// Installed apps, found once.
    pub apps: Option<Vec<QuickApp>>,
    /// The OS index's answer for `query`.
    pub files: Vec<PathBuf>,
    /// The highlighted result.
    pub pick: usize,
    /// The query last sent to the index, and a count of queries sent so a stale one can tell.
    query: String,
    sent: Arc<AtomicU64>,
    finding_apps: bool,
    /// Build the Settings pages once per search session, never on each keystroke.
    pub settings: std::cell::OnceCell<Vec<Destination>>,
}

pub enum Hit<'a> {
    /// The Calculator's answer to the query, as `= 42`.
    Answer(String),
    Tool(Tab),
    Setting(&'a Destination),
    App(&'a QuickApp),
    File(&'a Path),
    Web,
}

impl Island {
    /// Finds the installed apps and loads exchange rates, off the UI thread.
    pub fn search_load(&mut self) {
        self.finder.settings.take();
        // A currency sum's answer needs the Calculator's rates.
        self.rates_load();
        self.apps_load();
    }

    /// Finds the installed apps once, off the UI thread.
    pub fn apps_load(&mut self) {
        let Some(me) = self.me.clone() else { return };
        if self.finder.apps.is_some() || self.finder.finding_apps { return }
        self.finder.finding_apps = true;
        std::thread::spawn(move || {
            let apps = system::discover_apps();
            me.update(move |s, _| { s.finder.apps = Some(apps); s.finder.finding_apps = false });
        });
    }

    /// Asks the OS's file index about the query once typing pauses, off the UI thread.
    pub fn search_poll(&mut self) {
        let Some(me) = self.me.clone() else { return };
        let q = self.finder.field.text.trim().to_string();
        if q == self.finder.query { return }
        self.finder.query = q.clone();
        let id = self.finder.sent.fetch_add(1, Ordering::SeqCst) + 1;
        // The last query's files would be wrong for this one, and Enter could open them.
        self.finder.files.clear();
        if q.is_empty() { return }
        let sent = self.finder.sent.clone();
        std::thread::spawn(move || {
            // Each key would otherwise start an index query; only the last one in a burst runs.
            std::thread::sleep(std::time::Duration::from_millis(150));
            if sent.load(Ordering::SeqCst) != id { return }
            let files = rank_files(system::find_files(&q, 100), &q);
            me.update(move |s, _| if s.finder.query == q { s.finder.files = files });
        });
    }

    fn search_hits(&self) -> Vec<Hit<'_>> {
        let q = self.finder.field.text.trim().to_lowercase();
        if q.is_empty() { return Vec::new() }
        let apps = self.finder.apps.iter().flatten().map(|a| (a.name.to_lowercase(), a));
        let mut hits: Vec<Hit> = sum_answer(self.finder.field.text.trim(), self.rates.get()).map(Hit::Answer).into_iter().collect();
        let tools = self.visible_tabs().into_iter().filter(|t| *t != Tab::Search).map(|t| (t.name().to_lowercase(), t));
        hits.extend(ranked(tools, &q).map(Hit::Tool));
        let settings = self.finder.settings.get_or_init(|| settings::destinations(self.store.clone(), self.me.clone(), &self.screens));
        let mut matching: Vec<_> = settings.iter().filter(|d| settings::matches(&q, &d.label)).collect();
        matching.sort_by_key(|d| {
            let name = d.label.to_lowercase();
            (name != q, !name.starts_with(&q))
        });
        hits.extend(matching.into_iter().take(PER_KIND).map(Hit::Setting));
        hits.extend(ranked(apps, &q).map(Hit::App));
        if !self.cfg.presenting { hits.extend(self.finder.files.iter().map(|p| Hit::File(p))) }
        hits.push(Hit::Web);
        hits
    }

    fn search_open(&mut self, tx: &mut Tx) {
        let hits = self.search_hits();
        let Some(hit) = hits.get(self.finder.pick.min(hits.len().saturating_sub(1))) else { return };
        let mut tool = None;
        match hit {
            Hit::Tool(tab) => tool = Some(*tab),
            Hit::Setting(destination) => {
                let d = (*destination).clone();
                if let Some(app) = &self.settings_app { app.update(move |s, _| d.open(s)) }
                if let Some(window) = &self.settings { window.open() }
            }
            Hit::Answer(a) => tx.copy(a.clone()),
            Hit::App(app) => { let launch = app.launch.clone(); std::thread::spawn(move || system::launch_app(&launch)); }
            Hit::File(path) => system::open_external(&crate::url::file_url(path)),
            Hit::Web => system::open_external(&self.web_url()),
        }
        self.finder.field.clear();
        (self.finder.pick, self.finder.query) = (0, String::new());
        self.finder.files.clear();
        tx.blur();
        if let Some(tab) = tool { self.open_by_hand(tab) } else { self.set_mode(Mode::Still) }
    }

    /// A URL as typed, or a search for the text.
    fn web_url(&self) -> String {
        let query = self.finder.field.text.trim();
        let lower = query.to_ascii_lowercase();
        if !query.contains('.') || query.contains(' ') { format!("{}{}", self.cfg.search_engine().1, crate::url::percent_encode(query)) }
        else if lower.starts_with("http://") || lower.starts_with("https://") { query.to_string() }
        else { format!("https://{query}") }
    }
}

/// The Calculator's answer to a sum or conversion; None for a lone number, date or phone number.
fn sum_answer(q: &str, rates: Option<&std::collections::HashMap<String, f64>>) -> Option<String> {
    if q.parse::<f64>().is_ok() { return None }
    // Dates and phone numbers (`2026-11-25`, `555-1234`) are searches, not subtractions; `10 - 20` still sums.
    if q.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.') { return None }
    crate::calc::answer(q, rates)
}

/// Names that start with the query first, then names that contain it, at most `PER_KIND`.
fn ranked<'a, T: 'a>(items: impl Iterator<Item = (String, T)> + Clone + 'a, q: &'a str) -> impl Iterator<Item = T> + 'a {
    let starts = items.clone().filter(move |(n, _)| n.starts_with(q));
    let contains = items.filter(move |(n, _)| !n.starts_with(q) && n.contains(q));
    starts.chain(contains).map(|(_, t)| t).take(PER_KIND)
}

/// The index's hits with the best name matches first, as `ranked` orders apps; content-only
/// matches last. At most `PER_KIND`.
fn rank_files(mut files: Vec<PathBuf>, q: &str) -> Vec<PathBuf> {
    let q = q.to_lowercase();
    // Programs and bundles: `open_external` refuses them, so Enter on one would do nothing.
    files.retain(|p| system::openable(&crate::url::file_url(p)));
    files.sort_by_key(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        if name.starts_with(&q) { 0 } else if name.contains(&q) { 1 } else { 2 }
    });
    files.truncate(PER_KIND);
    files
}

fn keys(s: &mut Island, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let last = s.search_hits().len().saturating_sub(1);
    match ev.key {
        Key::Down => { s.finder.pick = (s.finder.pick + 1).min(last); true }
        Key::Up => { s.finder.pick = s.finder.pick.min(last).saturating_sub(1); true }
        _ => tab_arrows(s, ev, tx),
    }
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let input = text_input(&s.finder.field, s.cfg.font(16.0, 400.0).lh(22.0)).key("browser-searchbar").label("Search").single_line().grow(1.0).min_w(0.0)
        .color(fg).placeholder("Search tools, settings, apps, files or the web", fg.alpha(0.5 * fg.a))
        // Any edit can change the results, so the first one is highlighted again.
        .on_edit(|s: &mut Island| { s.finder.pick = 0; &mut s.finder.field })
        .on_submit(Island::search_open)
        .on_input_key(keys);
    let bar = row().key("searchbar").w_full().h(46.0).px(16.0).gap(10.0).center_y()
        .radius(s.cfg.radius(23.0))
        .fill(fg.alpha(0.06 * fg.a)).border(1.0, fg.alpha(0.1 * fg.a))
        .child(icon(&icons::SEARCH, 16.0).color(fg.alpha(0.5 * fg.a)).a11y_hidden())
        .child(input);

    let hits = s.search_hits();
    let pick = s.finder.pick.min(hits.len().saturating_sub(1));
    let mut list = col().key("search-results").w_full().gap(2.0);
    for (i, hit) in hits.iter().enumerate() {
        let (glyph, name, detail) = match hit {
            Hit::Answer(a) => (&icons::CALCULATOR, format!("= {a}"), "Copy answer".to_string()),
            Hit::Tool(tab) => (super::icon_of(*tab), tab.name().to_string(), "Ripple tool".to_string()),
            Hit::Setting(d) => (&icons::SETTINGS, d.label.clone(), d.detail()),
            Hit::App(app) => (&icons::MONITOR, app.name.clone(), "App".to_string()),
            Hit::File(path) => (&icons::FILE, path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
            Hit::Web => (&icons::GLOBE, s.finder.field.text.trim().to_string(), format!("Search {}", s.cfg.search_engine().0)),
        };
        list = list.child(
            row().key(format!("search-hit-{i}")).role("button").label(name.clone()).focusable(true)
                .w_full().h(34.0).px(12.0).gap(10.0).center_y().radius(s.cfg.radius(10.0))
                .fill(fg.alpha(if i == pick { 0.12 } else { 0.0 } * fg.a)).hover(fg.alpha(0.08 * fg.a))
                .child(icon(glyph, 15.0).color(fg.alpha(0.7 * fg.a)).a11y_hidden())
                .child(text(name).font(s.cfg.font(14.0, 600.0)).color(fg).single_line().truncate().max_w(220.0).a11y_hidden())
                .child(text(detail).font(s.cfg.font(12.0, 400.0)).color(fg.alpha(0.5 * fg.a)).single_line().truncate().grow(1.0).min_w(0.0).a11y_hidden())
                .on_press(move |s: &mut Island, tx: &mut Tx| { s.finder.pick = i; s.search_open(tx) }),
        );
    }
    col().key("search").w_full().h_full().px(14.0).py(14.0).gap(8.0)
        .child(bar)
        .child(col().key("search-scroll").w_full().grow(1.0).min_h(0.0).scrolls().child(list))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::{Config, Store};
    use crate::settings::{Page, Settings};

    fn searching(query: &str) -> Island {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        s.mode = Mode::Large;
        s.tab = Tab::Search;
        s.finder.field.replace_text(query);
        s
    }

    #[test]
    fn opening_a_tool_keeps_large_open_and_clears_search() {
        let mut s = searching("  NoTeS ");
        s.finder.apps = Some(vec![QuickApp { name: "Notes".into(), launch: "notes".into() }]);
        assert!(matches!(s.search_hits().as_slice(), [Hit::Tool(Tab::Notes), Hit::Setting(_), .., Hit::App(_), Hit::Web]));
        s.search_open(&mut Tx::default());
        assert_eq!((s.mode, s.tab), (Mode::Large, Tab::Notes));
        assert!(s.search_hits().is_empty());
        s.cfg.hidden_tabs.push(Tab::Notes);
        s.finder.field.replace_text("notes");
        assert!(!s.search_hits().iter().any(|h| matches!(h, Hit::Tool(Tab::Notes))));
    }

    #[test]
    fn choosing_settings_below_a_tool_returns_to_rest_and_clears_search() {
        let mut s = searching("notes");
        let mut app = rune::App::new(crate::island_spec());
        let prefs = Settings::new(s.store.clone(), None, &[]);
        let (settings, window) = app.window(rune::WindowSpec::new("settings", crate::settings_spec()).state(prefs));
        s.settings_app = Some(settings);
        s.settings = Some(window);
        s.finder.pick = 1;
        s.search_open(&mut Tx::default());
        assert_eq!((s.mode, s.tab), (s.rest(), Tab::Search));
        assert!(s.search_hits().is_empty());
        assert_eq!(s.finder.pick, 0);
    }

    #[test]
    fn an_overlay_can_find_its_panel_and_space_controls() {
        let mut s = searching("overlap panels");
        let mut host = rune::App::new(rune::AppSpec::new("host", (1.0, 1.0), || (), |_, _| rune::el())).windowless();
        let spec = rune::OverlaySpec::new("island", (1.0, 1.0), crate::island::view);
        let overlay = host.overlay(spec, Island::new(s.store.clone(), Vec::new()));
        s.me = Some(crate::island::Host::Overlay(overlay, host.handle(), Arc::default()));
        for label in ["Overlap panels", "Keep maximized windows below the Island"] {
            s.finder.field.replace_text(label);
            assert!(matches!(s.search_hits().first(), Some(Hit::Setting(d)) if d.label == label));
        }
    }

    #[test]
    fn settings_results_reach_the_control_or_clear_an_old_filter_for_a_page() {
        let mut s = searching("alerts battery");
        let mut prefs = Settings::new(s.store.clone(), None, &[]);
        for (query, page, filter) in [
            ("alerts battery", Page::Features, "Low battery alerts"),
            ("settings weather", Page::Tab(Tab::Weather), ""),
            ("appearance", Page::Appearance, ""),
        ] {
            s.finder.field.replace_text(query);
            let hits = s.search_hits();
            let Hit::Setting(d) = hits[0] else { panic!("missing {query}") };
            d.open(&mut prefs);
            assert_eq!((prefs.page, prefs.query.text.as_str()), (page, filter));
        }
        s.finder.field.replace_text("nextcloud server");
        assert_eq!(s.search_hits().iter().filter(|h| matches!(h, Hit::Setting(_))).count(), 1);
    }

    #[test]
    fn sums_get_an_answer_but_words_and_lone_numbers_do_not() {
        assert_eq!(sum_answer("2+3*4", None).as_deref(), Some("14"));
        assert_eq!(sum_answer("1 km to m", None).as_deref(), Some("1000 m"));
        assert_eq!(sum_answer("42", None), None);
        assert_eq!(sum_answer("2026-11-25", None), None);
        assert_eq!(sum_answer("10 - 20", None).as_deref(), Some("-10"));
        assert_eq!(sum_answer("notes", None), None);
    }

    #[test]
    fn prefix_matches_come_first_and_each_kind_is_capped() {
        let names = ["notepad", "gnome-notes", "notes", "anote", "notion"].map(|n| (n.to_string(), n));
        let got: Vec<_> = ranked(names.into_iter(), "no").collect();
        assert_eq!(got, ["notepad", "notes", "notion"]);
    }

    #[test]
    fn file_hits_put_name_matches_before_content_matches() {
        let files = ["/a/report.txt", "/a/my-notes.md", "/a/notes.sh", "/a/notes.md", "/a/x/todo"].map(PathBuf::from).to_vec();
        assert_eq!(rank_files(files, "Notes"), ["/a/notes.md", "/a/my-notes.md", "/a/report.txt"].map(PathBuf::from));
    }
}
