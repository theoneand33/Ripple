//! Presentation privacy: a mode for presenting or sharing the screen. Until the user turns it off,
//! what is private shows as hidden: whole tabs and widgets, a few details of others (a track's
//! title, an alert's text), and the parts of Settings that name accounts and places. Nothing is
//! deleted or paused, except that a typed search clears, and the mode outlives a restart, so
//! nothing comes back into view by itself.

use std::borrow::Cow;

use rune::{TrayItem, Tx};

use crate::config::{Tab, Widget};
use crate::icons;
use crate::island::{Alert, Island, Mode};
use crate::system::Track;

/// Seconds the alert for turning it on or off shows.
const ALERT: f64 = 1.5;

impl Tab {
    /// Its contents are hidden whole while presenting. Search, System, Pomodoro and Discord stay, and
    /// hide what names a file, an app, a timer or a person.
    pub fn private(self) -> bool {
        match self {
            Tab::Assistant | Tab::Clipboard | Tab::Tasks | Tab::T3 | Tab::Agents | Tab::Notes | Tab::Obsidian | Tab::Stremflix | Tab::Shelf
            | Tab::Calendar | Tab::Limits | Tab::Calculator | Tab::Habits | Tab::ScreenTime | Tab::Stocks | Tab::ScreenText
            | Tab::Translate | Tab::Teleprompter | Tab::Plugins | Tab::Weather => true,
            Tab::Overview | Tab::Search | Tab::Workflows | Tab::System | Tab::Pomodoro | Tab::Discord | Tab::Clocks | Tab::Controls
            | Tab::Colors | Tab::Call => false,
        }
    }
}

impl Widget {
    /// Its tile is hidden whole while presenting. Now Playing hides the track, and Weather the place.
    pub fn private(self) -> bool {
        match self {
            Widget::Today | Widget::Day | Widget::Contributions | Widget::Voice => true,
            Widget::Clock | Widget::Media | Widget::Weather | Widget::Battery | Widget::Quote | Widget::Water => false,
            Widget::Panel(tab) => tab.private(),
        }
    }
}

impl Island {
    /// `widget`, or the tab it is the panel of, is hidden now.
    pub fn conceals(&self, widget: Widget) -> bool { self.cfg.presenting && widget.private() }

    /// The track as it may show: while presenting, not which one it is.
    pub fn shown_track(&self) -> Option<Cow<'_, Track>> {
        let track = self.track.as_ref()?;
        if !self.cfg.presenting { return Some(Cow::Borrowed(track)) }
        Some(Cow::Owned(Track { name: "Title hidden".into(), artist: "Artist hidden".into(), ..track.clone() }))
    }

    /// Turns the mode on or off, from the Island, the tray or the shortcut.
    pub fn toggle_presenting(&mut self, tx: &mut Tx) {
        self.save(|c| c.presenting = !c.presenting);
        self.presenting_changed(tx);
        // The open Island shows the change itself.
        if self.mode != Mode::Large {
            self.alert_mode();
            self.show_alert(if self.cfg.presenting { Alert::Privacy } else { Alert::PrivacyOff }, tx.clock() + ALERT, &[Alert::Privacy, Alert::PrivacyOff]);
            self.schedule(tx);
        }
    }

    /// Follows the setting, whoever changed it.
    pub fn presenting_changed(&mut self, tx: &mut Tx) {
        // At once: content fading out would still be readable, and so would an open menu's.
        tx.instant();
        tx.blur();
        self.open_select = None;
        self.finder.settings.take();
        // A search typed before may name anything; one typed from here on is the user's to show.
        if self.cfg.presenting { self.finder.field.clear() }
        // What was hidden loads again, with an edit left open still there.
        else if self.mode == Mode::Large { crate::tabs::load_shown(self) }
        if let Some(tray) = &self.tray { tray.set_menu(tray_menu(self.cfg.presenting)) }
    }
}

/// The tray's menu, with a tick while presenting.
pub fn tray_menu(presenting: bool) -> Vec<TrayItem> {
    vec![
        TrayItem::action("toggle", "Show/Hide Ripple"),
        TrayItem::check("presenting", "Presentation Privacy", presenting),
        TrayItem::action("settings", "Settings"),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit"),
    ]
}

/// The mode's icon: an eye, crossed out while on.
pub fn glyph(presenting: bool) -> &'static rune::Icon { if presenting { &icons::EYE_OFF } else { &icons::EYE } }

