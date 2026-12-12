//! iCalendar text: reading and writing the to-dos and events Ripple keeps as one line of text
//! each (`task::Task`, and `YYYY-MM-DD [HH:MM ]title` plus its `Schedule` for events), and
//! editing a calendar object in place so what Ripple doesn't show survives.

use std::fmt;

use crate::date::{add_days, days_from_civil, parse_ymd};

type Date = (i32, u32, u32);
use crate::task::{Every, Task};

/// The calendar object with its first `comp`'s properties named in `drop` taken out and `add`
/// put in. Alarms and everything else stay as they were.
fn rewrite(ics: &str, comp: &str, drop: &[&str], add: &[String]) -> String {
    let (begin, end) = (format!("BEGIN:{comp}"), format!("END:{comp}"));
    let (mut out, mut inside, mut nested, mut done) = (String::new(), false, 0, false);
    for line in unfold(ics).lines() {
        let upper = line.to_ascii_uppercase();
        if !done && upper == begin { inside = true }
        else if inside && upper == end {
            for a in add { out += a; out += "\r\n" }
            (inside, done) = (false, true);
        }
        else if inside && upper.starts_with("BEGIN:") { nested += 1 }
        // A stray END closes nothing, as in `props`.
        else if inside && upper.starts_with("END:") { nested = (nested - 1).max(0) }
        else if inside && nested == 0 && drop.iter().any(|d| upper.split([':', ';']).next() == Some(d)) { continue }
        out += line;
        out += "\r\n";
    }
    out
}

/// The first `comp`'s own properties, outside its alarms and other nested blocks:
/// (name in upper case, parameters, value).
fn props(ics: &str, comp: &str) -> Vec<(String, String, String)> {
    let (begin, end) = (format!("BEGIN:{comp}"), format!("END:{comp}"));
    let (mut inside, mut nested, mut out) = (false, 0, Vec::new());
    for line in unfold(ics).lines() {
        let upper = line.to_ascii_uppercase();
        if !inside { inside = upper == begin; continue }
        if upper == end { break }
        if upper.starts_with("BEGIN:") { nested += 1; continue }
        // A stray END closes nothing, so it doesn't hide the properties after it.
        if upper.starts_with("END:") { nested = (nested - 1).max(0); continue }
        let Some((head, value)) = line.split_once(':').filter(|_| nested == 0) else { continue };
        let (name, params) = head.split_once(';').unwrap_or((head, ""));
        out.push((name.to_ascii_uppercase(), params.to_string(), value.to_string()));
    }
    out
}

/// A property of the first `comp`, outside its alarms: (parameters, value).
fn property(ics: &str, comp: &str, name: &str) -> Option<(String, String)> {
    props(ics, comp).into_iter().find(|p| p.0.eq_ignore_ascii_case(name)).map(|(_, params, value)| (params, value))
}

/// Minutes since 1970 on this clock, as `ics_time` reads a value.
fn minutes(((y, m, d), time): ((i32, u32, u32), Option<(u32, u32)>)) -> i64 {
    let (h, min) = time.unwrap_or((0, 0));
    days_from_civil(y, m, d) * 1440 + i64::from(h * 60 + min)
}

/// Minutes since 1970 on this clock as UTC minutes, at that moment's offset.
fn to_utc(local: i64) -> i64 {
    let offset = |m: i64| i64::from(rune::time::LocalTime::at(m * 60_000).offset) / 60;
    local - offset(local - offset(local))
}

/// A DATE (`all_day`) or local DATE-TIME value at `at` minutes since 1970.
fn ics_value(at: i64, all_day: bool) -> String {
    let t = rune::time::LocalTime::at_offset(at * 60_000, 0);
    if all_day { format!("{:04}{:02}{:02}", t.year, t.month, t.day) } else { format!("{:04}{:02}{:02}T{:02}{:02}00", t.year, t.month, t.day, t.hour, t.minute) }
}

/// An event's object with its text's edit made: the title, or the day and time. A moved event
/// keeps its length and time zone.
pub(crate) fn edited_event(ics: &str, text: &str) -> Option<String> {
    let old = event(ics)?;
    let ((oday, otitle), (day, title)) = (event_day(&old)?, event_day(text)?);
    let ((mut otime, mut osummary), (mut time, mut summary)) = (leading_time(otitle), leading_time(title));
    let start = property(ics, "VEVENT", "DTSTART")?;
    let old_start = ics_time(&start.1)?;
    // An all-day event whose title starts with a time: that time is its title's, not its start.
    if old_start.1.is_none() && otime.is_some() && otime == time { (otime, osummary, time, summary) = (None, otitle, None, title) }
    let (mut drop, mut add) = (Vec::new(), Vec::new());
    if osummary != summary { drop.push("SUMMARY"); add.push(format!("SUMMARY:{}", escape_text(summary))) }
    if (oday, otime) != (day, time) {
        // Ripple shows a series once, on its first day: moving that would move every occurrence.
        if property(ics, "VEVENT", "RRULE").is_some() || property(ics, "VEVENT", "RECURRENCE-ID").is_some() { return None }
        let length = length(ics, old_start);
        let timed = time.is_some() && otime.is_some();
        let tz = start.0.split(';').find(|p| p.to_ascii_uppercase().starts_with("TZID=")).filter(|_| timed && !start.1.ends_with('Z'));
        let params = tz.map_or(String::new(), |tz| format!(";{tz}"));
        // A UTC time stays UTC; others are written on this clock.
        let utc = timed && start.1.trim().ends_with('Z');
        let value = |local: i64| if utc { format!("{}Z", ics_value(to_utc(local), false)) } else { ics_value(local, false) };
        let at = minutes((day, time));
        drop.extend(["DTSTART", "DTEND", "DURATION"]);
        match time {
            Some(_) => {
                add.push(format!("DTSTART{params}:{}", value(at)));
                // Timed to timed keeps its length; an all-day event made timed has none, as new ones.
                if let Some(len) = length.filter(|_| otime.is_some()) { add.push(format!("DTEND{params}:{}", value(at + len))) }
            }
            None => {
                let days = length.filter(|_| otime.is_none()).map_or(1, |l| (l / 1440).max(1));
                add.push(format!("DTSTART;VALUE=DATE:{}", ics_value(at, true)));
                add.push(format!("DTEND;VALUE=DATE:{}", ics_value(at + days * 1440, true)));
            }
        }
    }
    Some(rewrite(ics, "VEVENT", &drop, &add))
}

