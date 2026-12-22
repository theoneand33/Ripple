//! Whether a plan's limit runs out before it resets, from the readings `limits` takes. The ones of
//! each window still open are kept in `limits.json` beside prefs.json: not in it, as settings are
//! exported and shared.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::limits::{Usage, Window};

/// Seconds a server's reset time may wander between two answers about one window. A window nobody
/// has started yet resets later in every answer, so it never gathers readings.
const WANDER: i64 = 120;
/// The share of a window (1 in this many) that must be on record before its pace says anything:
/// half an hour of 5 hours, most of a day of a week.
const ENOUGH: i64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Forecast {
    /// Too little of the window is on record.
    #[default]
    NotEnoughData,
    /// The agent gave no reset time, so there is nothing to forecast up to.
    NoReset,
    /// The limit holds until the reset, with this percent of it left then.
    Lasts { left: f32 },
    /// The limit runs out at this time (Unix seconds), before the reset.
    RunsOut { at: i64 },
    /// Nothing is left now.
    Reached,
}

/// One window's use over time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Track {
    resets: i64,
    /// (Unix seconds, percent used), oldest first. The first is the window's start at 0%, unless
    /// use fell since: then nobody knows when it was last 0%, and the track starts at the fall.
    points: Vec<(i64, f32)>,
}

impl Track {
    fn add(&mut self, at: i64, used: f32) {
        // A clock moved back leaves readings from the future.
        self.points.retain(|p| p.0 < at);
        match self.points[..] {
            // The agent gave some of the limit back. Less than a point is rounding.
            [.., (_, last)] if used < last - 1.0 => self.points = vec![(at, used)],
            // Two readings are enough to draw a level stretch.
            [.., (_, a), (_, b)] if a == used && b == used => { if let Some(last) = self.points.last_mut() { last.0 = at } }
            _ => self.points.push((at, used)),
        }
    }

    /// The percent used at a time on record, along straight lines between readings.
    fn used_at(&self, t: i64) -> f64 {
        let i = self.points.partition_point(|p| p.0 < t);
        let (Some(b), Some(a)) = (self.points.get(i), self.points.get(i.saturating_sub(1))) else { return 0.0 };
        if a.0 == b.0 { return b.1.into() }
        let share = (t - a.0) as f64 / (b.0 - a.0) as f64;
        f64::from(a.1) + share * f64::from(b.1 - a.1)
    }

    /// Carries the pace on to the reset. The time ahead is judged by as much time behind: the last
    /// hour says how the next one goes, but only days, with their nights, say how days go.
    fn forecast(&self, length: i64) -> Forecast {
        let (Some(&(first, _)), Some(&(now, used))) = (self.points.first(), self.points.last()) else { return Forecast::NotEnoughData };
        let (on_record, enough) = (now - first, (length / ENOUGH).max(1));
        if on_record < enough { return Forecast::NotEnoughData }
        let ahead = (self.resets - now).max(0);
        let behind = ahead.clamp(enough, on_record);
        let used = f64::from(used);
        let pace = ((used - self.used_at(now - behind)) / behind as f64).max(0.0);
        let at_reset = used + pace * ahead as f64;
        if at_reset <= 100.0 { Forecast::Lasts { left: (100.0 - at_reset) as f32 } }
        else { Forecast::RunsOut { at: now + ((100.0 - used) / pace) as i64 } }
    }
}

/// The readings of every window still open, by agent, account and window.
#[derive(Default)]
pub struct History {
    /// None keeps nothing on disk.
    path: Option<PathBuf>,
    tracks: BTreeMap<String, Track>,
}

