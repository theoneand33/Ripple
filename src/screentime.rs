//! Screen Time: seconds each app was in front, per local day. It counts from readings of the app
//! in front taken about once a second, and keeps them in `screentime.json` beside prefs.json:
//! not in it, as settings are exported and shared.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::date::days_from_civil;
use crate::presence::Presence;

/// Without input for this long nobody is there, and the wait itself doesn't count either. A film
/// or a call watched without touching the computer ends the same way.
pub const IDLE: Duration = Duration::from_secs(5 * 60);
/// The most one reading adds: a suspend or a stalled thread leaves a gap nobody can speak for.
const MOST: Duration = Duration::from_secs(5);
/// The past 7 days, and one more for a clock that moves back.
pub const DAYS_KEPT: usize = 8;
const SAVE_EVERY: Duration = Duration::from_secs(60);

/// Milliseconds in front, by day (since 1970) and program. A window that names no program has "".
type Days = BTreeMap<i64, BTreeMap<String, u64>>;

/// What was in front at one moment.
pub struct Reading {
    pub at: Instant,
    /// The local day, as days since 1970, and the time since its midnight.
    pub day: i64,
    pub time: Duration,
    /// The app in front by its program (None for one that names none), and whether anyone is
    /// there; or why that can't be told. No app while nothing, or Ripple, has focus.
    pub seen: Result<(Option<Option<String>>, Presence), &'static str>,
}

impl Reading {
    pub fn now(seen: Result<(Option<Option<String>>, Presence), &'static str>) -> Reading {
        let t = rune::time::LocalTime::at(crate::date::now_ms());
        Reading { at: Instant::now(), day: days_from_civil(t.year, t.month, t.day), time: Duration::from_secs((t.hour * 3600 + t.minute * 60 + t.second).into()), seen }
    }
}

#[derive(Default)]
pub struct Log {
    /// None keeps nothing on disk.
    path: Option<PathBuf>,
    days: Days,
    /// Time since the last input, as (when it ended, day, program, length): it counts once there
    /// is input again, and never did when the computer turns out to be idle.
    waiting: Vec<(Instant, i64, String, Duration)>,
    last: Option<Instant>,
    /// When `days` first changed since the last save.
    unsaved: Option<Instant>,
    /// Why nothing is being counted now.
    pub problem: Option<&'static str>,
}

impl Log {
    /// The log kept in `dir`, without the days it no longer keeps.
    pub fn open(dir: Option<&Path>) -> Log {
        let mut log = Log { path: dir.map(|d| d.join("screentime.json")), ..Log::default() };
        let Some(text) = log.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) else { return log };
        match serde_json::from_str::<Days>(&text) {
            Ok(days) => log.days = days.into_iter().map(|(d, apps)| (d, apps.into_iter().map(|(app, secs)| (app, secs.saturating_mul(1000))).collect())).collect(),
            Err(e) => eprintln!("Ripple: could not read the screen time: {e}"),
        }
        let before = log.days.len();
        log.prune(Reading::now(Err("")).day);
        if log.days.len() != before { log.save() }
        log
    }

    /// Adds the time since the last reading to the app in front now. True when a figure changed.
    pub fn read(&mut self, r: Reading) -> bool {
        let passed = self.last.map_or(Duration::ZERO, |last| r.at.saturating_duration_since(last)).min(MOST);
        self.last = Some(r.at);
        let problem = std::mem::replace(&mut self.problem, r.seen.as_ref().err().copied());
        let mut changed = problem != self.problem;
        if let Ok((app, presence)) = r.seen {
            // Whatever ended before the last input had someone there.
            let input = r.at.checked_sub(presence.idle);
            let used = self.waiting.iter().take_while(|w| input.is_some_and(|i| w.0 <= i)).count();
            if used > 0 { self.count(used, r.at); self.prune(r.day) }
            if presence.locked || presence.idle >= IDLE {
                changed |= !self.waiting.is_empty();
                self.waiting.clear();
            } else if let Some(app) = app && !passed.is_zero() {
                let app = app.as_deref().map(without_site).unwrap_or_default();
                // The part before midnight is yesterday's.
                let today = passed.min(r.time);
                for (day, part) in [(r.day - 1, passed - today), (r.day, today)] {
                    if !part.is_zero() { self.waiting.push((r.at, day, app.to_string(), part)) }
                }
                changed = true;
            }
        }
        if self.unsaved.is_some_and(|since| r.at.saturating_duration_since(since) >= SAVE_EVERY) { self.save() }
        changed
    }

    /// Moves the first `n` waiting parts into the days.
    fn count(&mut self, n: usize, at: Instant) {
        for (_, day, app, part) in self.waiting.drain(..n) { *self.days.entry(day).or_default().entry(app).or_default() += part.as_millis() as u64 }
        self.unsaved.get_or_insert(at);
    }

    fn prune(&mut self, today: i64) {
        self.days.retain(|d, _| *d > today - DAYS_KEPT as i64);
        while self.days.len() > DAYS_KEPT { self.days.pop_first(); }
    }

    /// Ends counting, as Ripple quits or the user turns it off: that took input, so what waits counts.
    pub fn finish(&mut self) {
        if !self.waiting.is_empty() { self.count(self.waiting.len(), Instant::now()) }
        (self.last, self.problem) = (None, None);
        if self.unsaved.is_some() { self.save() }
    }

    /// Forgets everything, the file too.
    pub fn clear(&mut self) {
        self.days.clear();
        self.waiting.clear();
        (self.last, self.unsaved) = (None, None);
        let Some(path) = &self.path else { return };
        if let Err(e) = std::fs::remove_file(path) && e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("Ripple: could not delete the screen time: {e}");
            // Emptied then, if that works.
            self.save();
        }
    }

    fn save(&mut self) {
        self.unsaved = None;
        let Some(path) = &self.path else { return };
        let days: Days = self.days.iter().map(|(d, apps)| (*d, apps.iter().map(|(app, ms)| (app.clone(), ms / 1000)).collect())).collect();
        let saved = serde_json::to_string(&days).map_err(Into::into).and_then(|text| crate::paths::write_atomic(path, &text));
        if let Err(e) = saved { eprintln!("Ripple: could not save the screen time: {e}") }
    }

    pub fn is_empty(&self) -> bool { self.days.is_empty() && self.waiting.is_empty() }

    /// Time in front by program, over `days`.
    pub fn programs(&self, days: std::ops::RangeInclusive<i64>) -> BTreeMap<&str, Duration> {
        let mut sums = BTreeMap::new();
        let counted = self.days.range(days.clone()).flat_map(|(_, apps)| apps.iter().map(|(app, ms)| (app.as_str(), Duration::from_millis(*ms))));
        let waiting = self.waiting.iter().filter(|w| days.contains(&w.1)).map(|w| (w.2.as_str(), w.3));
        for (app, time) in counted.chain(waiting) { *sums.entry(app).or_insert(Duration::ZERO) += time }
        sums
    }

    /// Time for a scene to show.
    pub fn put(&mut self, day: i64, program: &str, secs: u64) { self.days.entry(day).or_default().insert(program.into(), secs * 1000); }
}

