//! AI Limits: how much of each signed-in coding agent's plan is left, when it resets, and whether
//! it lasts until then. `forecast` does the forecasting.

use rune::{Color, El, col, row, text};

use super::{Scrolls, accent, empty, gauge};
use crate::config::Tab;
use crate::forecast::{Forecast, History};
use crate::island::Island;
use crate::limits::{self, Usage, Window};

/// How often the limits are read while visible, for the forecasts. Use comes in whole
/// percents, so more often would add little.
pub const SAMPLE_EVERY_MS: u64 = 15 * 60 * 1000;

#[derive(Default)]
pub struct Limits {
    /// Each signed-in agent's windows; None until the first answer. Empty hides the tab.
    pub usage: Option<Vec<Usage>>,
    history: History,
    /// Bumped on every load, so an earlier answer is dropped.
    generation: u64,
    /// The last ask has no answer yet.
    asking: bool,
}

impl Limits {
    pub fn new(dir: Option<&std::path::Path>) -> Limits { Limits { history: History::open(dir), ..Limits::default() } }

    /// Shows what the agents answered at `now`, with forecasts.
    pub fn answered(&mut self, mut usage: Vec<Usage>, now: i64) {
        self.history.read(&mut usage, now);
        self.usage = Some(usage);
    }

    /// Takes a sample's answer. An agent that failed keeps its last one: a sample renews no
    /// sign-in, so its errors may be ones that opening the tab solves.
    fn sampled(&mut self, mut usage: Vec<Usage>, now: i64) {
        let Some(shown) = &mut self.usage else { return };
        // Accounts come and go when the tab opens. One missing while its CLI writes its file would
        // also give its readings' place to the next account of that name.
        if !shown.iter().map(|u| &u.name).eq(usage.iter().map(|u| &u.name)) { return }
        self.history.read(&mut usage, now);
        for (old, new) in shown.iter_mut().zip(usage) { if new.windows.is_ok() { *old = new } }
    }
}

impl Island {
    /// Asks every signed-in agent for its limits; the last answer stays up while it refreshes.
    pub fn limits_load(&mut self) {
        self.limits.generation += 1;
        self.limits_ask(false, Limits::answered);
    }

    /// Reads the limits in the background for the forecasts, once an agent was found, while the
    /// tab or its Overview panel is visible. An earlier ask finishes first: its older answer
    /// would land on top, and one that hangs would pile up.
    pub fn limits_sample(&mut self) {
        if self.limits_samples() { self.limits_ask(true, Limits::sampled) }
    }

    fn limits_samples(&self) -> bool {
        let found = self.limits.usage.as_ref().is_some_and(|u| !u.is_empty());
        found && !self.limits.asking && super::shows(self, Tab::Limits)
    }

    fn limits_ask(&mut self, background: bool, take: fn(&mut Limits, Vec<Usage>, i64)) {
        let Some(me) = self.me.clone() else { return };
        let (dirs, proxy) = (self.cfg.agent_dirs.clone(), self.cfg.cliproxy_dir.clone());
        let generation = self.limits.generation;
        self.limits.asking = true;
        me.spawn(move || limits::all(&dirs, &proxy, background), move |s, usage| if s.limits.generation == generation {
            s.limits.asking = false;
            take(&mut s.limits, usage, crate::date::now_secs());
        });
    }
}

/// A forecast as the tab shows it, and as a screen reader says it.
fn words(forecast: Forecast, now: i64) -> (String, String) {
    match forecast {
        Forecast::NotEnoughData => ("Not enough data".into(), "not enough data yet for a forecast".into()),
        Forecast::NoReset => ("No reset time".into(), "no forecast without a reset time".into()),
        Forecast::Lasts { left } if left < 1.0 => ("Lasts, <1% left".into(), "should just last until it resets".into()),
        Forecast::Lasts { left } => (format!("Lasts, ~{left:.0}% left"), format!("should last until it resets, with about {left:.0}% left")),
        Forecast::RunsOut { at } if at - now < 60 => ("Out any minute".into(), "runs out any minute, before it resets".into()),
        Forecast::RunsOut { at } => { let left = limits::until(at, now); (format!("Out in ~{left}"), format!("runs out in about {left}, before it resets")) }
        Forecast::Reached => ("Limit reached".into(), "limit reached".into()),
    }
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let root = col().key("limits").w_full().h_full().px(16.0).pt(14.0).pb(14.0);
    let usage = match &s.limits.usage {
        None => return root.child(empty(s, "Loading…")),
        Some(u) if u.is_empty() => return root.child(empty(s, "Sign in to Claude Code, Codex, Copilot, OpenCode Go or Grok Build")),
        Some(u) => u,
    };
    let now = crate::date::now_secs();
    let mut list = col().key("limits-list").w_full().gap(8.0);
    for (n, agent) in usage.iter().enumerate() {
        // "Codex · me@x.com": the agent bold, the account muted.
        let (name, who) = agent.name.split_once(" · ").unwrap_or((&agent.name, ""));
        let mut card = col().key(format!("limits-{n}")).w_full().padding(10.0).gap(8.0)
            .radius(s.cfg.radius(16.0)).fill(super::card(fg))
            .child(row().w_full().gap(8.0).center_y()
                .child(text(name).font(s.cfg.font(13.0, 600.0)).color(fg))
                .children((!who.is_empty()).then(|| text(who).font(s.cfg.font(11.0, 400.0)).color(muted).min_w(0.0).truncate())));
        match &agent.windows {
            Err(e) => card = card.child(text(e).font(s.cfg.font(12.0, 400.0)).color(muted).min_w(0.0).truncate()),
            Ok(windows) if windows.is_empty() => card = card.child(text("Unlimited").font(s.cfg.font(12.0, 400.0)).color(muted)),
            Ok(windows) => {
                let mut limits = row().w_full().gap(10.0).center_y();
                for w in windows { limits = limits.child(window(s, w, &agent.name, now, (fg, muted)).key(format!("window-{n}-{}", w.label))) }
                card = card.child(limits);
            }
        }
        list = list.child(card);
    }
    root.child(col().key("limits-scroll").w_full().grow(1.0).min_h(0.0).scrolls().scroll_edge_fade(10.0).child(list))
}