impl History {
    /// The history kept in `dir`.
    pub fn open(dir: Option<&Path>) -> History {
        let mut history = History { path: dir.map(|d| d.join("limits.json")), ..History::default() };
        let Some(text) = history.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) else { return history };
        match serde_json::from_str(&text) {
            Ok(tracks) => history.tracks = tracks,
            Err(e) => eprintln!("Ripple: could not read the AI limits history: {e}"),
        }
        history
    }

    /// Records what the agents answered at `now` and puts each window's forecast in it.
    pub fn read(&mut self, usage: &mut [Usage], now: i64) {
        // Two accounts can go by one name.
        let mut seen: HashMap<String, usize> = HashMap::new();
        for agent in usage {
            let n = seen.entry(agent.name.clone()).or_default();
            *n += 1;
            for w in agent.windows.iter_mut().flatten() { w.forecast = self.window(format!("{} #{n} / {}", agent.name, w.label), w, now) }
        }
        self.tracks.retain(|_, t| t.resets > now);
        self.save();
    }

    fn window(&mut self, key: String, w: &Window, now: i64) -> Forecast {
        let forecast = match w.span {
            None => Forecast::NoReset,
            Some((starts, resets)) => {
                let fresh = || Track { resets, points: vec![(starts, 0.0)] };
                let track = self.tracks.entry(key).or_insert_with(fresh);
                // Frequent refreshes can keep an unstarted window's moving reset within WANDER.
                if starts >= now || (track.resets - resets).abs() > WANDER { *track = fresh() }
                track.resets = resets;
                track.add(now, w.used);
                track.forecast(resets - starts)
            }
        };
        if w.used >= 100.0 { Forecast::Reached } else { forecast }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let saved = serde_json::to_string(&self.tracks).map_err(Into::into).and_then(|text| crate::paths::write_atomic(path, &text));
        if let Err(e) = saved { eprintln!("Ripple: could not save the AI limits history: {e}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3600;

    /// The forecast after `readings` (hours into a window of `length` hours, percent used).
    fn after(history: &mut History, length: i64, readings: &[(f64, f32)]) -> Forecast {
        let mut last = Forecast::default();
        for (hours, used) in readings { last = read(history, "Claude Code", (0, length * HOUR), *used, (hours * HOUR as f64) as i64) }
        last
    }

    fn read(history: &mut History, name: &str, span: (i64, i64), used: f32, now: i64) -> Forecast {
        let mut usage = [Usage { name: name.into(), windows: Ok(vec![Window { label: "W".into(), used, span: Some(span), forecast: Forecast::default() }]) }];
        history.read(&mut usage, now);
        usage[0].windows.as_ref().unwrap()[0].forecast
    }

    fn fresh(length: i64, readings: &[(f64, f32)]) -> Forecast { after(&mut History::default(), length, readings) }

    #[test]
    fn one_reading_forecasts_from_the_windows_start() {
        // 40% in 2 hours is 20% an hour: 3 more hours take the 60% left exactly.
        assert_eq!(fresh(5, &[(2.0, 40.0)]), Forecast::Lasts { left: 0.0 });
        assert_eq!(fresh(5, &[(2.0, 80.0)]), Forecast::RunsOut { at: 5 * HOUR / 2 });
        assert_eq!(fresh(5, &[(2.0, 20.0)]), Forecast::Lasts { left: 50.0 });
        assert_eq!(fresh(5, &[(2.0, 0.0)]), Forecast::Lasts { left: 100.0 });
        assert_eq!(fresh(5, &[(2.0, 100.0)]), Forecast::Reached);
    }

    #[test]
    fn says_when_there_is_not_enough_data() {
        assert_eq!(fresh(5, &[(0.4, 30.0)]), Forecast::NotEnoughData);
        assert_ne!(fresh(5, &[(0.5, 30.0)]), Forecast::NotEnoughData);
        // The same half hour says nothing about a week.
        assert_eq!(fresh(168, &[(0.5, 30.0)]), Forecast::NotEnoughData);
        // Reached needs no forecast, however early.
        assert_eq!(fresh(5, &[(0.1, 100.0)]), Forecast::Reached);
        let mut usage = [Usage { name: "Codex".into(), windows: Ok(vec![Window { label: "W".into(), used: 5.0, span: None, forecast: Forecast::default() }]) }];
        History::default().read(&mut usage, HOUR);
        assert_eq!(usage[0].windows.as_ref().unwrap()[0].forecast, Forecast::NoReset);
        // A clock behind the window's start.
        assert_eq!(fresh(5, &[(-1.0, 10.0)]), Forecast::NotEnoughData);
    }

    #[test]
    fn recent_pace_counts_for_the_time_ahead() {
        // Alone, 60% in 4 hours would last. The last hour took 40%, so the next one won't.
        assert_eq!(fresh(5, &[(4.0, 60.0)]), Forecast::Lasts { left: 25.0 });
        assert_eq!(fresh(5, &[(3.0, 10.0), (4.0, 60.0)]), Forecast::RunsOut { at: 4 * HOUR + 48 * 60 });
        // A burst that ended, however many level readings follow, doesn't count on.
        assert_eq!(fresh(5, &[(1.0, 80.0), (2.0, 80.0), (3.0, 80.0), (4.0, 80.0)]), Forecast::Lasts { left: 20.0 });
        // One busy hour of a week is judged with the days before it.
        assert!(matches!(fresh(168, &[(83.0, 20.0), (84.0, 40.0)]), Forecast::Lasts { .. }));
    }

    #[test]
    fn a_reset_or_a_fall_starts_over() {
        let mut h = History::default();
        after(&mut h, 5, &[(4.0, 90.0)]);
        // The next window: only its own readings count.
        let next = (5 * HOUR, 10 * HOUR);
        assert_eq!(read(&mut h, "Claude Code", next, 3.0, 5 * HOUR + 600), Forecast::NotEnoughData);
        assert_eq!(read(&mut h, "Claude Code", next, 10.0, 7 * HOUR), Forecast::Lasts { left: 75.0 });
        // Use given back early: the window's start no longer says when it was at 0%.
        assert_eq!(read(&mut h, "Claude Code", next, 2.0, 7 * HOUR + 60), Forecast::NotEnoughData);
        assert_eq!(read(&mut h, "Claude Code", next, 52.0, 8 * HOUR + 60), Forecast::RunsOut { at: 8 * HOUR + 60 + 3456 });
    }

    #[test]
    fn small_reset_shifts_keep_the_pace_and_use_the_latest_reset() {
        let mut h = History::default();
        read(&mut h, "Codex", (0, 5 * HOUR), 40.0, 2 * HOUR);
        read(&mut h, "Codex", (90, 5 * HOUR + 90), 40.0, 3 * HOUR - 180);
        // The last 63 minutes took 20%. Another 63 minutes remain.
        assert_eq!(read(&mut h, "Codex", (180, 5 * HOUR + 180), 60.0, 4 * HOUR), Forecast::Lasts { left: 20.0 });
    }

    #[test]
    fn a_window_that_has_not_started_gathers_no_readings() {
        let mut h = History::default();
        for now in (0..=HOUR).step_by(60) {
            assert_eq!(read(&mut h, "Codex", (now, now + 5 * HOUR), 0.0, now), Forecast::NotEnoughData);
        }
    }

    #[test]
    fn accounts_with_one_name_stay_apart() {
        let mut h = History::default();
        let both = |h: &mut History, a: f32, b: f32, now: i64| {
            let usage = |used| Usage { name: "Claude Code".into(), windows: Ok(vec![Window { label: "W".into(), used, span: Some((0, 5 * HOUR)), forecast: Forecast::default() }]) };
            let mut all = [usage(a), usage(b)];
            h.read(&mut all, now);
            all.map(|u| u.windows.unwrap()[0].forecast)
        };
        both(&mut h, 80.0, 10.0, 2 * HOUR);
        assert_eq!(both(&mut h, 80.0, 10.0, 4 * HOUR), [Forecast::Lasts { left: 20.0 }, Forecast::Lasts { left: 90.0 }]);
    }

    #[test]
    fn history_survives_a_restart_without_windows_that_ended() {
        let dir = std::env::temp_dir().join(format!("ripple-forecast-{}", std::process::id()));
        after(&mut History::open(Some(&dir)), 5, &[(3.0, 10.0)]);
        // The recent pace needs the reading from before the restart.
        let mut h = History::open(Some(&dir));
        assert_eq!(after(&mut h, 5, &[(4.0, 60.0)]), Forecast::RunsOut { at: 4 * HOUR + 48 * 60 });
        h.read(&mut [], 6 * HOUR);
        assert_eq!(std::fs::read_to_string(dir.join("limits.json")).unwrap(), "{}");
        // A damaged file starts over.
        std::fs::write(dir.join("limits.json"), "{").unwrap();
        assert_eq!(after(&mut History::open(Some(&dir)), 5, &[(2.0, 20.0)]), Forecast::Lasts { left: 50.0 });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