/// The program without the site it shows: on Wayland, Chrome and its kin class a web app's window
/// `chrome-<site or app id>-<profile>`, and which sites the user visits isn't kept.
fn without_site(program: &str) -> &str {
    let app_id = |s: &str| s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b));
    match program.split_once('-') {
        Some((browser, rest)) if rest.contains("__") || rest.split('-').next().is_some_and(app_id) => browser,
        _ => program,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: Duration = Duration::from_secs(12 * 3600);
    const DAY: i64 = 20_000;

    /// A log and a clock that moves only when told.
    struct Desk { log: Log, at: Instant, day: i64, time: Duration }

    impl Desk {
        // The clock starts well past zero, so an idle time can lie before it.
        fn new() -> Desk { Desk { log: Log::default(), at: Instant::now() + Duration::from_secs(86_400), day: DAY, time: NOON } }

        fn see(&mut self, after: f64, seen: Result<(Option<Option<String>>, Presence), &'static str>) {
            let after = Duration::from_secs_f64(after);
            self.at += after;
            self.time += after;
            self.log.read(Reading { at: self.at, day: self.day, time: self.time, seen });
        }

        /// `secs` one-second readings with `app` in front, the last input `idle` seconds before the first.
        fn leave(&mut self, app: &str, idle: u64, secs: u64) {
            for s in 0..secs { self.see(1.0, Ok((Some(Some(app.into())), Presence { idle: Duration::from_secs(idle + s), locked: false }))) }
        }

        /// The same with input all the while.
        fn using(&mut self, app: &str, secs: u64) { for _ in 0..secs { self.leave(app, 0, 1) } }

        fn secs(&self, day: i64, app: &str) -> u64 { self.log.programs(day..=day).get(app).map_or(0, Duration::as_secs) }
    }

    #[test]
    fn time_goes_to_the_app_in_front() {
        let mut d = Desk::new();
        d.using("a", 11);
        d.using("b", 5);
        d.see(1.0, Ok((None, Presence { idle: Duration::ZERO, locked: false })));
        d.using("a", 3);
        assert_eq!((d.secs(DAY, "a"), d.secs(DAY, "b")), (13, 5), "the first reading only starts the clock, and no app gets the second with none in front");
    }

    #[test]
    fn going_idle_takes_the_wait_back() {
        let mut d = Desk::new();
        d.using("a", 11);
        d.leave("a", 1, 200);
        assert_eq!(d.secs(DAY, "a"), 210, "reading something still counts");
        d.using("a", 1);
        assert_eq!(d.secs(DAY, "a"), 211, "and stays counted once there is input again");
        d.leave("a", 1, IDLE.as_secs() + 60);
        assert_eq!(d.secs(DAY, "a"), 211, "up to the last input");
        d.using("a", 10);
        assert_eq!(d.secs(DAY, "a"), 221);
    }

    #[test]
    fn a_locked_computer_counts_nothing_and_drops_the_wait_before_it() {
        let mut d = Desk::new();
        d.using("a", 11);
        d.leave("a", 1, 60);
        for s in 0..30 { d.see(1.0, Ok((Some(Some("a".into())), Presence { idle: Duration::from_secs(61 + s), locked: true }))) }
        // A password typed at the lock screen is input, and not for the app.
        d.see(1.0, Ok((Some(Some("a".into())), Presence { idle: Duration::ZERO, locked: true })));
        assert_eq!(d.secs(DAY, "a"), 10);
        d.using("a", 2);
        assert_eq!(d.secs(DAY, "a"), 12);
    }

    #[test]
    fn an_unreadable_desktop_stops_the_count_and_says_why() {
        let mut d = Desk::new();
        d.using("a", 11);
        for _ in 0..100 { d.see(1.0, Err("No")) }
        assert_eq!((d.secs(DAY, "a"), d.log.problem), (10, Some("No")));
        d.using("a", 1);
        assert_eq!((d.secs(DAY, "a"), d.log.problem), (11, None));
    }

    #[test]
    fn gaps_and_clock_changes_add_no_hours() {
        let mut d = Desk::new();
        d.using("a", 2);
        // Asleep for eight hours.
        d.see(8.0 * 3600.0, Ok((Some(Some("a".into())), Presence { idle: Duration::ZERO, locked: false })));
        assert_eq!(d.secs(DAY, "a"), 1 + MOST.as_secs());
        // The clock goes an hour on, then two days back: each second counts once, on the day it then is.
        d.time += Duration::from_secs(3600);
        d.using("a", 1);
        d.day -= 2;
        d.using("a", 1);
        assert_eq!((d.secs(DAY, "a"), d.secs(DAY - 2, "a")), (2 + MOST.as_secs(), 1));
    }

    #[test]
    fn midnight_splits_a_reading() {
        let mut d = Desk::new();
        d.using("a", 1);
        (d.day, d.time) = (DAY + 1, Duration::ZERO);
        d.time = Duration::from_secs(1);
        d.at += Duration::from_secs(4);
        d.log.read(Reading { at: d.at, day: d.day, time: d.time, seen: Ok((Some(Some("a".into())), Presence { idle: Duration::ZERO, locked: false })) });
        assert_eq!((d.secs(DAY, "a"), d.secs(DAY + 1, "a")), (3, 1));
    }

    #[test]
    fn the_file_holds_eight_days_of_seconds_is_written_now_and_then_and_goes_when_cleared() {
        let dir = std::env::temp_dir().join(format!("ripple-screentime-{}", std::process::id()));
        let file = dir.join("screentime.json");
        let today = Reading::now(Err("")).day;
        let mut d = Desk { log: Log::open(Some(&dir)), day: today, ..Desk::new() };
        d.using("a", 60);
        assert!(!file.exists(), "not each second");
        d.using("a", 5);
        assert!(file.exists(), "but within about a minute");
        d.log.finish();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!(r#"{{"{today}":{{"a":64}}}}"#));

        for back in 0..12 { d.log.put(today - back, "b", 60) }
        d.using("a", 3);
        d.log.finish();
        let log = Log::open(Some(&dir));
        assert_eq!(log.days.keys().copied().collect::<Vec<_>>(), (today - 7..=today).collect::<Vec<_>>());
        assert_eq!(log.programs(today..=today), [("a", Duration::from_secs(66)), ("b", Duration::from_secs(60))].into());

        d.log.clear();
        assert!(d.log.is_empty() && !file.exists());
        d.log.finish();
        assert!(!file.exists(), "and nothing brings it back");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_web_apps_site_is_not_kept() {
        assert_eq!(without_site("chrome-www.youtube.com__-Default"), "chrome");
        assert_eq!(without_site("msedge-agimnkijcaahngcdmfeangaknmldooml-Profile_1"), "msedge");
        assert_eq!(["google-chrome", "jetbrains-idea-ce", "org.gnome.Nautilus"].map(without_site), ["google-chrome", "jetbrains-idea-ce", "org.gnome.Nautilus"]);
        let mut d = Desk::new();
        d.using("chrome-example.com__secret-Default", 3);
        assert_eq!(d.secs(DAY, "chrome"), 2);
    }
}