/// One limit: what is left of it, when it resets, and its forecast.
fn window(s: &Island, w: &Window, agent: &str, now: i64, (fg, muted): (Color, Color)) -> El {
    let resets = w.resets().map(|r| limits::until(r, now));
    // Samples failed since: it speaks of a window that is over.
    let forecast = if w.resets().is_some_and(|r| r <= now) { Forecast::NotEnoughData } else { w.forecast };
    let ink = match forecast { Forecast::RunsOut { .. } => accent::orange(), Forecast::Reached => accent::red(), _ => muted };
    let (forecast, spoken) = words(forecast, now);
    let line = |t: String, ink| text(t).font(s.cfg.font(11.0, 400.0).features("'tnum' 1")).color(ink).truncate().a11y_hidden();
    row().role("group").label(format!("{agent} {}: {:.0}% left{}, {spoken}", w.label, 100.0 - w.used, resets.as_ref().map_or(String::new(), |r| format!(", resets in {r}"))))
        .w(0.0).grow(1.0).min_w(0.0).gap(8.0).center_y()
        .child(gauge(s, 100.0 - w.used, true))
        .child(col().min_w(0.0).gap(2.0)
            .child(text(&w.label).font(s.cfg.font(12.0, 500.0)).color(fg).truncate().a11y_hidden())
            .children(resets.map(|r| line(format!("Resets in {r}"), muted)))
            .child(line(forecast, ink)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Tile, Widget};
    use crate::island::Mode;

    #[test]
    fn samples_only_visible_limits_one_request_at_a_time() {
        let mut s = Island::new(crate::config::Store::memory(Config { dashboard: Vec::new(), ..Config::default() }), Vec::new());
        s.mode = Mode::Large;
        s.tab = Tab::Limits;
        assert!(!s.limits_samples(), "nothing before the first answer");
        s.limits.usage = Some(Vec::new());
        assert!(!s.limits_samples(), "no agent signed in");
        s.limits.usage = Some(vec![Usage { name: "Codex".into(), windows: Ok(Vec::new()) }]);
        assert!(s.limits_samples());
        s.limits.asking = true;
        assert!(!s.limits_samples(), "a load is under way");
        s.limits.asking = false;
        s.tab = Tab::Overview;
        assert!(!s.limits_samples(), "Overview without the panel");
        s.cfg.dashboard.push(Tile::new(Widget::Panel(Tab::Limits)));
        assert!(s.limits_samples(), "Overview with the panel");
        s.cfg.presenting = true;
        assert!(!s.limits_samples(), "panel concealed while presenting");
        s.cfg.presenting = false;
        s.tab = Tab::System;
        assert!(!s.limits_samples(), "another tab is open");
        s.tab = Tab::Limits;
        s.mode = Mode::Quick;
        assert!(!s.limits_samples(), "collapsed");
    }

    #[test]
    fn forecasts_near_the_edge_read_plainly() {
        assert_eq!(words(Forecast::Lasts { left: 0.3 }, 0).0, "Lasts, <1% left");
        assert_eq!(words(Forecast::RunsOut { at: 100 }, 90).0, "Out any minute");
        assert_eq!(words(Forecast::RunsOut { at: 100 }, 500).0, "Out any minute");
        assert_eq!(words(Forecast::RunsOut { at: 5160 }, 0).0, "Out in ~1h 26m");
    }

    #[test]
    fn a_failed_sample_keeps_the_last_answer() {
        let answer = |used| Usage { name: "Codex".into(), windows: Ok(vec![Window { label: "Week".into(), used, span: Some((0, 1000)), forecast: Forecast::default() }]) };
        let failed = |name: &str| Usage { name: name.into(), windows: Err("Token expired".into()) };
        let mut l = Limits::default();
        l.answered(vec![answer(10.0), failed("Grok Build")], 500);
        let shown = l.usage.clone();
        assert_eq!(shown.as_ref().unwrap()[0].windows.as_ref().unwrap()[0].forecast, Forecast::Lasts { left: 80.0 });
        l.sampled(vec![failed("Codex"), failed("Grok Build")], 600);
        assert_eq!(l.usage, shown);
        l.sampled(Vec::new(), 600);
        assert_eq!(l.usage, shown, "a sign-in file being rewritten doesn't hide the tab");
        // The same names again, one gone: the other's reading must not count as the first's.
        let (a, b) = (answer(10.0), answer(90.0));
        let mut pair = Limits::default();
        pair.answered(vec![a.clone(), b.clone()], 500);
        pair.sampled(vec![b.clone()], 550);
        pair.sampled(vec![a, b], 600);
        assert!(matches!(pair.usage.unwrap()[0].windows.as_ref().unwrap()[0].forecast, Forecast::Lasts { .. }));
        l.sampled(vec![answer(60.0), failed("Grok Build")], 600);
        assert!(matches!(l.usage.unwrap()[0].windows.as_ref().unwrap()[0].forecast, Forecast::RunsOut { .. }));
    }
}
