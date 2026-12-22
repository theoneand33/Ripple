//! Pomodoro: a focus phase, then a break (25 and 5 minutes unless set otherwise), round after
//! round, with a long break after every fourth when one is set; beside it a timer and a stopwatch. While one runs, the compact Island shows it beside a ring, as a live activity.

use rune::tok::TextStyle;
use rune::{El, TextEdit, col, el, icon, row, text};

use super::{accent, chip, chip_button, clip, field, ring, tinted, tool};
use crate::config::Config;
use crate::icons;
use crate::island::Island;

/// Focus rounds between long breaks.
const LONG_BREAK_EVERY: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase { Focus, Break, LongBreak }

impl Phase {
    fn name(self) -> &'static str { match self { Phase::Focus => "Focus", Phase::Break => "Break", Phase::LongBreak => "Long break" } }

    fn color(self) -> rune::Color { if self == Phase::Focus { accent::orange() } else { accent::green() } }
}

/// How long each phase lasts, in seconds; never 0. No `long` means every break is the short one.
#[derive(Clone, Copy)]
pub struct Lengths { focus: f64, rest: f64, long: Option<f64> }

impl Lengths {
    pub fn of(cfg: &Config) -> Lengths {
        let secs = |minutes: u32| f64::from(minutes) * 60.0;
        Lengths { focus: secs(cfg.pomodoro_focus.max(1)), rest: secs(cfg.pomodoro_break.max(1)), long: (cfg.pomodoro_long_break > 0).then(|| secs(cfg.pomodoro_long_break)) }
    }

    /// The phase that runs when `phase` is due, and its length: a long break with none set is a short one.
    fn enter(self, phase: Phase) -> (Phase, f64) {
        match (phase, self.long) {
            (Phase::Focus, _) => (phase, self.focus),
            (Phase::LongBreak, Some(long)) => (phase, long),
            _ => (Phase::Break, self.rest),
        }
    }
}

/// Which of the tab's clocks shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Clock {
    #[default]
    Pomodoro,
    Timer,
    Stopwatch,
}

pub struct Pomodoro {
    pub clock: Clock,
    pub timer: Timer,
    pub stopwatch: Stopwatch,
    /// What the next phases last.
    lengths: Lengths,
    pub phase: Phase,
    /// What this phase lasts: a change in Settings leaves one under way alone.
    length: f64,
    /// Seconds left, as of the last tick.
    pub left: f64,
    /// When the phase ends, in wall-clock seconds; None while paused.
    pub ends: Option<f64>,
    /// Focus phases finished.
    pub rounds: u32,
    /// A phase or the timer ran out since `Island::chime_due` last looked.
    ended: bool,
}