/// An event's length in minutes from its `start`: DTEND, or DURATION's days and hours; an
/// all-day event without either lasts a day.
fn length(ics: &str, start: ((i32, u32, u32), Option<(u32, u32)>)) -> Option<i64> {
    property(ics, "VEVENT", "DTEND").and_then(|(_, v)| Some(minutes(ics_time(&v)?) - minutes(start)))
        .or_else(|| property(ics, "VEVENT", "DURATION").and_then(|(_, v)| duration(&v)))
        .or(start.1.is_none().then_some(1440))
}

/// A DURATION's length in minutes: weeks, days, hours and minutes (`P1DT2H`, `PT45M`).
fn duration(v: &str) -> Option<i64> {
    let v = v.trim().strip_prefix('P')?;
    let (mut total, mut n) = (0i64, 0i64);
    for c in v.chars() {
        match c {
            '0'..='9' => n = n * 10 + i64::from(c as u8 - b'0'),
            'W' => { total += n * 10_080; n = 0 }
            'D' => { total += n * 1440; n = 0 }
            'H' => { total += n * 60; n = 0 }
            'M' => { total += n; n = 0 }
            'T' | 'S' => n = 0,
            _ => return None,
        }
    }
    Some(total)
}

/// A to-do's object with its text's edit made: only the parts that changed are written.
/// `today` reads the `today` and `tomorrow` a hand-edited task may hold.
pub(crate) fn edited_task(ics: &str, text: &str, today: (i32, u32, u32)) -> Option<String> {
    let (old, new) = (Task::parse(&open_task(ics)?, today), Task::parse(text, today));
    let fresh = new_task("", text, "", today);
    let line = |name: &str| fresh.lines().find(|l| l.split([':', ';']).next() == Some(name)).map(str::to_string);
    let (mut drop, mut add) = (Vec::new(), Vec::new());
    // A remote edit can leave a stale month day that open_task ignores.
    // Clear it on rescheduling so it cannot apply to a later short month.
    let rescheduled = old.due != new.due || old.every != new.every;
    for (name, changed) in [
        ("SUMMARY", old.title != new.title), ("PRIORITY", old.priority != new.priority),
        ("DUE", old.due != new.due), ("RRULE", old.every != new.every),
        ("X-RIPPLE-MONTH-DAY", rescheduled || old.month_day != new.month_day),
    ] {
        if !changed { continue }
        drop.push(name);
        add.extend(line(name));
    }
    Some(rewrite(ics, "VTODO", &drop, &add))
}

/// iCalendar lines with their folds joined.
fn unfold(ics: &str) -> String { ics.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "") }

/// The calendar object's to-do as a task.s text (`task::Task`), unless it is done.
pub(crate) fn open_task(ics: &str) -> Option<String> {
    let (mut summary, mut open) = (None, true);
    let mut task = Task::default();
    for (name, _, value) in props(ics, "VTODO") {
        let value = value.as_str();
        match name.as_str() {
            "SUMMARY" => summary = Some(unescape_text(value)),
            "STATUS" => open &= !matches!(value.trim().to_ascii_uppercase().as_str(), "COMPLETED" | "CANCELLED"),
            "COMPLETED" => open = false,
            // 1-4 high, 5 medium, 6-9 low; 0 none (RFC 5545 3.8.1.9).
            "PRIORITY" => task.priority = match value.trim().parse::<u8>() { Ok(1..=4) => 3, Ok(5) => 2, Ok(6..=9) => 1, _ => 0 },
            "DUE" => task.due = ics_time(value),
            "X-RIPPLE-MONTH-DAY" => task.month_day = value.trim().parse().ok(),
            "RRULE" => task.every = Some(simple_rule(value).unwrap_or(Every::Custom)),
            _ => {}
        }
    }
    task.title = summary.filter(|_| open)?;
    Some(task.to_string())
}

/// A repeat rule as Ripple's daily, weekly or monthly, when it is only that (plus a week start or
/// an interval of 1); anything more is `Every::Custom`, which Ripple leaves to Nextcloud.
fn simple_rule(rule: &str) -> Option<Every> {
    let mut every = None;
    for part in rule.split(';').map(|p| p.trim().to_ascii_uppercase()) {
        match part.as_str() {
            "FREQ=DAILY" => every = Some(Every::Day),
            "FREQ=WEEKLY" => every = Some(Every::Week),
            "FREQ=MONTHLY" => every = Some(Every::Month),
            "INTERVAL=1" | "" => {}
            p if p.starts_with("WKST=") => {}
            _ => return None,
        }
    }
    every
}

