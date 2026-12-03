//! A repeat rule (an iCalendar RRULE) as the days its occurrences start on.

use crate::date::{add_days, days_from_civil, days_in, shift_month, weekday};

type Date = (i32, u32, u32);

/// Periods looked at before giving up on a rule whose filters match no day, such as
/// `FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30`.
const MAX_PERIODS: i64 = 20_000;

/// The days from `first` (its first start, always an occurrence) to `to` that `rule` starts an
/// occurrence on, in order. `UNTIL` is a day on this clock. None for a rule this doesn't follow:
/// one repeating within a day, or using `BYSETPOS`, `BYYEARDAY` or `BYWEEKNO`.
pub fn starts(rule: &str, first: Date, to: Date) -> Option<Vec<Date>> {
    let (mut freq, mut interval, mut count, mut until) = ("", 1i64, None, None);
    let (mut by_day, mut by_month_day, mut by_month, mut week_start) = (Vec::new(), Vec::new(), Vec::new(), 1);
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=')?;
        let list = || value.split(',');
        match key.to_ascii_uppercase().as_str() {
            "FREQ" => freq = value,
            "INTERVAL" => interval = value.parse::<i64>().ok()?.max(1),
            "COUNT" => count = Some(value.parse::<usize>().ok()?),
            "UNTIL" => until = Some(day_number(value.get(..8)?)?),
            "BYDAY" => by_day = list().map(by_weekday).collect::<Option<_>>()?,
            "BYMONTHDAY" => by_month_day = list().map(|v| v.parse::<i32>().ok()).collect::<Option<_>>()?,
            "BYMONTH" => by_month = list().map(|v| v.parse::<u32>().ok()).collect::<Option<_>>()?,
            "WKST" => week_start = by_weekday(value)?.1,
            // Times within the day don't change which days it falls on.
            "BYHOUR" | "BYMINUTE" | "BYSECOND" => {}
            _ => return None,
        }
    }
    let rule = Rule { by_day, by_month_day, by_month };
    let start = days_from_civil(first.0, first.1, first.2);
    let end = days_from_civil(to.0, to.1, to.2).min(until.unwrap_or(i64::MAX));
    let mut out = vec![first];
    for k in 0..MAX_PERIODS {
        let step = k * interval;
        // Each period: the day it begins, and the days it holds that the rule picks.
        let (begins, days): (i64, Vec<i64>) = match freq.to_ascii_uppercase().as_str() {
            "DAILY" => {
                let day = start + step;
                (day, rule.picks(civil(day)).then_some(day).into_iter().collect())
            }
            "WEEKLY" => {
                let week = start - i64::from((weekday(first.0, first.1, first.2) + 7 - week_start) % 7) + step * 7;
                let picked = |day: i64| {
                    let (y, m, d) = civil(day);
                    let wd = weekday(y, m, d);
                    (if rule.by_day.is_empty() { wd == weekday(first.0, first.1, first.2) } else { rule.by_day.iter().any(|b| b.1 == wd) }) && rule.in_month(m)
                };
                (week, (week..week + 7).filter(|&d| picked(d)).collect())
            }
            "MONTHLY" => {
                let (y, m) = shift_month(first.0, first.1, i32::try_from(step).ok()?);
                (days_from_civil(y, m, 1), if rule.in_month(m) { rule.month_days(y, m, first.2) } else { Vec::new() })
            }
            "YEARLY" => {
                let y = first.0 + i32::try_from(step).ok()?;
                // A weekday's place counts within its month only when the months are named.
                if rule.by_month.is_empty() && rule.by_day.iter().any(|b| b.0 != 0) { return None }
                let months: Vec<u32> = if !rule.by_month.is_empty() { rule.by_month.clone() }
                    else if rule.by_day.is_empty() && rule.by_month_day.is_empty() { vec![first.1] }
                    else { (1..=12).collect() };
                let mut days: Vec<i64> = months.into_iter().filter(|m| (1..=12).contains(m)).flat_map(|m| rule.month_days(y, m, first.2)).collect();
                days.sort_unstable();
                (days_from_civil(y, 1, 1), days)
            }
            _ => return None,
        };
        if begins > end { break }
        for day in days.into_iter().filter(|&d| d > start) {
            if day > end || count.is_some_and(|c| out.len() >= c) { return Some(out) }
            out.push(civil(day));
        }
    }
    Some(out)
}

/// The parts of a rule that pick days within a period.
struct Rule {
    /// Weekdays (0 is Sunday), each with its place in the month: 2 the second, -1 the last, 0 every one.
    by_day: Vec<(i32, u32)>,
    by_month_day: Vec<i32>,
    by_month: Vec<u32>,
}

impl Rule {
    fn in_month(&self, m: u32) -> bool { self.by_month.is_empty() || self.by_month.contains(&m) }

