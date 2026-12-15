//! Settings profiles: named sets of the settings in `kept!`, switched by hand or at set times of day.
//! The profile in use is the live settings themselves, so a change made while it is in use is its own;
//! switching puts them away under its name and brings out the other's.

use rune::time::LocalTime;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::config::Config;

const DAY: i64 = 24 * 60;

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    /// The minute of the day it comes into use; None for by hand only.
    pub at: Option<u32>,
    /// Its settings by `Config`'s field names, as they were when it was last put away.
    settings: Map<String, Value>,
}

/// The settings a profile holds. Only these are ever read from or written to one, so switching can't
/// touch notes, tasks, files, history, accounts or keys.
macro_rules! kept {
    ($($field:ident),* $(,)?) => {
        fn put_away(cfg: &Config) -> Map<String, Value> {
            let mut settings = Map::new();
            $(if let Ok(v) = serde_json::to_value(&cfg.$field) { settings.insert(stringify!($field).into(), v); })*
            settings
        }

        /// Takes on the settings saved; one saved before a field joined the list leaves that field as it is.
        /// False, with nothing changed, when this version can't read them.
        fn bring_out(settings: &Map<String, Value>, cfg: &mut Config) -> bool {
            let Ok(saved) = serde_json::from_value::<Config>(Value::Object(settings.clone())) else { return false };
            let saved = saved.normalized();
            $(if settings.contains_key(stringify!($field)) { cfg.$field = saved.$field; })*
            true
        }
    };
}

kept! {
    // Tabs and the Overview.
    tab_order, hidden_tabs, default_tab, open_default_tab, tab_linger, dashboard,
    // Appearance.
    theme, auto_theme, day_theme, night_theme, bg_color, text_color, bg_image, island_border, glass, bounce,
    island_scale, compact_opacity, large_opacity, position_mode, island_x, island_y,
    notch_mode, notch_auto_size, notch_mini, overlap_panels, reserve_space, hide_inactive, hide_from_capture,
    // When it rests, opens and hides.
    hardware_refresh, standby, large_standby, show_info_idle, close_on_leave, safe_zone, fullscreen, hide_apps,
    // Quiet hours.
    quiet_hours, quiet_from, quiet_to, quiet_fullscreen,
}

/// Now on the user's clock, as minutes: whole days since 1970 and the minute of the day.
pub fn now() -> i64 {
    let t = LocalTime::at(crate::date::now_ms());
    crate::date::days_from_civil(t.year, t.month, t.day) * DAY + i64::from(t.hour * 60 + t.minute)
}

impl Config {
    /// Each scheduled profile's last start up to `now`.
    fn starts(&self, now: i64) -> impl Iterator<Item = (i64, &Profile)> {
        self.profiles.iter().filter_map(move |p| {
            let start = now.div_euclid(DAY) * DAY + i64::from(p.at?);
            Some((if start > now { start - DAY } else { start }, p))
        })
    }

    /// The last scheduled start up to `now`, and its profile. Each profile runs until the next one's
    /// start, past midnight too, so times never overlap; of two with one start, the first listed wins.
    fn last_start(&self, now: i64) -> Option<(i64, &Profile)> { self.starts(now).reduce(|a, b| if b.0 > a.0 { b } else { a }) }

    /// A scheduled start came that hasn't been followed: the clock passed one, or while Ripple was
    /// closed, the computer slept or the clock was changed.
    pub fn profile_due(&self, now: i64) -> bool { !self.hour_repeats(now) && self.last_start(now).is_some_and(|(start, _)| start != self.profile_start) }

    /// The start followed last is still to come within the hour: the clock went back an hour, as
    /// when daylight saving ends. What came before that start isn't followed again, nor is it.
    fn hour_repeats(&self, now: i64) -> bool { (now + 1..now + 60).contains(&self.profile_start) }

    /// Follows the schedule if a start is due. True when that changed the settings.
    pub fn follow_profiles(&mut self, now: i64) -> bool {
        if !self.profile_due(now) { return false }
        let Some((start, name)) = self.last_start(now).map(|(s, p)| (s, p.name.clone())) else { return false };
        self.profile_start = start;
        self.switch_profile(&name)
    }