/// A DATE or DATE-TIME value: its day, and its time on this clock. UTC moves to this clock; a
/// TZID time is taken as written, as it is usually this zone.
fn ics_time(value: &str) -> Option<((i32, u32, u32), Option<(u32, u32)>)> {
    let value = value.trim();
    let num = |from: usize, to: usize| value.get(from..to)?.parse::<u32>().ok();
    let (y, m, d) = (num(0, 4)? as i32, num(4, 6)?, num(6, 8)?);
    match value.get(8..)? {
        "" => Some(((y, m, d), None)),
        t if t.starts_with('T') => {
            let (h, min) = (num(9, 11)?, num(11, 13)?);
            if !t.ends_with('Z') { return Some(((y, m, d), Some((h, min)))) }
            let l = rune::time::LocalTime::at((days_from_civil(y, m, d) * 86_400 + i64::from(h * 3600 + min * 60)) * 1000);
            Some(((l.year, l.month, l.day), Some((l.hour, l.minute))))
        }
        _ => None,
    }
}

/// An iCalendar TEXT value; a line break becomes a space, as tasks are one line here.
fn unescape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() { Some('n' | 'N') => ' ', Some(c) => c, None => '\\' },
            c => c,
        });
    }
    out
}

fn escape_text(value: &str) -> String { value.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\n', "\\n").replace('\r', "") }

/// A to-do from a task's text; `open_task` reads it back as the same text.
pub(crate) fn new_task(uid: &str, text: &str, stamp: &str, today: (i32, u32, u32)) -> String {
    let task = Task::parse(text, today);
    let summary = escape_text(&task.title);
    let mut extra = String::new();
    if task.priority > 0 { extra += &format!("PRIORITY:{}\r\n", [0, 9, 5, 1][usize::from(task.priority)]) }
    match task.due {
        Some(((y, m, d), None)) => extra += &format!("DUE;VALUE=DATE:{y:04}{m:02}{d:02}\r\n"),
        Some(((y, m, d), Some((h, min)))) => extra += &format!("DUE:{y:04}{m:02}{d:02}T{h:02}{min:02}00\r\n"),
        None => {}
    }
    let freq = match task.every { Some(Every::Day) => Some("DAILY"), Some(Every::Week) => Some("WEEKLY"), Some(Every::Month) => Some("MONTHLY"), Some(Every::Custom) | None => None };
    if let Some(day) = task.clipped_day() { extra += &format!("X-RIPPLE-MONTH-DAY:{day}\r\n") }
    if let Some(freq) = freq { extra += &format!("RRULE:FREQ={freq}\r\n") }
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ripple//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:{stamp}\r\nCREATED:{stamp}\r\nSUMMARY:{summary}\r\n{extra}STATUS:NEEDS-ACTION\r\nEND:VTODO\r\nEND:VCALENDAR\r\n")
}

/// The calendar object with its to-dos marked done, everything else kept.
pub(crate) fn completed(ics: &str, stamp: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in unfold(ics).lines() {
        let upper = line.to_ascii_uppercase();
        let name = upper.split([':', ';']).next().unwrap_or_default();
        if upper == "BEGIN:VTODO" { inside = true }
        if inside && ["STATUS", "COMPLETED", "PERCENT-COMPLETE"].contains(&name) { continue }
        if inside && upper == "END:VTODO" {
            out.push_str(&format!("STATUS:COMPLETED\r\nCOMPLETED:{stamp}\r\nPERCENT-COMPLETE:100\r\n"));
            inside = false;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

/// When an event happens past its first day: the last words of its text, `until:YYYY-MM-DD`
/// for its last day, `repeat:RRULE`, `skip:YYYY-MM-DD,…` for the starts its rule skips and
/// `also:YYYY-MM-DD,…` for the starts it adds.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Schedule {
    /// The first occurrence's last day, when it runs past its first.
    pub until: Option<Date>,
    /// The RRULE value, its UNTIL a day on this clock.
    pub repeat: Option<String>,
    pub skip: Vec<Date>,
    /// Starts besides the rule's: RDATEs, and occurrences moved to another day.
    pub also: Vec<Date>,
}

impl Schedule {
    /// The title without its schedule words, and the schedule they give.
    fn split(title: &str) -> (&str, Schedule) {
        let (mut rest, mut schedule) = (title, Schedule::default());
        // From the end: a word that reads as no setting is the title's.
        while let Some((head, word)) = rest.rsplit_once(' ') {
            let set = if let Some(v) = word.strip_prefix("until:") { parse_ymd(v).map(|d| schedule.until = Some(d)) }
                else if let Some(v) = word.strip_prefix("repeat:") { (!v.is_empty()).then(|| schedule.repeat = Some(v.to_string())) }
                else if let Some(v) = word.strip_prefix("skip:") { v.split(',').map(parse_ymd).collect::<Option<Vec<_>>>().map(|d| schedule.skip = d) }
                else if let Some(v) = word.strip_prefix("also:") { v.split(',').map(parse_ymd).collect::<Option<Vec<_>>>().map(|d| schedule.also = d) }
                else { None };
            if set.is_none() { break }
            rest = head;
        }
        (rest, schedule)
    }

    /// Days covered after each start, including starts added by RDATE.
    fn span(&self, first: Date) -> i64 {
        let day = |(y, m, d)| days_from_civil(y, m, d);
        self.until.map_or(0, |u| (day(u) - day(first)).max(0))
    }

    /// Moved `days` later, as its event is.
    pub fn moved(mut self, days: i64) -> Schedule {
        self.until = self.until.map(|d| add_days(d, days));
        self
    }
}

/// The schedule's words, each after a space, as an event's text ends.
impl fmt::Display for Schedule {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let ymd = |(y, m, d): Date| format!("{y:04}-{m:02}-{d:02}");
        if let Some(d) = self.until { write!(f, " until:{}", ymd(d))? }
        if let Some(r) = &self.repeat { write!(f, " repeat:{r}")? }
        let days = |ds: &[Date]| ds.iter().map(|&d| ymd(d)).collect::<Vec<_>>().join(",");
        if !self.skip.is_empty() { write!(f, " skip:{}", days(&self.skip))? }
        if !self.also.is_empty() { write!(f, " also:{}", days(&self.also))? }
        Ok(())
    }
}

/// An event's first day, title and schedule: its text is `YYYY-MM-DD title`, where the title
/// starts with the time (`HH:MM`) when the event has one, then the schedule's words.
pub fn event_parts(text: &str) -> Option<(Date, &str, Schedule)> {
    let (date, title) = text.split_once(' ')?;
    let (title, schedule) = Schedule::split(title);
    Some((parse_ymd(date)?, title, schedule))
}

/// An event's first day and title.
pub fn event_day(text: &str) -> Option<(Date, &str)> {
    event_parts(text).map(|(day, title, _)| (day, title))
}

/// The days from `from` to `to` an event's occurrences start on, in order. A rule `recur`
/// can't follow starts on its first day only.
pub fn event_starts(text: &str, from: Date, to: Date) -> Vec<Date> {
    let Some((first, _, schedule)) = event_parts(text) else { return Vec::new() };
    let mut starts = schedule.repeat.as_deref().and_then(|r| crate::recur::starts(r, first, to)).unwrap_or_else(|| vec![first]);
    starts.extend(schedule.also.iter().copied());
    starts.retain(|d| (from..=to).contains(d) && !schedule.skip.contains(d));
    starts.sort_unstable();
    starts.dedup();
    starts
}

/// The days from `from` to `to` an event's text covers: each day of each occurrence.
pub fn event_days(text: &str, from: Date, to: Date) -> Vec<Date> {
    let Some((first, _, schedule)) = event_parts(text) else { return Vec::new() };
    let day = |d: Date| days_from_civil(d.0, d.1, d.2);
    let len = schedule.span(first);
    let (lo, hi) = (day(from), day(to));
    let mut days: Vec<i64> = event_starts(text, add_days(from, -len), to).into_iter()
        .flat_map(|s| (day(s)..=day(s) + len).filter(|d| (lo..=hi).contains(d)))
        .collect();
    days.sort_unstable();
    days.dedup();
    days.into_iter().map(|d| add_days((1970, 1, 1), d)).collect()
}

/// Whether an event may still be on `day` or after: it repeats, or an occurrence it names ends then or later.
pub fn event_reaches(text: &str, day: Date) -> bool {
    let Some((first, _, s)) = event_parts(text) else { return false };
    if s.repeat.is_some() || s.until.unwrap_or(first) >= day { return true }
    let span = s.span(first);
    s.also.iter().any(|&start| add_days(start, span) >= day)
}

/// Every event of an ICS file, as events' texts, that reaches `since` (`YYYY-MM-DD`). An
/// occurrence changed on its own is an event of its own, so its series skips that start.
pub fn feed_events(ics: &str, since: &str) -> Vec<String> {
    let Some(since) = parse_ymd(since) else { return Vec::new() };
    let objects: Vec<String> = ics.split("BEGIN:VEVENT").skip(1).map(|e| format!("BEGIN:VEVENT{e}")).collect();
    let changed: Vec<(String, Date)> = objects.iter().filter_map(|e| {
        let uid = property(e, "VEVENT", "UID")?.1;
        Some((uid, ics_time(&property(e, "VEVENT", "RECURRENCE-ID")?.1)?.0))
    }).collect();
    let mut events: Vec<String> = objects.iter().filter_map(|e| {
        let uid = property(e, "VEVENT", "UID").map(|p| p.1);
        let mine: Vec<Date> = changed.iter().filter(|(u, _)| Some(u) == uid.as_ref()).map(|c| c.1).collect();
        let own_change = property(e, "VEVENT", "RECURRENCE-ID").is_some();
        event_with(e, if own_change { &[] } else { &mine }, &[])
    }).filter(|t| event_reaches(t, since)).collect();
    events.sort();
    events
}

/// The calendar object's first event as an event's text, unless it was cancelled. Its series'
/// occurrences changed on their own, later in the object, change its starts: a cancelled one is
/// skipped, and one moved to another day starts there, with the series' title and time.
pub(crate) fn event(ics: &str) -> Option<String> {
    let (mut skip, mut also) = (Vec::new(), Vec::new());
    for e in ics.split("BEGIN:VEVENT").skip(2).map(|e| format!("BEGIN:VEVENT{e}")) {
        let day = |name: &str| property(&e, "VEVENT", name).and_then(|(_, v)| Some(ics_time(&v)?.0));
        let Some(was) = day("RECURRENCE-ID") else { continue };
        let cancelled = property(&e, "VEVENT", "STATUS").is_some_and(|(_, v)| v.trim().eq_ignore_ascii_case("CANCELLED"));
        match day("DTSTART").filter(|now| *now != was) {
            _ if cancelled => skip.push(was),
            Some(now) => { skip.push(was); also.push(now) }
            None => {}
        }
    }
    event_with(ics, &skip, &also)
}

/// `event` without the rest of its object: its series also skips the starts `more_skip` and
/// adds `more_also`.
fn event_with(ics: &str, more_skip: &[Date], more_also: &[Date]) -> Option<String> {
    let (mut summary, mut start, mut open, mut repeat, mut skip, mut also) = (String::new(), None, true, None, Vec::new(), Vec::new());
    for (name, _, value) in props(ics, "VEVENT") {
        let value = value.as_str();
        match name.as_str() {
            "SUMMARY" => summary = unescape_text(value),
            "DTSTART" => start = Some(value.trim().to_string()),
            "STATUS" => open = !value.trim().eq_ignore_ascii_case("CANCELLED"),
            "RRULE" => repeat = Some(value.trim().to_string()),
            "EXDATE" => skip.extend(value.split(',').filter_map(|v| Some(ics_time(v)?.0))),
            "RDATE" => also.extend(value.split(',').filter_map(|v| Some(ics_time(v)?.0))),
            _ => {}
        }
    }
    let start = ics_time(&start?)?;
    let ((y, m, d), time) = start;
    let summary = if summary.trim().is_empty() { "Untitled".to_string() } else { summary };
    // The day of its last minute, so one ending at midnight ends the day before.
    let until = length(ics, start).filter(|l| *l > 0).map(|l| add_days((1970, 1, 1), (minutes(start) + l - 1).div_euclid(1440))).filter(|u| *u > (y, m, d));
    // Skipped and added starts matter only to a series.
    let series = repeat.is_some() || !also.is_empty();
    for (days, more) in [(&mut skip, more_skip), (&mut also, more_also)] {
        if series { days.extend(more); days.sort_unstable(); days.dedup() } else { days.clear() }
    }
    // Skips refer to original occurrences. A different occurrence moved onto
    // that date still covers it, even when the original was cancelled.
    skip.retain(|day| !more_also.contains(day));
    let schedule = Schedule { until, repeat: repeat.map(|r| local_until(&r)), skip, also };
    let text = match time {
        None => format!("{y:04}-{m:02}-{d:02} {summary}{schedule}"),
        Some((h, min)) => format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02} {summary}{schedule}"),
    };
    open.then_some(text)
}

/// An RRULE with its UNTIL as a day on this clock, as `recur` reads it.
fn local_until(rule: &str) -> String {
    rule.split(';').map(|part| match part.split_once('=') {
        Some((k, v)) if k.eq_ignore_ascii_case("UNTIL") => ics_time(v).map_or(part.to_string(), |((y, m, d), _)| format!("UNTIL={y:04}{m:02}{d:02}")),
        _ => part.to_string(),
    }).collect::<Vec<_>>().join(";")
}

/// An event on `day`: at the title's leading `HH:MM`, on this clock, else all day. `event` reads
/// either back as the same text.
pub(crate) fn new_event(uid: &str, (y, m, d): (i32, u32, u32), title: &str, stamp: &str) -> String {
    let (when, summary) = match leading_time(title) {
        (Some((h, min)), rest) => (format!("DTSTART:{y:04}{m:02}{d:02}T{h:02}{min:02}00"), rest),
        (None, _) => {
            let (ny, nm, nd) = crate::date::add_days((y, m, d), 1);
            (format!("DTSTART;VALUE=DATE:{y:04}{m:02}{d:02}\r\nDTEND;VALUE=DATE:{ny:04}{nm:02}{nd:02}"), title)
        }
    };
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Ripple//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:{stamp}\r\nCREATED:{stamp}\r\n{when}\r\nSUMMARY:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n", escape_text(summary))
}

/// An event title's leading `HH:MM`, and the rest.
pub fn leading_time(title: &str) -> (Option<(u32, u32)>, &str) {
    let time = title.split_once(' ').filter(|(t, _)| t.len() == 5 && t.as_bytes()[2] == b':')
        .and_then(|(t, rest)| Some(((t[..2].parse::<u32>().ok().filter(|h| *h < 24)?, t[3..].parse::<u32>().ok().filter(|m| *m < 60)?), rest)));
    match time { Some((t, rest)) => (Some(t), rest), None => (None, title) }
}

/// The first `https://` link in an event's title, and the title without it. An `http://` link
/// stays in the title and gets no Join button.
pub fn meeting_link(title: &str) -> (Option<String>, String) {
    let link = title.split_whitespace().find(|w| w.starts_with("https://"));
    let rest = title.split_whitespace().filter(|w| Some(*w) != link).collect::<Vec<_>>().join(" ");
    (link.map(str::to_string), rest)
}

/// A link's host, for the Join button's label: `https://user@host:443/path` gives `host:443`.
pub fn link_host(link: &str) -> &str {
    // Browsers read `\` as `/` in an https link, so it ends the host too.
    let authority = link.split_once("://").map_or(link, |l| l.1).split(['/', '\\', '?', '#']).next().unwrap_or("");
    authority.rsplit('@').next().unwrap_or(authority)
}

#[cfg(test)]
mod tests {
    /// The day hand-edited `today`s and `tomorrow`s are read on.
    const DAY: (i32, u32, u32) = (2026, 1, 1);
    use super::*;

    #[test]
    fn a_feed_lists_its_events_from_a_day_on() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20260105\r\nSUMMARY:Dentist\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20260102T093000\r\nSUMMARY:Stand\r\n up\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20250101T100000\r\nSUMMARY:Old\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nDTSTART:20260103T100000\r\nSUMMARY:Off\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(feed_events(ics, "2026-01-01"), ["2026-01-02 09:30 Standup", "2026-01-05 Dentist"]);
    }

    #[test]
    fn spans_and_series_read_into_their_texts_and_cover_their_days() {
        let ics = "BEGIN:VCALENDAR\r\n BEGIN:VEVENT\r\nUID:gym\r\nDTSTART:20251204T080000\r\nDTEND:20251204T090000\r\nRRULE:FREQ=WEEKLY;BYDAY=TH\r\nEXDATE:20251225T080000\r\nSUMMARY:Gym\r\nEND:VEVENT\r\n BEGIN:VEVENT\r\nUID:gym\r\nRECURRENCE-ID:20260108T080000\r\nDTSTART:20260109T080000\r\nSUMMARY:Gym\r\nEND:VEVENT\r\n BEGIN:VEVENT\r\nUID:ski\r\nDTSTART;VALUE=DATE:20251230\r\nDTEND;VALUE=DATE:20260103\r\nSUMMARY:Ski trip\r\nEND:VEVENT\r\n BEGIN:VEVENT\r\nUID:late\r\nDTSTART:20251231T220000\r\nDURATION:PT3H\r\nSUMMARY:Party\r\nEND:VEVENT\r\n BEGIN:VEVENT\r\nUID:old\r\nDTSTART;VALUE=DATE:20250101\r\nSUMMARY:Gone\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let texts = feed_events(ics, "2025-12-01");
        assert_eq!(texts, [
            "2025-12-04 08:00 Gym repeat:FREQ=WEEKLY;BYDAY=TH skip:2025-12-25,2026-01-08",
            "2025-12-30 Ski trip until:2026-01-02",
            "2025-12-31 22:00 Party until:2026-01-01",
            "2026-01-09 08:00 Gym",
        ], "a moved occurrence is skipped in its series");
        let days = |t: &str| event_days(t, (2025, 12, 18), (2026, 1, 16)).into_iter().map(|(_, m, d)| format!("{m}/{d}")).collect::<Vec<_>>();
        assert_eq!(days(&texts[0]), ["12/18", "1/1", "1/15"]);
        assert_eq!(days(&texts[1]), ["12/30", "12/31", "1/1", "1/2"]);
        assert_eq!(event_day(&texts[1]), Some(((2025, 12, 30), "Ski trip")), "the schedule isn't the title");
        assert!(event_reaches(&texts[0], (2030, 1, 1)) && event_reaches(&texts[1], (2026, 1, 2)) && !event_reaches(&texts[1], (2026, 1, 3)));
        assert!(!event("BEGIN:VEVENT\r\nDTSTART:20260101T220000\r\nDTEND:20260102T000000\r\nSUMMARY:X\r\nEND:VEVENT").unwrap().contains("until:"), "one ending at midnight ends that day");
        let until = event("BEGIN:VEVENT\r\nDTSTART:20260101T000000Z\r\nRRULE:FREQ=DAILY;UNTIL=20260103T000000Z\r\nSUMMARY:X\r\nEND:VEVENT").unwrap();
        assert!(until.contains("repeat:FREQ=DAILY;UNTIL=202601"), "UNTIL becomes a day on this clock: {until}");
        assert_eq!(event_days("2026-01-01 Odd repeat:FREQ=HOURLY", (2026, 1, 1), (2026, 1, 9)), [(2026, 1, 1)], "a rule it can't follow shows once");
        assert_eq!(event_day("2026-01-01 Read until:later"), Some(((2026, 1, 1), "Read until:later")), "what isn't a setting stays in the title");
        let object = "BEGIN:VCALENDAR\r\n\
            BEGIN:VEVENT\r\nUID:gym\r\nDTSTART:20260101T080000\r\nRRULE:FREQ=WEEKLY\r\nRDATE:20260103T080000\r\nSUMMARY:Gym\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:gym\r\nRECURRENCE-ID:20260108T080000\r\nDTSTART:20260109T080000\r\nSUMMARY:Gym\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:gym\r\nRECURRENCE-ID:20260115T080000\r\nDTSTART:20260115T080000\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:gym\r\nRECURRENCE-ID:20260122T080000\r\nDTSTART:20260122T100000\r\nSUMMARY:Gym later\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let series = event(object).unwrap();
        assert_eq!(series, "2026-01-01 08:00 Gym repeat:FREQ=WEEKLY skip:2026-01-08,2026-01-15 also:2026-01-03,2026-01-09", "a moved occurrence starts on its new day; a cancelled one and one moved within its day don't change it");
        assert_eq!(event_starts(&series, (2026, 1, 1), (2026, 1, 22)), [(2026, 1, 1), (2026, 1, 3), (2026, 1, 9), (2026, 1, 22)]);
        let schedule = Schedule { until: Some((2026, 1, 3)), ..Schedule::default() };
        assert_eq!(schedule.moved(2).to_string(), " until:2026-01-05");
    }

    #[test]
    fn added_starts_keep_their_full_span_at_the_feed_cutoff() {
        let file = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20260101\r\nDURATION:P2D\r\nRDATE;VALUE=DATE:20260110\r\nSUMMARY:Trip\r\nEND:VEVENT";
        assert_eq!(feed_events(file, "2026-01-11").len(), 1);
        assert!(feed_events(file, "2026-01-12").is_empty());
    }

    #[test]
    fn cancelling_the_original_does_not_cancel_another_start_moved_onto_it() {
        let file = "BEGIN:VEVENT\r\nUID:t\r\nDTSTART:20260101\r\nRRULE:FREQ=DAILY;COUNT=2\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:t\r\nRECURRENCE-ID:20260102\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n\
            BEGIN:VEVENT\r\nUID:t\r\nRECURRENCE-ID:20260101\r\nDTSTART:20260102\r\nEND:VEVENT";
        assert_eq!(event_starts(&event(file).unwrap(), DAY, (2026, 1, 3)), [(2026, 1, 2)]);
        let excluded = "BEGIN:VEVENT\r\nDTSTART:20260101\r\nRDATE:20260102\r\nEXDATE:20260102\r\nEND:VEVENT";
        assert_eq!(event_starts(&event(excluded).unwrap(), DAY, (2026, 1, 3)), [DAY]);
    }

    #[test]
    fn monthly_tasks_keep_their_day_through_february_and_sync() {
        for year in [2026, 2028] {
            for day in 28..=31 {
                let first = (year, 1, day);
                let text = format!("Rent due:{year}-01-{day}T09:30 every:month");
                let feb = Task::parse(&text, first).next(first).unwrap().to_string();
                let file = new_task("rent", &feb, "20260101T000000Z", first);
                let synced = open_task(&file).unwrap();
                assert_eq!(synced, feb);
                let march = Task::parse(&synced, first).next((year, 2, 1)).unwrap();
                assert_eq!(march.to_string(), text.replace("-01-", "-03-"));
                let edited = edited_task(&file, "Rent due:2026-02-27 every:week", first).unwrap();
                assert!(!edited.contains("X-RIPPLE-MONTH-DAY"));
            }
        }
    }

    #[test]
    fn rescheduling_clears_a_month_day_left_by_a_remote_edit() {
        let feb = new_task("rent", "Rent due:2026-02-28 every:month@31", "20260101T000000Z", DAY);
        let remote = feb.replace("20260228", "20260320");
        let edited = edited_task(&remote, "Rent due:2026-04-30 every:month", DAY).unwrap();
        let task = Task::parse(&open_task(&edited).unwrap(), DAY);
        assert_eq!(task.next(DAY).unwrap().to_string(), "Rent due:2026-05-30 every:month");
    }

    #[test]
    fn todos_read_and_complete() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:1\r\nSUMMARY;LANGUAGE=en:Buy milk\\, eggs and a very long\r\n  line\r\nSTATUS:NEEDS-ACTION\r\nDUE:20260101\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert_eq!(open_task(ics).as_deref(), Some("Buy milk, eggs and a very long line due:2026-01-01"));
        let done = completed(ics, "20261118T000000Z");
        assert_eq!(open_task(&done), None);
        assert!(done.contains("DUE:20260101\r\nSTATUS:COMPLETED\r\nCOMPLETED:20261118T000000Z\r\nPERCENT-COMPLETE:100\r\nEND:VTODO") && !done.contains("NEEDS-ACTION"));
        assert_eq!(open_task(&new_task("u", "a, b; c \\n", "20260101T000000Z", DAY)).as_deref(), Some("a, b; c \\n"));
        let rich = "!!! Pay rent due:2026-12-01T09:30 every:month";
        let written = new_task("u", rich, "20260101T000000Z", DAY);
        assert!(written.contains("PRIORITY:1\r\nDUE:20261201T093000\r\nRRULE:FREQ=MONTHLY\r\n") && written.contains("SUMMARY:Pay rent\r\n"));
        assert_eq!(open_task(&written).as_deref(), Some(rich));
        assert_eq!(open_task("BEGIN:VTODO\r\nSUMMARY:Low\r\nPRIORITY:7\r\nRRULE:FREQ=WEEKLY;WKST=MO;INTERVAL=1\r\nEND:VTODO").as_deref(), Some("! Low every:week"));
        let fortnightly = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nSUMMARY:Bins\r\nRRULE:FREQ=WEEKLY;INTERVAL=2\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert_eq!(open_task(fortnightly).as_deref(), Some("Bins every:custom"), "a rule Ripple can't follow is left to Nextcloud");
        assert!(edited_task(fortnightly, "Take the bins out every:custom", DAY).unwrap().contains("RRULE:FREQ=WEEKLY;INTERVAL=2"));
        assert!(!new_task("u", "Bins every:custom", "", DAY).contains("RRULE"));
        assert!(new_task("u", "Pay due:tomorrow", "", DAY).contains("20260102"), "relative to the day given");
        assert_eq!(open_task("BEGIN:VTODO\r\nSUMMARY:Task\r\nBEGIN:VALARM\r\nSUMMARY:Alarm\r\nEND:VALARM\r\nEND:VTODO").as_deref(), Some("Task"));
    }

    #[test]
    fn events_read_and_write() {
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VTIMEZONE\r\nBEGIN:STANDARD\r\nDTSTART:19701025T030000\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\nBEGIN:VEVENT\r\nDTSTART;TZID=Europe/Berlin:20261119T150000\r\nSUMMARY:Dentist\\, upstairs\r\nBEGIN:VALARM\r\nSUMMARY:Alarm\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(event(ics).as_deref(), Some("2026-11-19 15:00 Dentist, upstairs"));
        assert_eq!(event("BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261231\r\nEND:VEVENT").as_deref(), Some("2026-12-31 Untitled"));
        assert_eq!(event("BEGIN:VEVENT\r\nDTSTART:20261231\r\nSTATUS:CANCELLED\r\nEND:VEVENT"), None);
        let new = new_event("u", (2026, 12, 31), "Party; late", "20261118T000000Z");
        assert!(new.contains("DTSTART;VALUE=DATE:20261231\r\nDTEND;VALUE=DATE:20270101\r\n"));
        assert_eq!(event(&new).as_deref(), Some("2026-12-31 Party; late"), "an event round-trips to the same text");
        let timed = new_event("u", (2026, 11, 19), "15:00 Dentist", "20261118T000000Z");
        assert!(timed.contains("DTSTART:20261119T150000\r\nSUMMARY:Dentist\r\n"), "a leading time is the event's time, not its title");
        assert_eq!(event(&timed).as_deref(), Some("2026-11-19 15:00 Dentist"));
        assert_eq!(event(&new_event("u", (2026, 11, 19), "25:00 Odd", "s")).as_deref(), Some("2026-11-19 25:00 Odd"));
        assert_eq!(event_day("2026-02-03 9:00 Standup"), Some(((2026, 2, 3), "9:00 Standup")));
        assert_eq!((event_day("2026-13-01 x"), event_day("Standup")), (None, None));
    }

    #[test]
    fn edits_rewrite_only_what_changed() {
        let stray = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261119\r\nEND:X-STRAY\r\nSUMMARY:Old\r\nEND:VEVENT\r\n";
        assert_eq!(event(stray).as_deref(), Some("2026-11-19 Old"), "a stray END hides nothing after it");
        let renamed = edited_event(stray, "2026-11-19 New").unwrap();
        assert!(renamed.contains("SUMMARY:New") && !renamed.contains("SUMMARY:Old"), "{renamed}");
        let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTART;TZID=Europe/Berlin:20261119T150000\r\nDTEND;TZID=Europe/Berlin:20261119T163000\r\nSUMMARY:Dentist\r\nDESCRIPTION:Bring the card\r\nBEGIN:VALARM\r\nSUMMARY:Alarm\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let renamed = edited_event(ics, "2026-11-19 15:00 Dentist, upstairs").unwrap();
        assert!(renamed.contains("SUMMARY:Dentist\\, upstairs\r\nEND:VEVENT") && renamed.contains("SUMMARY:Alarm") && renamed.contains("DESCRIPTION:Bring the card"));
        assert!(renamed.contains("DTSTART;TZID=Europe/Berlin:20261119T150000"), "an untouched time stays as written");
        let moved = edited_event(ics, "2026-11-20 09:00 Dentist").unwrap();
        assert!(moved.contains("DTSTART;TZID=Europe/Berlin:20261120T090000\r\nDTEND;TZID=Europe/Berlin:20261120T103000\r\n"), "{moved}");
        assert_eq!(event(&moved).as_deref(), Some("2026-11-20 09:00 Dentist"));
        let all_day = edited_event(ics, "2026-11-21 Dentist").unwrap();
        assert!(all_day.contains("DTSTART;VALUE=DATE:20261121\r\nDTEND;VALUE=DATE:20261122\r\n") && !all_day.contains("T150000"));
        let utc = "BEGIN:VEVENT\r\nDTSTART:20261119T150000Z\r\nDTEND:20261119T160000Z\r\nSUMMARY:Call\r\nEND:VEVENT\r\n";
        let moved_utc = edited_event(utc, "2026-11-20 09:00 Call").unwrap();
        assert_eq!(event(&moved_utc).as_deref(), Some("2026-11-20 09:00 Call"), "{moved_utc}");
        assert!(moved_utc.lines().filter(|l| l.starts_with("DTSTART:") || l.starts_with("DTEND:")).all(|l| l.ends_with('Z')), "a UTC event stays UTC: {moved_utc}");
        let meeting = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261119\r\nDTEND;VALUE=DATE:20261120\r\nSUMMARY:10:00 Meeting\r\nEND:VEVENT\r\n";
        let moved_meeting = edited_event(meeting, "2026-11-20 10:00 Meeting").unwrap();
        assert!(moved_meeting.contains("DTSTART;VALUE=DATE:20261120\r\nDTEND;VALUE=DATE:20261121\r\n") && moved_meeting.contains("SUMMARY:10:00 Meeting"), "{moved_meeting}");
        let series = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261119\r\nRRULE:FREQ=WEEKLY;BYDAY=TH\r\nSUMMARY:Gym\r\nEND:VEVENT\r\n";
        assert_eq!(edited_event(series, "2026-11-20 Gym"), None, "a series isn't moved");
        assert!(edited_event(series, "2026-11-19 Gym class").unwrap().contains("SUMMARY:Gym class"), "but it can be renamed");
        let trip = "BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:20261101\r\nDURATION:P3D\r\nSUMMARY:Trip\r\nEND:VEVENT\r\n";
        assert!(edited_event(trip, "2026-11-10 Trip").unwrap().contains("DTSTART;VALUE=DATE:20261110\r\nDTEND;VALUE=DATE:20261113\r\n"), "a moved event keeps its length");
        let todo = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nSUMMARY:Rent\r\nRRULE:FREQ=MONTHLY;BYMONTHDAY=1\r\nDESCRIPTION:Landlord\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        let task = edited_task(todo, "!! Pay rent every:custom", DAY).unwrap();
        assert!(task.contains("RRULE:FREQ=MONTHLY;BYMONTHDAY=1") && task.contains("DESCRIPTION:Landlord"), "an unchanged repeat keeps its rule");
        assert!(task.contains("SUMMARY:Pay rent\r\nPRIORITY:5\r\nEND:VTODO"));
        assert_eq!(open_task(&task).as_deref(), Some("!! Pay rent every:custom"));
        assert_eq!((duration("P1DT2H30M"), duration("PT30M"), duration("P2W"), duration("1H")), (Some(1590), Some(30), Some(20_160), None));
        assert_eq!(ics_time("20261119T1500"), Some(((2026, 11, 19), Some((15, 0)))));
        assert_eq!((ics_time("2026111"), ics_time("20261119X")), (None, None));
    }

    #[test]
    fn a_meeting_link_comes_out_of_the_title_and_shows_its_host() {
        assert_eq!(meeting_link("Lunch"), (None, "Lunch".into()));
        assert_eq!(meeting_link("Sync https://meet.example.com/x now"), (Some("https://meet.example.com/x".into()), "Sync now".into()));
        assert_eq!(link_host("https://meet.example.com/abc?x=1"), "meet.example.com");
        assert_eq!(link_host("https://meet.example.com@evil.example"), "evil.example");
        assert_eq!(link_host("https://evil.example\\@trusted.example"), "evil.example", "a backslash ends the host, as browsers read it");
    }
}