/// What stands in place of something hidden.
pub fn hidden(what: &str) -> String { format!("{what} hidden while presenting") }

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::config::{Config, Store};
    use crate::settings::{self, Page, Settings};

    /// Everything a frame says: each text drawn and each label a screen reader hears.
    fn says<S: 'static>(rt: &Runtime<S>) -> String {
        rt.elements().into_iter().flat_map(|e| [e.text, e.label]).flatten().collect::<Vec<_>>().join("\n")
    }

    fn island(scene: &str, presenting: bool) -> Runtime<Island> {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        s.cfg.standby = true;
        // The day the scenes are set on.
        s.today = (2026, 1, 1);
        (crate::island_spec().scenes.iter().find(|x| x.0 == scene).unwrap_or_else(|| panic!("no scene {scene}")).1)(&mut s);
        s.cfg.presenting = presenting;
        let mut rt = Runtime::new(s, crate::island::view, (1600.0, 1000.0), Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        rt
    }

    #[test]
    fn what_is_private_shows_only_while_not_presenting() {
        // Each scene, and what it gives away.
        let scenes: &[(&str, &[&str])] = &[
            ("clipboard", &["Hello from Ripple"]),
            ("stocks", &["Trading 212", "Kraken"]),
            ("stocks-watchlist", &["Apple Inc."]),
            ("assistant", &["What is Rust?"]),
            ("tasks-due", &["Ship v0.5"]),
            ("calendar-events", &["Standup"]),
            ("notes", &["PR #482", "Sprint board"]),
            ("habits", &["Read 20 pages"]),
            ("screen-time", &["Firefox"]),
            ("t3-device", &["Thread started in Ripple"]),
            ("agents", &["Add rate limiting"]),
            ("limits", &["me@example.com"]),
            ("stremflix", &["Big Buck Bunny"]),
            ("shelf", &["Report final"]),
            ("shelf-menu", &["Report final"]),
            ("calculator", &["1299"]),
            ("screen-text-read", &["PR review queue"]),
            ("find-matches", &["Invoice 2041"]),
            ("translate-done", &["Der Zug"]),
            ("teleprompter", &["Good morning, and thanks"]),
            ("weather-cities", &["San Francisco"]),
            ("plugins-todo", &["Buy milk"]),
            ("search-results", &["Documents"]),
            ("system", &["rust-analyzer", "WH-1000XM4"]),
            ("discord", &["General", "Ada", "Carol"]),
            ("timer-label", &["pasta"]),
            ("overview-roomy", &["A Song With a Long Title", "Lisbon"]),
            ("overview-small", &["Standup", "A Song With a Long Title", "Lisbon", "octocat"]),
            ("overview-tiny", &["Standup", "A Song With a Long Title", "Lisbon"]),
            ("overview-lyrics", &["the line sung now"]),
            ("overview-discord", &["General", "Ada"]),
            ("playing", &["A Very Long Song Title"]),
            ("event-alert", &["Standup", "meet.example.com"]),
            ("code-alert", &["Bank", "482913"]),
            ("notification-reply-alert", &["Ana"]),
            ("notification-actions-alert", &["Ana", "Mark read"]),
            ("bluetooth-low", &["WH-1000XM4"]),
            ("vpn", &["Sweden"]),
            ("vpn-live", &["185.65.135.1", "Sweden"]),
            ("timer-label-live", &["pasta"]),
            ("build-long-name", &["a-monorepo"]),
            ("meeting-discord-takeover", &["Ada"]),
        ];
        let mut wrong = Vec::new();
        for (scene, secrets) in scenes {
            let (open, hidden) = (says(&island(scene, false)), says(&island(scene, true)));
            for secret in *secrets {
                if !open.contains(secret) { wrong.push(format!("{scene} doesn't show {secret:?} while not presenting")) }
                if hidden.contains(secret) { wrong.push(format!("{scene} gives away {secret:?} while presenting")) }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn every_private_tab_and_tile_is_hidden() {
        for tab in Tab::ALL {
            let mut s = Island::new(Store::memory(Config::default()), Vec::new());
            (s.mode, s.tab, s.cfg.presenting) = (Mode::Large, tab, true);
            // The Overview has no panel of its own.
            if tab != Tab::Overview { s.cfg.dashboard = vec![crate::config::Tile::new(Widget::Panel(tab))] }
            let mut rt = Runtime::new(s, crate::island::view, (1600.0, 1000.0), Env { system_dark: true, scale: 1.0 });
            rt.frame(0.0);
            assert_eq!(rt.find("concealed").is_some(), tab.private(), "{tab:?} open");
            if tab == Tab::Overview { continue }
            rt.update(|s, _| s.tab = Tab::Overview);
            rt.frame(0.1);
            assert_eq!(rt.find("concealed-tile").is_some(), tab.private(), "{tab:?} as a panel");
        }
    }

    #[test]
    fn settings_hide_accounts_and_places_while_presenting() {
        let page = |page, presenting| {
            let mut s = Settings::new(Store::memory(Config {
                presenting, locations: vec!["Lisbon".into()], github_user: "octocat".into(), sure_url: "https://sure.example".into(), ai_url: "https://ai.example".into(),
                vpn_lookup: "https://ip.example".into(), bg_image: "https://me.example/a.png".into(), shelf_folders: vec!["/home/me/Private".into()],
                calendar_feeds: vec!["https://cal.example/secret.ics".into()], ..Config::default()
            }), None, &[]);
            s.page = page;
            let mut rt = Runtime::new(s, settings::view, (720.0, 2600.0), Env { system_dark: true, scale: 1.0 });
            rt.frame(0.0);
            says(&rt)
        };
        for (at, secret) in [
            (Page::Tab(Tab::Weather), "Lisbon"), (Page::Tab(Tab::Overview), "octocat"), (Page::Tab(Tab::Stocks), "sure.example"), (Page::Tab(Tab::Shelf), "/home/me/Private"),
            (Page::Tab(Tab::Calendar), "cal.example"), (Page::Features, "ip.example"), (Page::Appearance, "me.example"),
        ] {
            assert!(page(at, false).contains(secret), "{secret} shows while not presenting");
            assert!(!page(at, true).contains(secret), "{secret} is hidden while presenting");
        }
    }

    #[test]
    fn a_press_hides_and_shows_at_once() {
        let mut rt = island("notes", false);
        let cfg = rt.state.cfg.clone();
        rt.state.save(|c| *c = cfg);
        rt.state.open_select = Some("shelf");
        rt.update(|s, tx| s.toggle_presenting(tx));
        rt.frame(0.1);
        assert!(!says(&rt).contains("PR #482"), "nothing private is left fading out");
        assert!(rt.state.open_select.is_none() && rt.state.alert().is_none(), "the open Island shows the change itself");
        rt.click("stop-presenting");
        rt.frame(0.2);
        assert!(!rt.state.cfg.presenting && says(&rt).contains("PR #482"), "the button on the hidden tab brings it back");
    }

    #[test]
    fn the_compact_island_says_so_then_keeps_its_mark() {
        let mut rt = island("quick", false);
        rt.update(|s, tx| s.toggle_presenting(tx));
        rt.frame(0.1);
        assert_eq!(rt.state.alert(), Some(Alert::Privacy));
        rt.update(|s, tx| { s.poll(tx.clock() + 2.0, tx); });
        rt.frame(0.1);
        assert!(rt.state.alert().is_none() && rt.find("privacy-mark").is_some());
        rt.update(|s, tx| { s.toggle_presenting(tx); s.toggle_presenting(tx); s.toggle_presenting(tx) });
        rt.frame(0.1);
        assert_eq!(rt.state.alert(), Some(Alert::PrivacyOff), "the last press wins");
        assert!(rt.find("privacy-mark").is_none());
    }

    #[test]
    fn ripples_own_alerts_still_show() {
        let mut s = Island::new(Store::memory(Config { presenting: true, ..Config::default() }), Vec::new());
        s.remind("Drink water".into(), 0.0);
        let mut rt = Runtime::new(s, crate::island::view, (1600.0, 1000.0), Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(says(&rt).contains("Drink water"));
    }

    #[test]
    fn an_edit_left_open_survives_and_a_typed_search_does_not() {
        let mut rt = island("tasks-due", false);
        let cfg = rt.state.cfg.clone();
        rt.state.save(|c| *c = cfg);
        let key = rt.state.cfg.tasks[0].key;
        rt.state.tasks.draft.editing = Some(key);
        rt.state.tasks.field.replace_text("Half typed");
        rt.state.finder.field.replace_text("severance letter");
        rt.update(|s, tx| s.toggle_presenting(tx));
        assert!(rt.state.finder.field.text.is_empty());
        rt.update(|s, tx| s.toggle_presenting(tx));
        assert_eq!((rt.state.tasks.field.text.as_str(), rt.state.tasks.draft.editing), ("Half typed", Some(key)));
    }

    #[test]
    fn it_outlives_a_profile_and_a_restart() {
        let mut cfg = Config::default();
        cfg.add_profile("Work", 0);
        cfg.add_profile("Evening", 0);
        cfg.presenting = true;
        cfg.pick_profile("Work", 0);
        assert!(cfg.presenting, "a profile, picked or scheduled, doesn't end it");
        let saved = serde_json::to_string(&cfg).unwrap();
        assert!(serde_json::from_str::<Config>(&saved).unwrap().presenting);
        assert!(!serde_json::from_str::<Config>("{}").unwrap().presenting, "an older version's settings load with it off");
    }
}