    /// The user's own pick: it stays until the next scheduled start.
    pub fn pick_profile(&mut self, name: &str, now: i64) {
        self.switch_profile(name);
        self.settle_profiles(now);
    }

    /// Counts the starts so far as followed.
    fn settle_profiles(&mut self, now: i64) { if !self.hour_repeats(now) { self.profile_start = self.last_start(now).map_or(0, |(start, _)| start) } }

    /// An edited schedule changes nothing until a start comes. One that came before the edit and still
    /// waits for the Island to close goes on waiting, unless the edit moved or removed that start itself:
    /// a time is set in steps, so another profile's may pass it on the way.
    fn edit_schedule(&mut self, now: i64, edit: impl FnOnce(&mut Config)) {
        let followed = self.profile_start;
        let waiting: Vec<(i64, String)> = if self.profile_due(now) { self.starts(now).filter(|s| s.0 > followed).map(|(start, p)| (start, p.name.clone())).collect() } else { Vec::new() };
        edit(self);
        match self.starts(now).filter(|(start, p)| waiting.iter().any(|w| w.0 == *start && w.1 == p.name)).map(|s| s.0).max() {
            // Those before it count as followed, the edited one's too.
            Some(waits) => self.profile_start = self.starts(now).map(|s| s.0).filter(|s| *s < waits).fold(followed, i64::max),
            None => self.settle_profiles(now),
        }
    }

    fn switch_profile(&mut self, name: &str) -> bool {
        if self.profile == name { return false }
        let Some(next) = self.profiles.iter().find(|p| p.name == name).map(|p| p.settings.clone()) else { return false };
        let current = put_away(self);
        if !bring_out(&next, self) { eprintln!("Ripple: the profile {name} can't be read"); return false }
        if let Some(p) = self.profiles.iter_mut().find(|p| p.name == self.profile) { p.settings = current }
        self.profile = name.into();
        true
    }

    /// A new profile starts as the settings are now, and comes into use. One named already is picked.
    pub fn add_profile(&mut self, name: &str, now: i64) {
        let name = name.trim();
        if name.is_empty() { return }
        if let Some(named) = self.profiles.iter().find(|p| p.name.to_lowercase() == name.to_lowercase()).map(|p| p.name.clone()) { return self.pick_profile(&named, now) }
        let settings = put_away(self);
        self.profiles.push(Profile { name: name.into(), at: None, settings });
        self.pick_profile(name, now);
    }

    /// The one in use goes only as the last one: its settings are the live ones, which stay.
    pub fn can_remove_profile(&self, name: &str) -> bool { self.profile != name || self.profiles.len() == 1 }

    pub fn remove_profile(&mut self, name: &str, now: i64) {
        if !self.can_remove_profile(name) { return }
        self.edit_schedule(now, |c| c.profiles.retain(|p| p.name != name));
        if self.profiles.is_empty() { self.profile.clear() }
    }

    pub fn set_profile_at(&mut self, name: &str, at: Option<u32>, now: i64) {
        self.edit_schedule(now, |c| if let Some(p) = c.profiles.iter_mut().find(|p| p.name == name) { p.at = at });
    }

