// Compile Ripple's production modules without linking its desktop UI.
#![allow(dead_code)]
#[path = "../../src/date.rs"]
mod date;
#[path = "../../src/ics.rs"]
mod ics;
#[path = "../../src/recur.rs"]
mod recur;
#[path = "../../src/task.rs"]
mod task;

use serde::{Deserialize, Serialize};
use tear_host::{
    Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests,
};

struct Model<H: Host> {
    id: &'static str,
    host: H,
    actions: &'static [<H as Host>::Action],
}

impl<H: Host + Copy> Test for Model<H>
where
    H::Action: Copy + Sync + 'static,
{
    type State = ();
    type Action = H::Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: self.id.into(),
            hosts: vec!["ripple".into()],
            max_steps: Some(10),
            description: None,
            bug: None,
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn hosts(&self) -> Hosts {
        Hosts::new().host("ripple", self.host)
    }
    fn state(&self) {}
    fn choices(&self, _: &World<'_, ()>) -> Vec<Choice<Self::Action>> {
        self.actions.iter().copied().map(Choice::exact).collect()
    }
    fn act(&self, w: &mut World<'_, ()>, action: Self::Action) -> Result<(), Failure> {
        w.send("ripple", action);
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Monthly;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Tick {
    OnTime,
    Late,
}

impl Host for Monthly {
    type App = String;
    type Action = Tick;
    type Reply = String;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<String, Failure> {
        Ok("Rent due:2026-01-31 every:month".into())
    }

    fn act(&self, text: &mut String, tick: Tick, _: &HostCtx) -> Result<String, Failure> {
        let task = task::Task::parse(text, (2026, 1, 1));
        let due = task.due.unwrap().0;
        let today = match tick {
            Tick::OnTime => due,
            Tick::Late => date::add_days(due, 35),
        };
        let next = task.next(today).unwrap();
        *text = next.to_string();
        let ((y, m, d), _) = next.due.unwrap();
        expect_eq!("month-end", d, date::days_in(y, m));
        Ok(text.clone())
    }
}

#[derive(Clone, Copy)]
struct Calendar;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Edit {
    Extend,
    AddDate,
    Reset,
}

fn event() -> String {
    ics::new_event("trip", (2026, 1, 1), "Trip", "20251201T120000Z")
}

impl Host for Calendar {
    type App = String;
    type Action = Edit;
    type Reply = String;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<String, Failure> {
        Ok(event())
    }

    fn act(&self, file: &mut String, edit: Edit, _: &HostCtx) -> Result<String, Failure> {
        // A feed publisher changes the duration or adds another occurrence.
        match edit {
            Edit::Extend => {
                *file = file.replace("DTEND;VALUE=DATE:20260102", "DTEND;VALUE=DATE:20260103")
            }
            Edit::AddDate if !file.contains("RDATE;") => {
                *file = file.replace("END:VEVENT", "RDATE;VALUE=DATE:20260110\r\nEND:VEVENT")
            }
            Edit::AddDate => (),
            Edit::Reset => *file = event(),
        }
        let text = ics::event(file).unwrap();
        let cutoff = (2026, 1, 11);
        if !ics::event_days(&text, cutoff, cutoff).is_empty() {
            expect_eq!(
                "keep-overlap",
                ics::feed_events(file, "2026-01-11"),
                vec![text.clone()]
            );
        }
        Ok(text)
    }
}

#[derive(Clone, Copy)]
struct Series;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Change {
    MoveFirstToSecond,
    CancelSecond,
}

impl Host for Series {
    type App = String;
    type Action = Change;
    type Reply = Vec<task::Date>;
    type Snap = ();

    fn open(&self, _: &HostCtx) -> Result<String, Failure> {
        Ok(event().replace("END:VEVENT", "RRULE:FREQ=DAILY;COUNT=2\r\nEND:VEVENT"))
    }

    fn act(&self, file: &mut String, change: Change, _: &HostCtx) -> Result<Self::Reply, Failure> {
        let (original, status) = match change {
            Change::MoveFirstToSecond => ("20260101", "CONFIRMED"),
            Change::CancelSecond => ("20260102", "CANCELLED"),
        };
        let id = format!("RECURRENCE-ID;VALUE=DATE:{original}");
        if !file.contains(&id) {
            let exception = format!(
                "BEGIN:VEVENT\r\nUID:trip\r\nDTSTAMP:20251202T120000Z\r\n{id}\r\nDTSTART;VALUE=DATE:20260102\r\nSTATUS:{status}\r\nSUMMARY:Trip\r\nEND:VEVENT\r\n"
            );
            file.insert_str(file.find("END:VCALENDAR").unwrap(), &exception);
        }

        // Feeds list exceptions separately. CalDAV folds them into the series.
        // Both should show this trip on the same set of days.
        let days = |s: &str| ics::event_days(s, (2026, 1, 1), (2026, 1, 2));
        let mut feed: Vec<_> = ics::feed_events(file, "2026-01-01")
            .iter()
            .flat_map(|s| days(s))
            .collect();
        feed.sort_unstable();
        feed.dedup();
        let caldav = days(&ics::event(file).unwrap());
        expect_eq!("same-days", caldav, feed);
        Ok(caldav)
    }
}

fn main() {
    serve_tests(vec![
        Box::new(Model {
            id: "series",
            host: Series,
            actions: &[Change::MoveFirstToSecond, Change::CancelSecond],
        }),
        Box::new(Model {
            id: "feed",
            host: Calendar,
            actions: &[Edit::Extend, Edit::AddDate, Edit::Reset],
        }),
        Box::new(Model {
            id: "monthly",
            host: Monthly,
            actions: &[Tick::OnTime, Tick::Late],
        }),
    ])
    .unwrap();
}
