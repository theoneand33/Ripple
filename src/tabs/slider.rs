//! A percent the user drags, and the writes to the OS it makes.

use std::sync::{Arc, Mutex};

use rune::{Drag, El, Phase, el, row, text};

use super::card;
use crate::island::Island;

/// A slider's height.
pub const HEIGHT: f32 = 32.0;

/// A bar filled to `percent` with its name and level on it. Calls `set` on each change, and with the
/// old level when a drag is cancelled.
pub fn slider(s: &Island, key: &str, name: &str, percent: u8, set: impl Fn(&mut Island, u8) + Clone + 'static) -> El {
    let fg = s.cfg.text();
    let radius = s.cfg.radius(HEIGHT / 2.0);
    let (dragged, stepped, ended, typed) = (set.clone(), set.clone(), set.clone(), set);
    row().key(key).role("slider").label(name).focusable(true)
        .range_value(f64::from(percent), 0.0, 100.0).range_step(5.0).a11y_value(format!("{percent}%"))
        .w(0.0).grow(1.0).min_w(0.0).h(HEIGHT).px(12.0).gap(8.0).center_y().radius(radius).clip_rounded(radius)
        .fill(card(fg)).hover(fg.alpha(0.05 * fg.a))
        .on_drag(move |s: &mut Island, d: &mut Drag, tx| {
            tx.instant();
            if d.phase == Phase::Down { d.data = f32::from(percent) }
            dragged(s, if d.cancelled() { d.data } else { d.x / d.w.max(1.0) * 100.0 }.round().clamp(0.0, 100.0) as u8);
        })
        .on_step(move |s: &mut Island, steps, _| stepped(s, (i32::from(percent) + steps * 5).clamp(0, 100) as u8))
        .on_step_limit(move |s: &mut Island, max, _| ended(s, if max { 100 } else { 0 }))
        .on_set_value(move |s: &mut Island, value, _| typed(s, value.round().clamp(0.0, 100.0) as u8))
        .child(row().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).a11y_hidden()
            .child(el().key("fill").w_frac(f32::from(percent) / 100.0).h_full().fill(fg.alpha(0.2 * fg.a))))
        .child(text(name).font(s.cfg.font(13.0, 600.0)).color(fg).grow(1.0).min_w(0.0).truncate().a11y_hidden())
        .child(text(format!("{percent}%")).font(s.cfg.font(12.0, 500.0).features("'tnum' 1")).color(fg.alpha(0.7 * fg.a)).single_line().a11y_hidden())
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    waiting: Vec<(String, Job)>,
    running: bool,
    /// Writes ever asked for.
    asked: u64,
}

/// Writes to the OS, which a drag asks for faster than it takes them: one at a time off the UI
/// thread, each replacing the one still waiting under the same key.
#[derive(Clone, Default)]
pub struct Writer(Arc<Mutex<Queue>>);

impl Writer {
    pub fn send(&self, key: &str, job: impl FnOnce() + Send + 'static) {
        let mut q = self.queue();
        q.asked += 1;
        q.waiting.retain(|w| w.0 != key);
        q.waiting.push((key.into(), Box::new(job)));
        if std::mem::replace(&mut q.running, true) { return }
        let me = self.clone();
        std::thread::spawn(move || loop {
            let job = { let mut q = me.queue(); if q.waiting.is_empty() { q.running = false; return } q.waiting.remove(0).1 };
            job();
        });
    }

    /// Taken before reading what the writes change; None while one is on its way, as the read could
    /// still find the old value.
    pub fn mark(&self) -> Option<u64> { let q = self.queue(); (!q.running).then_some(q.asked) }

    /// Nothing was written since `mark`, so what was read then still holds.
    pub fn unchanged(&self, mark: u64) -> bool { self.mark() == Some(mark) }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> { self.0.lock().unwrap_or_else(|e| e.into_inner()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn a_newer_write_replaces_the_one_waiting_and_outdates_a_read() {
        let writer = Writer::default();
        let mark = writer.mark().unwrap();
        let (go, gate) = channel::<()>();
        let (started, running) = channel();
        let (done, results) = channel();
        let write = |v: &'static str| { let done = done.clone(); move || done.send(v).unwrap() };
        writer.send("a", move || { started.send(()).unwrap(); gate.recv().unwrap() });
        running.recv().unwrap();
        for (key, v) in [("a", "a1"), ("b", "b1"), ("a", "a2")] { writer.send(key, write(v)) }
        assert!(writer.mark().is_none() && !writer.unchanged(mark), "a write is on its way");
        go.send(()).unwrap();
        assert_eq!([results.recv().unwrap(), results.recv().unwrap()], ["b1", "a2"]);
        while writer.mark().is_none() { std::thread::yield_now() }
        assert!(results.try_recv().is_err(), "a1 never ran");
        assert!(!writer.unchanged(mark), "a read from before the writes is old");
    }
}