    /// Repairs a hand-edited file: each profile has its own name and a time within the day, and one is in use.
    pub fn tidy_profiles(&mut self) {
        let mut seen = Vec::new();
        self.profiles.retain(|p| !p.name.trim().is_empty() && !seen.contains(&p.name) && { seen.push(p.name.clone()); true });
        for p in &mut self.profiles { p.at = p.at.filter(|at| i64::from(*at) < DAY) }
        if !seen.contains(&self.profile) { self.profile = seen.into_iter().next().unwrap_or_default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Item, Tab, export, import};

    const MONDAY: i64 = 20_000 * DAY;

    /// "Work" from 9:00 with standby off, "Home" from 18:00 with it on and a large Island; Home in use.
    fn two() -> Config {
        let mut c = Config { standby: false, ..Config::default() };
        c.add_profile("Work", MONDAY);
        c.add_profile("Home", MONDAY);
        (c.standby, c.island_scale) = (true, 150.0);
        c.set_profile_at("Work", Some(9 * 60), MONDAY);
        c.set_profile_at("Home", Some(18 * 60), MONDAY);
        c
    }

    #[test]
    fn a_profile_holds_no_data_and_no_secrets() {
        let lists_and_texts = ["tab_order", "hidden_tabs", "dashboard", "hide_apps", "theme", "day_theme", "night_theme", "bg_color", "text_color", "bg_image", "position_mode", "fullscreen"];
        for (field, value) in put_away(&Config::default()) {
            // The user's data is lists and texts, and so is every key: a new one needs adding above, on purpose.
            assert!(value.is_boolean() || value.is_number() || lists_and_texts.contains(&field.as_str()), "{field} looks like data or a secret");
            assert!(!["update_day", "water_day", "water_count", "t3_device", "t3_detected", "new_user", "profile_start"].contains(&field.as_str()), "{field} is a record, not a setting");
        }
    }

    #[test]
    fn switching_swaps_only_the_kept_settings() {
        let mut c = two();
        c.notes.push(Item::new("before"));
        c.set_api_key("old");
        c.pick_profile("Work", MONDAY);
        assert!((c.standby, c.island_scale) == (false, 100.0) && c.profile == "Work");
        // Data, keys and a look changed while Work is in use.
        c.notes.push(Item::new("at work"));
        c.set_api_key("new");
        c.nextcloud.password = "secret".into();
        c.move_tab(0, 3);
        let order = c.tab_order.clone();
        c.pick_profile("Home", MONDAY);
        assert!((c.standby, c.island_scale) == (true, 150.0) && c.tab_order == Tab::ALL);
        assert_eq!((c.notes.len(), c.api_key(), c.nextcloud.password.as_str()), (2, "new", "secret"), "nothing rolled back");
        assert!(!serde_json::to_string(&c.profiles).unwrap().contains("secret"));
        c.pick_profile("Work", MONDAY);
        assert_eq!(c.tab_order, order, "Work kept its own change");
    }

    #[test]
    fn a_file_cannot_smuggle_data_in_through_a_profile() {
        let mut c = two();
        c.notes.push(Item::new("mine"));
        c.set_api_key("key");
        let work = &mut c.profiles[0].settings;
        work.insert("notes".into(), serde_json::json!([]));
        work.insert("api_keys".into(), serde_json::json!({}));
        work.remove("quiet_to");
        c.quiet_to = 5;
        c.pick_profile("Work", MONDAY);
        assert!(c.profile == "Work" && c.notes.len() == 1 && c.api_key() == "key");
        assert_eq!(c.quiet_to, 5, "a setting the profile predates stays as it is");
        c.profiles[1].settings.insert("island_x".into(), "wide".into());
        c.pick_profile("Home", MONDAY);
        assert_eq!((c.profile.as_str(), c.standby), ("Work", false), "an unreadable one is refused whole");
    }

    #[test]
    fn each_start_is_followed_once_and_a_pick_lasts_until_the_next() {
        let mut c = two();
        let at = |day: i64, h: i64| MONDAY + day * DAY + h * 60;
        assert!(!c.profile_due(at(0, 0)) && !c.profile_due(at(0, 8)), "Home runs on past midnight");
        assert!(c.profile_due(at(0, 9)) && c.follow_profiles(at(0, 9)) && c.profile == "Work");
        assert!(!c.profile_due(at(0, 17)));
        c.pick_profile("Home", at(0, 12));
        assert!(!c.profile_due(at(0, 17)), "the pick stands");
        assert!(c.profile_due(at(0, 18)) && !c.follow_profiles(at(0, 18)) && c.profile == "Home", "already in use: followed with nothing to change");
        assert!(!c.profile_due(at(1, 8)));
        // Closed or asleep from Monday evening until Wednesday noon.
        assert!(c.profile_due(at(2, 12)) && c.follow_profiles(at(2, 12)) && c.profile == "Work");
        // Restarted within the same stretch: a pick survives the file.
        c.pick_profile("Home", at(2, 13));
        let c2 = import(&export(&c)).unwrap();
        assert!(c2 == c && !c2.profile_due(at(2, 14)));
        // The clock set back past the start: the schedule follows the clock.
        assert!(c.profile_due(at(2, 8)));
    }

    #[test]
    fn the_hour_repeated_when_daylight_saving_ends_switches_nothing() {
        let mut c = two();
        c.set_profile_at("Home", Some(90), MONDAY);
        c.pick_profile("Work", MONDAY);
        assert!(c.profile == "Work" && c.follow_profiles(MONDAY + 90) && c.profile == "Home");
        let second = MONDAY + 60..MONDAY + 120;
        assert!(second.clone().all(|now| !c.profile_due(now)), "1:00 to 1:59 again");
        c.pick_profile("Work", MONDAY + 70);
        assert!(second.clone().all(|now| !c.profile_due(now)) && c.profile == "Work", "a pick made in it stands");
        assert!(c.profile_due(MONDAY + 9 * 60) && c.profile_due(MONDAY + DAY + 90), "the next starts come as ever");
    }

    #[test]
    fn a_pick_made_while_a_start_waits_for_the_island_wins() {
        let mut c = two();
        assert!(c.profile_due(MONDAY + 9 * 60));
        c.pick_profile("Home", MONDAY + 9 * 60 + 5);
        assert!(!c.profile_due(MONDAY + 9 * 60 + 6) && c.profile == "Home");
    }

    #[test]
    fn a_start_that_waits_for_the_island_outlasts_an_edit_of_the_others() {
        let evening = MONDAY + 18 * 60 + 10;
        let mut c = two();
        c.add_profile("Spare", MONDAY);
        c.follow_profiles(MONDAY + 9 * 60);
        assert!(c.profile == "Work" && c.profile_due(evening));
        c.set_profile_at("Work", Some(10 * 60), evening);
        c.remove_profile("Spare", evening);
        assert!(c.profile_due(evening), "Home still waits");
        let mut moved = c.clone();
        moved.set_profile_at("Home", Some(18 * 60 + 30), evening);
        assert!(!moved.profile_due(evening) && moved.profile_due(evening + 20), "its own start moved on");
        // Stepped past Home's start to later: for a moment Work's is the latest.
        for at in [17 * 60 + 30, 18 * 60, 18 * 60 + 5, 23 * 60] { c.set_profile_at("Work", Some(at), evening) }
        assert!(c.follow_profiles(evening) && c.profile == "Home");
    }

    #[test]
    fn of_two_profiles_with_one_start_the_first_listed_wins() {
        let mut c = two();
        c.set_profile_at("Home", Some(9 * 60), MONDAY);
        c.follow_profiles(MONDAY + 10 * 60);
        assert_eq!(c.profile, "Work");
    }

    #[test]
    fn editing_the_schedule_switches_nothing_by_itself() {
        let mut c = two();
        let noon = MONDAY + 12 * 60;
        c.pick_profile("Home", noon);
        c.set_profile_at("Work", Some(11 * 60), noon);
        assert!(!c.profile_due(noon) && c.profile_due(noon + 6 * 60));
        c.set_profile_at("Work", None, noon);
        c.set_profile_at("Home", None, noon);
        assert!(!c.profile_due(noon + 30 * DAY), "no times, no switching");
    }

    #[test]
    fn the_live_settings_outlast_every_removal() {
        let mut c = two();
        c.add_profile(" work ", MONDAY);
        assert_eq!((c.profiles.len(), c.profile.as_str()), (2, "Work"), "a name in use is picked, not repeated");
        c.remove_profile("Work", MONDAY);
        assert_eq!(c.profiles.len(), 2, "the one in use stays while there is another");
        c.remove_profile("Home", MONDAY);
        c.remove_profile("Work", MONDAY);
        assert!(c.profiles.is_empty() && c.profile.is_empty() && !c.standby);
        assert!(!c.profile_due(MONDAY + DAY));
    }

    #[test]
    fn old_and_hand_edited_files_load() {
        let c = import(r#"{"settings": {"standby": false}}"#).unwrap();
        assert!(c.profiles.is_empty() && c.profile.is_empty() && !c.profile_due(MONDAY));
        let c = import(r#"{"settings": {"profile": "Gone", "profiles": [{"name": ""}, {"name": "A", "at": 9999}, {"name": "A"}, {"name": "B", "at": 60}]}}"#).unwrap();
        assert_eq!(c.profiles.iter().map(|p| (p.name.as_str(), p.at)).collect::<Vec<_>>(), [("A", None), ("B", Some(60))]);
        assert_eq!(c.profile, "A");
    }
}
