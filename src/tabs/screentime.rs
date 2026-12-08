//! Screen Time: how long each app was in front, today or over the past 7 days. Off until turned
//! on here. `screentime` does the counting.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use rune::{El, col, el, icon, row, text};

use super::{Scrolls, accent, button, chip_button, empty, pill};
use crate::config::{QuickApp, Tab, plain};
use crate::icons;
use crate::island::Island;
use crate::screentime::{DAYS_KEPT, IDLE, Log, Reading};

#[derive(Default)]
pub struct ScreenTime {
    pub log: Log,
    /// The past 7 days show, not today.
    pub week: bool,
    /// Clear, pressed once: the next press does it.
    pub armed: bool,
    /// Each program's name among the installed apps, looked up once they are found.
    names: RefCell<HashMap<String, Option<String>>>,
}

impl ScreenTime {
    pub fn new(dir: Option<&std::path::Path>) -> ScreenTime { ScreenTime { log: Log::open(dir), ..ScreenTime::default() } }

    /// The app's name as the user knows it.
    fn name(&self, program: &str, installed: Option<&[QuickApp]>) -> String {
        if program.is_empty() { return "Unknown app".into() }
        let found = installed.and_then(|apps| self.names.borrow_mut().entry(program.into()).or_insert_with(|| {
            let window = [program.to_string()];
            apps.iter().find(|a| a.owns(&window)).map(|a| a.name.clone())
        }).clone());
        found.unwrap_or_else(|| {
            // org.gnome.Nautilus goes by its last part.
            let last = if program.matches('.').count() > 1 && !program.contains(' ') { program.rsplit('.').next().unwrap_or(program) } else { program };
            let mut chars = last.chars();
            chars.next().map_or_else(|| program.into(), |c| c.to_uppercase().chain(chars).collect())
        })
    }

    /// Each app and its time over `days`, the longest first; spellings of one name are one app.
    fn apps(&self, days: std::ops::RangeInclusive<i64>, installed: Option<&[QuickApp]>) -> Vec<(String, Duration)> {
        let mut apps: BTreeMap<String, (String, Duration)> = BTreeMap::new();
        for (program, time) in self.log.programs(days) {
            let name = self.name(program, installed);
            apps.entry(plain(&name)).or_insert((name, Duration::ZERO)).1 += time;
        }
        let mut apps: Vec<_> = apps.into_values().collect();
        apps.sort_by(|a, b| b.1.cmp(&a.1));
        apps
    }
}

impl Island {
    /// Finds the installed apps' names, as the tab (or its Overview tile) appears.
    pub fn screen_time_load(&mut self) {
        self.screen_time.armed = false;
        if self.cfg.screen_time { self.apps_load() }
    }

    /// Takes a reading of the app in front; true when the tab shows something new.
    pub fn screen_time_reading(&mut self, r: Reading) -> bool {
        // One read before it was turned off may come in after.
        self.cfg.screen_time && self.screen_time.log.read(r) && super::shows(self, Tab::ScreenTime)
    }

    /// Turns counting on or off. Off keeps what was counted.
    fn screen_time_switch(&mut self, on: bool) {
        self.save(|c| c.screen_time = on);
        if on { self.watch_front() } else { self.screen_time.log.finish() }
        self.screen_time_load();
    }

    fn screen_time_clear(&mut self) {
        if std::mem::replace(&mut self.screen_time.armed, true) { self.screen_time.armed = false; self.screen_time.log.clear() }
    }
}

/// "<1m", "24m", "3h 5m".
fn length(t: Duration) -> String {
    match t.as_secs() / 60 {
        0 => "<1m".into(),
        m @ 1..60 => format!("{m}m"),
        m => format!("{}h {}m", m / 60, m % 60),
    }
}

fn clear_button(s: &Island) -> El {
    let b = if s.screen_time.armed { chip_button(s, "screen-time-clear", "Confirm", accent::red(), true).role("button").label("Confirm clearing screen time") }
        else { pill(s, "screen-time-clear", "Clear").label("Clear screen time") };
    b.on_press(Island::screen_time_clear)
}

/// What it would record and where, and the button that starts it.
fn off(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.6 * fg.a);
    let line = |t: String| text(t).font(s.cfg.font(13.0, 400.0).lh(19.0)).color(muted).wrap().w_full();
    let mut root = col().key("screen-time").w_full().h_full().px(24.0).pt(20.0).pb(16.0).gap(10.0)
        .child(row().gap(8.0).center_y()
            .child(icon(&icons::HOURGLASS, 18.0).color(accent::indigo()).a11y_hidden())
            .child(text("Screen Time is off").font(s.cfg.font(16.0, 700.0)).color(fg)))
        .child(line(format!("Turn it on to see how long you use each app. Ripple then records the app in front and for how long, never window titles, files or sites. Time when the computer is locked, or has no input for {} minutes, isn't counted.", IDLE.as_secs() / 60)))
        .child(line(format!("The last {DAYS_KEPT} days are kept, only on this computer: not in exported settings, and never synced.")));
    let mut actions = row().key("screen-time-actions").w_full().gap(10.0).center_y()
        .child(button(s, "screen-time-on", "Turn on", true).on_press(|s: &mut Island| s.screen_time_switch(true)));
    if !s.screen_time.log.is_empty() {
        actions = actions.child(el().grow(1.0)).child(text("Earlier times are still kept").font(s.cfg.font(12.0, 400.0)).color(muted)).child(clear_button(s));
    }
    root = root.child(el().grow(1.0)).child(actions);
    root
}