    /// Whether a day passes every filter, as `DAILY` uses them.
    fn picks(&self, (y, m, d): Date) -> bool {
        let len = days_in(y, m) as i32;
        self.in_month(m)
            && (self.by_month_day.is_empty() || self.by_month_day.iter().any(|&n| n == d as i32 || n == d as i32 - len - 1))
            && (self.by_day.is_empty() || self.by_day.iter().any(|b| b.1 == weekday(y, m, d)))
    }

    /// The days of a month the rule picks; with no day named, the one numbered `default`, if the month has it.
    fn month_days(&self, y: i32, m: u32, default: u32) -> Vec<i64> {
        let len = days_in(y, m);
        (1..=len).filter(|&d| {
            let (n, back) = (d as i32, (len - d) as i32);
            let month_day = self.by_month_day.is_empty() || self.by_month_day.iter().any(|&b| b == n || b == -back - 1);
            let week_day = self.by_day.is_empty() || self.by_day.iter().any(|&(place, wd)| {
                wd == weekday(y, m, d) && match place { 0 => true, p if p > 0 => (n - 1) / 7 + 1 == p, p => back / 7 + 1 == -p }
            });
            if self.by_day.is_empty() && self.by_month_day.is_empty() { d == default } else { month_day && week_day }
        }).map(|d| days_from_civil(y, m, d)).collect()
    }
}

/// `2TU`, `-1FR` or `MO`: its place in the month (0 for every one) and its weekday, 0 for Sunday.
fn by_weekday(v: &str) -> Option<(i32, u32)> {
    let (place, day) = v.split_at(v.len().checked_sub(2)?);
    let wd = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].iter().position(|w| w.eq_ignore_ascii_case(day))? as u32;
    Some((if place.is_empty() { 0 } else { place.trim_start_matches('+').parse().ok()? }, wd))
}

/// `20261231` as days since 1970.
fn day_number(v: &str) -> Option<i64> {
    let num = |r: std::ops::Range<usize>| v.get(r)?.parse::<u32>().ok();
    Some(days_from_civil(num(0..4)? as i32, num(4..6)?, num(6..8)?))
}

fn civil(days: i64) -> Date { add_days((1970, 1, 1), days) }

#[cfg(test)]
mod tests {
    use super::starts;

    fn days(rule: &str, first: (i32, u32, u32), to: (i32, u32, u32)) -> Vec<String> {
        starts(rule, first, to).unwrap().into_iter().map(|(y, m, d)| format!("{y:04}-{m:02}-{d:02}")).collect()
    }

    #[test]
    fn rules_start_on_the_days_they_name() {
        assert_eq!(days("FREQ=DAILY;INTERVAL=2", (2026, 1, 30), (2026, 2, 4)), ["2026-01-30", "2026-02-01", "2026-02-03"]);
        assert_eq!(days("FREQ=WEEKLY;BYDAY=MO,TH;COUNT=3", (2026, 1, 1), (2026, 12, 31)), ["2026-01-01", "2026-01-05", "2026-01-08"]);
        assert_eq!(days("FREQ=WEEKLY;INTERVAL=2", (2026, 1, 1), (2026, 1, 31)), ["2026-01-01", "2026-01-15", "2026-01-29"]);
        assert_eq!(days("FREQ=WEEKLY;UNTIL=20260115T080000Z", (2026, 1, 1), (2026, 12, 31)), ["2026-01-01", "2026-01-08", "2026-01-15"]);
        assert_eq!(days("FREQ=MONTHLY", (2026, 1, 31), (2026, 5, 31)), ["2026-01-31", "2026-03-31", "2026-05-31"], "a month without the day is skipped");
        assert_eq!(days("FREQ=MONTHLY;BYDAY=-1FR", (2026, 1, 30), (2026, 3, 31)), ["2026-01-30", "2026-02-27", "2026-03-27"]);
        assert_eq!(days("FREQ=MONTHLY;BYDAY=2TU;COUNT=2", (2026, 1, 13), (2026, 12, 31)), ["2026-01-13", "2026-02-10"]);
        assert_eq!(days("FREQ=MONTHLY;BYMONTHDAY=-1", (2026, 1, 31), (2026, 3, 31)), ["2026-01-31", "2026-02-28", "2026-03-31"]);
        assert_eq!(days("FREQ=YEARLY", (2024, 2, 29), (2029, 1, 1)), ["2024-02-29", "2028-02-29"]);
        assert_eq!(days("FREQ=YEARLY;BYMONTH=11;BYDAY=4TH", (2026, 11, 26), (2027, 12, 31)), ["2026-11-26", "2027-11-25"]);
        assert_eq!(days("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30", (2026, 1, 1), (2026, 12, 31)), ["2026-01-01"], "a rule matching no day ends");
        assert_eq!(starts("FREQ=HOURLY", (2026, 1, 1), (2026, 1, 2)), None);
        assert_eq!(starts("FREQ=MONTHLY;BYSETPOS=-1;BYDAY=MO,TU,WE,TH,FR", (2026, 1, 1), (2026, 1, 2)), None);
    }
}
