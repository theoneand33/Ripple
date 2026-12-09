//! The part of Controls that sets each display's brightness.

use rune::{El, col, el, icon, row};

use super::slider::{HEIGHT, Writer, slider};
use crate::brightness::{self, Display};
use crate::icons;
use crate::island::Island;

const GAP: f32 = 6.0;

/// Displays read and written together.
#[derive(Default)]
pub struct Group {
    pub displays: Vec<Display>,
    writer: Writer,
    loading: bool,
}

/// Apart, as finding external monitors takes seconds: neither holds up the other.
#[derive(Default)]
pub struct Brightness {
    pub built_in: Group,
    pub external: Group,
}

impl Brightness {
    /// The height it adds under the gap above it; 0 with no display to set.
    pub fn height(&self, gap: f32) -> f32 { match self.built_in.displays.len() + self.external.displays.len() { 0 => 0.0, n => gap + n as f32 * (HEIGHT + GAP) - GAP } }

    fn group(&mut self, external: bool) -> &mut Group { if external { &mut self.external } else { &mut self.built_in } }
}

impl Island {
    /// As Controls appears. External monitors are looked for only now: each look keeps their I2C bus busy.
    pub fn brightness_open(&mut self) {
        self.brightness_read(true);
        self.brightness_load();
    }

    /// Reads the panel, every second while Controls shows: its keys change it too.
    pub fn brightness_load(&mut self) { self.brightness_read(false) }

    /// A reading a change overtook is dropped, so it can't pull a slider back.
    fn brightness_read(&mut self, external: bool) {
        let Some(me) = self.me.clone() else { return };
        let group = self.controls.brightness.group(external);
        let Some(mark) = group.writer.mark().filter(|_| !group.loading) else { return };
        group.loading = true;
        std::thread::spawn(move || {
            let displays = if external { brightness::external() } else { brightness::built_in() };
            me.update_if(move |s, tx| {
                let group = s.controls.brightness.group(external);
                group.loading = false;
                if !group.writer.unchanged(mark) || group.displays == displays { return false }
                group.displays = displays;
                // The Island grows with its rows: animated, not at once.
                tx.animated();
                true
            });
        });
    }

    /// Shown at once; the display follows. Never 0, which turns some panels off.
    fn brightness_set(&mut self, external: bool, id: &str, percent: u8) {
        let percent = percent.max(1);
        let live = self.me.is_some();
        let group = self.controls.brightness.group(external);
        let Some(d) = group.displays.iter_mut().find(|d| d.id == id && d.percent != percent) else { return };
        d.percent = percent;
        let d = d.clone();
        if live { group.writer.send(id, move || if external { brightness::set_external(&d, percent) } else { brightness::set_built_in(&d, percent) }) }
    }
}

pub fn view(s: &Island) -> Option<El> {
    let Brightness { built_in, external } = &s.controls.brightness;
    if built_in.displays.is_empty() && external.displays.is_empty() { return None }
    let mut rows = col().key("brightness").role("group").label("Brightness").w_full().gap(GAP);
    for (d, outside) in built_in.displays.iter().map(|d| (d, false)).chain(external.displays.iter().map(|d| (d, true))) {
        let id = d.id.clone();
        rows = rows.child(row().key(format!("brightness-{outside}-{}", d.id)).w_full().h(HEIGHT).gap(8.0).center_y()
            .child(el().size(HEIGHT, HEIGHT).center().a11y_hidden().child(icon(&icons::SUN, 16.0).color(s.cfg.text())))
            .child(slider(s, "level", &d.name, d.percent, move |s, v| s.brightness_set(outside, &id, v))));
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store, Tab};
    use crate::island::{CANVAS, Mode};

    #[test]
    fn each_display_has_a_slider_that_stops_above_dark() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        (s.mode, s.tab) = (Mode::Large, Tab::Controls);
        let base = s.size().1;
        s.controls.brightness.built_in.displays = vec![Display::sample("Panel", 60)];
        s.controls.brightness.external.displays = vec![Display::sample("Monitor", 40)];
        assert_eq!(s.size().1, base + 10.0 + 2.0 * HEIGHT + GAP, "the Island grows with them");
        let mut rt = rune::Runtime::new(s, crate::island::view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        // The first slider found is the panel's: drag it past its left end.
        let (x, y) = rt.find("level").unwrap();
        rt.pointer_down(x, y);
        for step in 1..=10 { rt.pointer_move(x - step as f32 * 30.0, y); rt.frame(1.0 / 60.0); }
        rt.pointer_up(x - 300.0, y);
        rt.frame(1.0 / 60.0);
        let b = &rt.state.controls.brightness;
        assert_eq!((b.built_in.displays[0].percent, b.external.displays[0].percent), (1, 40));
    }
}