pub fn view(s: &Island) -> El {
    if !s.cfg.screen_time { return off(s) }
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let st = &s.screen_time;
    let today = crate::date::days_from_civil(s.today.0, s.today.1, s.today.2);
    let apps = st.apps(if st.week { today - 6 } else { today }..=today, s.finder.apps.as_deref());
    let total: Duration = apps.iter().map(|a| a.1).sum();
    let span = |key: &str, label: &str, week: bool| chip_button(s, key, label, accent::indigo(), st.week == week).role("button").label(label).checked(st.week == week)
        .on_press(move |s: &mut Island| (s.screen_time.week, s.screen_time.armed) = (week, false));
    let mut tools = row().key("screen-time-tools").w_full().gap(6.0).center_y()
        .child(text(if total.is_zero() { "0m".into() } else { length(total) }).key("screen-time-total").font(s.cfg.font(24.0, 700.0).features("'tnum' 1")).color(fg).single_line())
        .child(el().grow(1.0))
        .child(span("screen-time-today", "Today", false))
        .child(span("screen-time-week", "7 days", true));
    if !st.log.is_empty() { tools = tools.child(clear_button(s)) }
    tools = tools.child(pill(s, "screen-time-off", "Turn off").label("Turn off Screen Time, keeping its times").on_press(|s: &mut Island| s.screen_time_switch(false)));

    let mut root = col().key("screen-time").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(10.0).child(tools);
    if let Some(problem) = st.log.problem {
        root = root.child(text(format!("Not counting. {problem}")).key("screen-time-problem").font(s.cfg.font(12.0, 500.0).lh(17.0)).color(accent::orange()).wrap().w_full());
    } else if apps.is_empty() {
        root = root.child(empty(s, "Nothing counted yet. Ripple itself doesn't count."));
    }
    let most = apps.first().map_or(1.0, |a| a.1.as_secs_f32()).max(1.0);
    let mut list = col().key("screen-time-list").role("list").label("Time per app").w_full().gap(6.0);
    for (name, time) in apps {
        let spent = length(time);
        list = list.child(row().key(format!("app-{name}")).role("listitem").label(format!("{name}: {spent}")).w_full().h(24.0).gap(12.0).center_y()
            .child(text(&name).font(s.cfg.font(13.0, 500.0)).color(fg).w(140.0).truncate().a11y_hidden())
            .child(el().h(8.0).w(0.0).grow(1.0).min_w(0.0).radius(s.cfg.radius(4.0)).fill(fg.alpha(0.08 * fg.a)).a11y_hidden()
                .child(el().h_full().w_frac((time.as_secs_f32() / most).max(0.02)).radius(s.cfg.radius(4.0)).fill(accent::indigo())))
            .child(row().w(60.0).justify_end().a11y_hidden().child(text(spent).font(s.cfg.font(12.0, 600.0).features("'tnum' 1")).color(muted).single_line())));
    }
    root.child(col().key("screen-time-scroll").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(10.0).child(list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use crate::presence::Presence;

    fn island(on: bool) -> Island { Island::new(Store::memory(Config { screen_time: on, ..Config::default() }), Vec::new()) }

    #[test]
    fn spellings_merge_under_the_installed_apps_name_longest_first() {
        let mut st = ScreenTime::default();
        for (program, secs) in [("code", 60), ("Code", 30), ("gimp", 80), ("Gimp", 5), ("org.gnome.Nautilus", 10), ("", 1)] { st.log.put(5, program, secs) }
        st.log.put(4, "gimp", 100);
        let secs = |v: Vec<(String, Duration)>| v.into_iter().map(|(n, t)| (n, t.as_secs())).collect::<Vec<_>>();
        let row = |n: &str, t| (n.to_string(), t);
        // Before the installed apps are found, and after.
        assert_eq!(secs(st.apps(5..=5, None)), [row("Code", 90), row("Gimp", 85), row("Nautilus", 10), row("Unknown app", 1)]);
        let installed = [QuickApp { name: "Visual Studio Code".into(), launch: "/usr/bin/code".into() }, QuickApp { name: "Files".into(), launch: "nautilus --new-window".into() }];
        assert_eq!(secs(st.apps(4..=5, Some(&installed)))[..2], [row("Gimp", 185), row("Visual Studio Code", 90)]);
    }

    #[test]
    fn only_readings_while_on_count_and_clear_asks_twice() {
        let reading = |secs| Reading { at: std::time::Instant::now() + Duration::from_secs(secs), ..Reading::now(Ok((Some(Some("a".into())), Presence { idle: Duration::ZERO, locked: false }))) };
        let mut s = island(false);
        for i in 0..3 { s.screen_time_reading(reading(i)); }
        assert!(s.screen_time.log.is_empty(), "off by default");
        s.cfg.screen_time = true;
        for i in 0..3 { s.screen_time_reading(reading(i)); }
        assert!(!s.screen_time.log.is_empty());
        s.screen_time_clear();
        assert!(!s.screen_time.log.is_empty(), "the first press only arms");
        s.screen_time_load();
        s.screen_time_clear();
        assert!(!s.screen_time.log.is_empty(), "coming back to the tab disarms");
        s.screen_time_clear();
        assert!(s.screen_time.log.is_empty());
    }

    #[test]
    fn lengths_read_short() {
        assert_eq!([59, 60, 3599, 3600, 11_100].map(|s| length(Duration::from_secs(s))), ["<1m", "1m", "59m", "1h 0m", "3h 5m"]);
    }
}