/// "4:05", or "1:02:03" past an hour.
pub(super) fn clock_label(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Pauses a countdown ending at `ends`, keeping what is `left`, or runs it on from `left`.
fn run_or_pause(ends: &mut Option<f64>, left: &mut f64, now: f64) {
    *ends = match *ends { Some(at) => { *left = (at - now).max(0.0); None } None => Some(now + *left) };
}

/// A countdown of `length` seconds. Once it runs out it has `rung` until reset or seen.
pub struct Timer {
    pub length: f64,
    pub left: f64,
    pub ends: Option<f64>,
    pub rung: bool,
    /// What it is for ("pasta"), as typed; empty for none.
    pub name: TextEdit,
}

impl Default for Timer {
    fn default() -> Self { Timer { length: 5.0 * 60.0, left: 5.0 * 60.0, ends: None, rung: false, name: TextEdit::new("") } }
}

/// The most of a timer's name the compact Island shows, in characters.
const NAME: usize = 16;

impl Timer {
    pub fn label(&self) -> String { if self.rung { "Done".into() } else { clock_label(self.left.ceil()) } }

    /// What the compact Island shows: "pasta 4:12", then "pasta done"; the time alone with no name.
    fn named_label(&self, named: bool) -> String {
        match self.name.text.trim() {
            name if name.is_empty() || !named => self.label(),
            name => format!("{} {}", clip(name, NAME), if self.rung { "done".into() } else { self.label() }),
        }
    }

    /// What a screen reader hears for it.
    fn spoken(&self, named: bool) -> String {
        let name = match self.name.text.trim() { name if name.is_empty() || !named => "Timer".to_string(), name => format!("{name} timer") };
        if self.rung { format!("{name} done") } else { format!("{name}, {} left", self.label()) }
    }

    pub fn percent(&self) -> f32 { ((1.0 - self.left / self.length) * 100.0).clamp(0.0, 100.0) as f32 }

    pub fn toggle(&mut self, now: f64) {
        if self.left <= 0.0 { self.reset() }
        run_or_pause(&mut self.ends, &mut self.left, now);
    }

    /// Picks a length; a running timer starts over on it.
    pub fn set(&mut self, minutes: f64, now: f64) {
        (self.length, self.left, self.rung) = (minutes * 60.0, minutes * 60.0, false);
        if self.ends.is_some() { self.ends = Some(now + self.left) }
    }

    pub fn reset(&mut self) { (self.left, self.ends, self.rung) = (self.length, None, false) }

    fn tick(&mut self, now: f64) -> bool {
        let Some(ends) = self.ends.filter(|_| now.is_finite()) else { return false };
        if now >= ends { (self.left, self.ends, self.rung) = (0.0, None, true) } else { self.left = ends - now }
        true
    }
}

/// Counts up from when it started, less its pauses.
#[derive(Default)]
pub struct Stopwatch {
    pub elapsed: f64,
    /// The wall clock when it would have started, had it never paused; None while paused.
    pub since: Option<f64>,
}

impl Stopwatch {
    pub fn label(&self) -> String { clock_label(self.elapsed) }

    /// The seconds hand: the ring goes round once a minute.
    pub fn percent(&self) -> f32 { (self.elapsed % 60.0 / 60.0 * 100.0) as f32 }

    pub fn toggle(&mut self, now: f64) {
        self.since = match self.since { Some(since) => { self.elapsed = now - since; None } None => Some(now - self.elapsed) };
    }

    pub fn reset(&mut self) { *self = Stopwatch::default() }

    fn tick(&mut self, now: f64) -> bool {
        let Some(since) = self.since.filter(|_| now.is_finite()) else { return false };
        // A wall clock set back would run it backwards: hold its time and count on from there.
        if now - since < self.elapsed { self.since = Some(now - self.elapsed) } else { self.elapsed = now - since }
        true
    }
}

impl Pomodoro {
    pub fn new(lengths: Lengths) -> Pomodoro {
        Pomodoro { clock: Clock::default(), timer: Timer::default(), stopwatch: Stopwatch::default(), lengths, phase: Phase::Focus, length: lengths.focus, left: lengths.focus, ends: None, rounds: 0, ended: false }
    }

    /// Takes on new lengths: from the next phase, or now for one not started.
    pub fn set_lengths(&mut self, lengths: Lengths) {
        self.lengths = lengths;
        if self.ends.is_none() && self.left == self.length { self.enter(self.phase) }
    }

    /// Puts a whole phase on the clock.
    pub fn enter(&mut self, phase: Phase) {
        (self.phase, self.length) = self.lengths.enter(phase);
        self.left = self.length;
    }

    pub fn running(&self) -> bool { self.ends.is_some() }

    /// A clock the compact Island shows: one running, or a timer that has rung.
    pub fn active(&self) -> bool { self.running() || self.timer.ends.is_some() || self.timer.rung || self.stopwatch.since.is_some() }

    /// The time the live activity shows; `named` with the timer's label.
    pub fn live_label(&self, named: bool) -> String { shown(self, named).time }

    /// Ticks every clock; false while none runs.
    pub fn tick_all(&mut self, now: f64) -> bool {
        let timing = self.timer.ends.is_some();
        let ran = self.tick(now) | self.timer.tick(now) | self.stopwatch.tick(now);
        self.ended |= timing && self.timer.rung;
        ran
    }

    /// Elapsed share of the phase, for the ring.
    pub fn percent(&self) -> u8 { ((1.0 - self.left / self.length) * 100.0).clamp(0.0, 100.0) as u8 }

    pub fn label(&self) -> String { clock_label(self.left.ceil()) }

    /// Pausing keeps the time since the last tick off the clock.
    pub fn toggle(&mut self, now: f64) { run_or_pause(&mut self.ends, &mut self.left, now) }

    pub fn reset(&mut self) {
        self.ends = None;
        self.enter(Phase::Focus);
    }

    /// A skipped focus phase is not a finished round, so only a short break follows it.
    pub fn skip(&mut self, now: f64) {
        self.enter(if self.phase == Phase::Focus { Phase::Break } else { Phase::Focus });
        if self.ends.is_some() { self.ends = Some(now + self.left) }
    }

    /// Counts down; a phase that ends starts the next one. False while paused.
    pub fn tick(&mut self, now: f64) -> bool {
        let Some(mut ends) = self.ends.filter(|_| now.is_finite()) else { return false };
        while now >= ends {
            self.ended = true;
            if self.phase == Phase::Focus {
                self.rounds += 1;
                self.enter(if self.rounds.is_multiple_of(LONG_BREAK_EVERY) { Phase::LongBreak } else { Phase::Break });
            } else {
                self.enter(Phase::Focus);
            }
            ends += self.length;
        }
        (self.ends, self.left) = (Some(ends), ends - now);
        true
    }
}

impl Island {
    /// Once for each end of a phase or the timer: whether it sounds. One that ends while it's
    /// quiet stays silent, not late.
    pub fn chime_due(&mut self) -> bool { std::mem::take(&mut self.pomodoro.ended) && self.cfg.timer_sound && !self.quiet() }
}

/// The compact Island's live activity: the Pomodoro, else the timer, else the stopwatch, as a
/// ring and its time; `named` with the timer's label.
pub fn live(p: &Pomodoro, named: bool, style: TextStyle) -> El {
    let c = shown(p, named);
    row().key(c.key).role("img").label(c.spoken).gap(6.0).center_y()
        .child(ring(18.0, c.percent, c.tint, icon(c.glyph, 10.0).color(c.tint)))
        .child(text(c.time).font(style.features("'tnum' 1")).color(c.tint).a11y_hidden())
}

/// The clock the compact Island shows.
struct Shown {
    key: &'static str,
    glyph: &'static rune::Icon,
    tint: rune::Color,
    percent: f32,
    time: String,
    spoken: String,
}

/// The Pomodoro, else the timer, by its label if `named`, else the stopwatch.
fn shown(p: &Pomodoro, named: bool) -> Shown {
    if p.running() {
        let time = p.label();
        Shown { key: "pomodoro", glyph: if p.phase == Phase::Focus { &icons::TIMER } else { &icons::COFFEE }, tint: p.phase.color(), percent: f32::from(p.percent()), spoken: format!("{}, {time} left", p.phase.name()), time }
    } else if p.timer.ends.is_some() || p.timer.rung {
        Shown { key: "timer", glyph: &icons::TIMER, tint: if p.timer.rung { accent::red() } else { accent::teal() }, percent: p.timer.percent(), spoken: p.timer.spoken(named), time: p.timer.named_label(named) }
    } else {
        let time = p.stopwatch.label();
        Shown { key: "stopwatch", glyph: &icons::TIMER, tint: accent::indigo(), percent: p.stopwatch.percent(), spoken: format!("Stopwatch, {time}"), time }
    }
}

/// A chip that picks one of the tab's clocks.
fn clock_chip(s: &Island, clock: Clock, label: &str, tint: rune::Color) -> El {
    chip_button(s, &format!("clock-{label}"), label, tint, s.pomodoro.clock == clock).role("button").label(label)
        .checked(s.pomodoro.clock == clock).on_press(move |s: &mut Island| s.pomodoro.clock = clock)
}

/// The timer or the stopwatch: the live activity's ring, large, with its time inside.
fn dial(s: &Island, key: &str, percent: f32, tint: rune::Color, label: String) -> El {
    ring(104.0, percent, tint, text(label).key(format!("{key}-time")).font(s.cfg.font(22.0, 700.0).features("'tnum' 1")).color(tint))
}

fn timer_view(s: &Island) -> El {
    let t = &s.pomodoro.timer;
    let tint = if t.rung { accent::red() } else { accent::teal() };
    let mut presets = row().key("timer-presets").gap(6.0);
    for m in [1.0, 5.0, 10.0, 15.0, 30.0] {
        presets = presets.child(chip_button(s, &format!("timer-{m}"), &format!("{m}m"), tint, t.length == m * 60.0)
            .role("button").label(format!("{m} minutes"))
            .on_press(move |s: &mut Island| s.pomodoro.timer.set(m, crate::date::wall())));
    }
    row().key("timer").w_full().gap(18.0).center_y()
        .child(dial(s, "timer", t.percent(), tint, t.label()))
        .child(col().grow(1.0).min_w(0.0).gap(10.0)
            .child(row().w_full().child(if s.cfg.presenting {
                text(crate::privacy::hidden("Label")).key("timer-name").font(s.cfg.font(13.0, 500.0)).color(s.cfg.text().alpha(0.55 * s.cfg.text().a))
            } else { field(s, "timer-name", &t.name, "Label (optional)", |s: &mut Island| &mut s.pomodoro.timer.name, |_, tx| tx.blur()) }))
            .child(presets).child(row().gap(10.0).center_y()
            .child(tinted(s, "timer-start", if t.ends.is_some() { "Pause" } else { "Start" }, tint)
                .on_press(|s: &mut Island| s.pomodoro.timer.toggle(crate::date::wall())))
            .child(tool(s, "timer-reset", &icons::ROTATE_CCW, "Reset").on_press(|s: &mut Island| s.pomodoro.timer.reset()))))
}

fn stopwatch_view(s: &Island) -> El {
    let w = &s.pomodoro.stopwatch;
    let tint = accent::indigo();
    row().key("stopwatch").w_full().gap(18.0).center_y()
        .child(dial(s, "stopwatch", w.percent(), tint, w.label()))
        .child(row().gap(10.0).center_y()
            .child(tinted(s, "stopwatch-start", if w.since.is_some() { "Pause" } else { "Start" }, tint)
                .on_press(|s: &mut Island| s.pomodoro.stopwatch.toggle(crate::date::wall())))
            .child(tool(s, "stopwatch-reset", &icons::ROTATE_CCW, "Reset").on_press(|s: &mut Island| s.pomodoro.stopwatch.reset())))
}

/// The ring alone, for the bubble beside the compact Island while music has the Island.
pub fn bubble(p: &Pomodoro, named: bool, size: f32) -> El {
    let c = shown(p, named);
    el().role("img").label(c.spoken).child(ring(size, c.percent, c.tint, icon(c.glyph, size / 2.0).color(c.tint)))
}

pub fn view(s: &Island) -> El {
    let clocks = row().key("clocks").w_full().gap(6.0)
        .child(clock_chip(s, Clock::Pomodoro, "Pomodoro", accent::orange()))
        .child(clock_chip(s, Clock::Timer, "Timer", accent::teal()))
        .child(clock_chip(s, Clock::Stopwatch, "Stopwatch", accent::indigo()));
    let root = col().key("clock").w_full().h_full().px(20.0).pt(14.0).pb(14.0).gap(14.0).child(clocks);
    match s.pomodoro.clock {
        Clock::Pomodoro => root.child(pomodoro_view(s)),
        Clock::Timer => root.child(timer_view(s)),
        Clock::Stopwatch => root.child(stopwatch_view(s)),
    }
}

fn pomodoro_view(s: &Island) -> El {
    let fg = s.cfg.text();
    let p = &s.pomodoro;
    let color = p.phase.color();
    let focus = p.phase == Phase::Focus;
    let header = row().key("pomodoro-phases").w_full().center_y().justify_between()
        .child(chip(s, "pomodoro-focus", "Focus", accent::orange(), focus))
        .child(text(format!("{} {} done", p.rounds, if p.rounds == 1 { "round" } else { "rounds" }))
            .font(s.cfg.font(12.0, 500.0)).color(fg.alpha(0.5 * fg.a)))
        .child(chip(s, "pomodoro-break", if focus { Phase::Break } else { p.phase }.name(), accent::green(), !focus));
    // A ruler of the phase: lit ticks are the time left, the brightest one is now.
    const TICKS: usize = 36;
    let lit = ((p.left / p.length) * TICKS as f64).ceil() as usize;
    let mut ruler = row().key("pomodoro-ruler").role("img").label(format!("{}, {} left", p.phase.name(), p.label()))
        .w_full().h(26.0).center_y().justify_between();
    for i in 0..TICKS {
        let tone = if i + 1 == lit { fg } else if i < lit { color.alpha(0.35 + 0.65 * (i + 1) as f32 / lit as f32) } else { color.alpha(0.18) };
        ruler = ruler.child(el().w(3.0).h(if i % 6 == 0 { 26.0 } else { 20.0 }).radius(1.5).fill(tone).a11y_hidden());
    }
    let controls = row().key("pomodoro-controls").w_full().gap(10.0).center_y()
        .child(tinted(s, "pomodoro-start", if p.running() { "Pause" } else { "Start Timer" }, color)
            .on_press(|s: &mut Island| s.pomodoro.toggle(crate::date::wall())))
        .child(tool(s, "pomodoro-reset", &icons::ROTATE_CCW, "Reset").on_press(|s: &mut Island| s.pomodoro.reset()))
        .child(tool(s, "pomodoro-skip", &icons::SKIP_FORWARD, "Skip").on_press(|s: &mut Island| s.pomodoro.skip(crate::date::wall())))
        .child(el().grow(1.0))
        .child(text(p.label()).key("pomodoro-time").font(s.cfg.font(40.0, 700.0).lh(44.0).features("'tnum' 1")).color(color).a11y_hidden());
    col().key("pomodoro").w_full().gap(14.0).child(header).child(ruler).child(controls)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOCUS: f64 = 25.0 * 60.0;

    fn pomodoro(focus: u32, rest: u32) -> Pomodoro { Pomodoro::new(Lengths::of(&Config { pomodoro_focus: focus, pomodoro_break: rest, ..Config::default() })) }

    #[test]
    fn new_lengths_wait_for_a_phase_under_way() {
        let lengths = |focus, rest| pomodoro(focus, rest).lengths;
        let mut p = Pomodoro::new(Lengths::of(&Config::default()));
        assert_eq!(p.label(), "25:00");
        p.set_lengths(lengths(50, 10));
        assert_eq!(p.label(), "50:00", "not started: changes at once");
        p.toggle(0.0);
        p.tick(1500.0);
        p.set_lengths(lengths(20, 3));
        assert_eq!((p.label(), p.percent()), ("25:00".into(), 50), "running: this phase keeps its length");
        p.toggle(1500.0);
        p.set_lengths(lengths(20, 2));
        assert_eq!(p.label(), "25:00", "paused too");
        p.toggle(1500.0);
        p.tick(3000.0);
        assert!(p.phase == Phase::Break && p.label() == "2:00", "the next phase takes the new one");
        p.tick(3120.0);
        assert!(p.phase == Phase::Focus && p.label() == "20:00");
    }

    #[test]
    fn a_phase_or_timer_that_ends_chimes_once_unless_quiet_or_off() {
        let mut s = Island::new(crate::config::Store::memory(Config { quiet_from: 0, quiet_to: 24, ..Config::default() }), Vec::new());
        s.pomodoro.toggle(0.0);
        s.pomodoro.tick_all(60.0);
        assert!(!s.chime_due(), "still running");
        s.pomodoro.tick_all(FOCUS);
        assert!(s.chime_due() && !s.chime_due(), "focus ended");
        s.pomodoro.skip(FOCUS);
        s.pomodoro.tick_all(FOCUS + 1.0);
        assert!(!s.chime_due(), "skipped by hand");
        s.pomodoro.reset();
        let ring = |s: &mut Island| { s.pomodoro.timer.reset(); s.pomodoro.timer.toggle(0.0); s.pomodoro.tick_all(3600.0); };
        ring(&mut s);
        assert!(s.chime_due(), "the timer rang");
        s.pomodoro.tick_all(3601.0);
        assert!(!s.chime_due(), "still rung, already heard");
        s.cfg.quiet_hours = true;
        ring(&mut s);
        assert!(!s.chime_due(), "quiet hours");
        s.cfg.quiet_hours = false;
        assert!(!s.chime_due(), "not once they end either");
        s.cfg.timer_sound = false;
        ring(&mut s);
        assert!(!s.chime_due(), "turned off");
    }

    #[test]
    fn resetting_the_pomodoro_leaves_the_timer_running() {
        let mut p = pomodoro(25, 5);
        p.timer.toggle(0.0);
        p.toggle(0.0);
        p.reset();
        assert!(!p.running() && p.timer.ends.is_some());
    }

    #[test]
    fn a_named_timer_says_its_name_while_it_runs_and_once_it_ends() {
        let mut p = pomodoro(25, 5);
        p.timer.name.replace_text(" pasta ");
        p.timer.set(1.0, 0.0);
        p.timer.toggle(0.0);
        p.tick_all(30.0);
        assert_eq!((p.live_label(true).as_str(), shown(&p, true).spoken.as_str()), ("pasta 0:30", "pasta timer, 0:30 left"));
        p.tick_all(61.0);
        assert_eq!((p.live_label(true).as_str(), shown(&p, true).spoken.as_str()), ("pasta done", "pasta timer done"));
        p.timer.reset();
        assert_eq!(p.timer.name.text, " pasta ", "kept for the next time");
        p.timer.name.replace_text("the slow-roasted tomatoes");
        p.timer.toggle(0.0);
        assert_eq!(p.live_label(true), "the slow-roaste… 1:00", "a long name is cut on the compact Island");
        p.timer.name.replace_text("  ");
        assert_eq!((p.live_label(true).as_str(), shown(&p, true).spoken.as_str()), ("1:00", "Timer, 1:00 left"));
    }

    #[test]
    fn phases_alternate_and_count_rounds() {
        let mut p = pomodoro(25, 5);
        assert!(!p.tick(10.0));
        p.toggle(0.0);
        assert!(p.tick(60.0));
        assert_eq!(p.label(), "24:00");
        // Past focus and into the break.
        p.tick(FOCUS + 60.0);
        assert!(p.phase == Phase::Break && p.rounds == 1 && p.label() == "4:00");
        // A pause between ticks keeps the part second already gone.
        let mut q = pomodoro(25, 5);
        q.toggle(0.0);
        q.toggle(0.5);
        assert_eq!(q.left, FOCUS - 0.5);
        // Paused, the time holds.
        p.toggle(FOCUS + 60.0);
        assert!(!p.tick(FOCUS + 600.0) && p.label() == "4:00");
        p.skip(0.0);
        assert!(p.phase == Phase::Focus && p.left == FOCUS && p.rounds == 1);
        p.skip(0.0);
        assert!(p.phase == Phase::Break && p.rounds == 1);
        p.skip(0.0);
        p.reset();
        assert!(p.rounds == 1 && p.phase == Phase::Focus && !p.running());
    }

    #[test]
    fn every_fourth_round_ends_in_a_long_break_once_one_is_set() {
        let cfg = Config { pomodoro_long_break: 15, ..Config::default() };
        // The breaks after rounds 1 to 8, each read a second in.
        let breaks = |lengths: Lengths| {
            let mut p = Pomodoro::new(lengths);
            p.toggle(0.0);
            let mut now = 0.0;
            (0..8).map(|_| {
                now += p.left + 1.0;
                p.tick(now);
                let rest = (p.phase, p.length);
                now += p.left + 1.0;
                p.tick(now);
                assert_eq!(p.phase, Phase::Focus);
                rest
            }).collect::<Vec<_>>()
        };
        let (short, long) = ((Phase::Break, 300.0), (Phase::LongBreak, 900.0));
        assert_eq!(breaks(Lengths::of(&cfg)), [short, short, short, long, short, short, short, long]);
        assert_eq!(breaks(Lengths::of(&Config::default())), [short; 8], "off by default");

        let mut p = Pomodoro::new(Lengths::of(&cfg));
        p.rounds = 4;
        p.skip(0.0);
        assert_eq!(p.phase, Phase::Break, "a skipped round earns no second long break");
        // Asleep through three whole rounds and into the fourth's long break.
        let mut p = Pomodoro::new(Lengths::of(&cfg));
        p.toggle(0.0);
        p.tick(4.0 * FOCUS + 3.0 * 300.0 + 60.0);
        assert_eq!((p.phase, p.label()), (Phase::LongBreak, "14:00".into()));
        // Turned off: the one under way runs on, one not started turns short.
        p.set_lengths(Lengths::of(&Config::default()));
        assert_eq!(p.phase, Phase::LongBreak);
        p.reset();
        p.set_lengths(Lengths::of(&cfg));
        p.enter(Phase::LongBreak);
        p.set_lengths(Lengths::of(&Config::default()));
        assert_eq!((p.phase, p.left), short);
    }

    #[test]
    fn the_timer_rings_once_and_the_stopwatch_keeps_its_pauses() {
        let mut p = pomodoro(25, 5);
        assert!(!p.active() && !p.tick_all(1.0));
        p.timer.set(1.0, 0.0);
        p.timer.toggle(0.0);
        assert!(p.tick_all(30.0) && p.active() && p.live_label(true) == "0:30");
        p.tick_all(61.0);
        assert!(p.timer.rung && p.timer.ends.is_none() && p.live_label(true) == "Done" && p.active());
        // Starting a rung timer starts it afresh.
        p.timer.toggle(100.0);
        assert!(!p.timer.rung && p.timer.left == 60.0);
        p.timer.reset();
        p.stopwatch.toggle(10.0);
        p.tick_all(20.0);
        p.stopwatch.toggle(25.0);
        p.stopwatch.toggle(100.0);
        p.tick_all(105.0);
        assert_eq!((p.stopwatch.elapsed, p.live_label(true)), (20.0, "0:20".to_string()));
        // The clock set back an hour: the stopwatch holds, then counts on.
        p.tick_all(105.0 - 3600.0);
        p.tick_all(110.0 - 3600.0);
        assert_eq!(p.stopwatch.elapsed, 25.0);
        p.stopwatch.elapsed = 3723.0;
        assert_eq!(p.stopwatch.label(), "1:02:03");
    }
}
