//! The part of Controls that sets each app's volume and picks the output.

use rune::{El, Tx, col, el, icon, row};
use rune_kit::{Select, SelectAppearance};

use super::slider::{HEIGHT, Writer, slider};
use super::{accent, card};
use crate::audio::{self, Audio};
use crate::icons;
use crate::island::Island;

const GAP: f32 = 6.0;
/// The `open_select` name while the output's menu is open.
const MENU: &str = "output";

#[derive(Default)]
pub struct Mixer {
    pub audio: Audio,
    writer: Writer,
    loading: bool,
}

impl Mixer {
    /// Takes a reading. An app that paused keeps its row while the tab is open, so the rows don't jump
    /// under the pointer; one only ever paused has none.
    fn take(&mut self, mut audio: Audio) -> bool {
        audio.apps.retain(|a| a.playing || self.audio.apps.iter().any(|b| b.id == a.id));
        let changed = self.audio != audio;
        self.audio = audio;
        changed
    }

    /// The output row shows where there is a choice.
    fn rows(&self) -> usize { self.audio.apps.len() + usize::from(self.audio.outputs.len() > 1) }

    /// The height it adds under the gap above it; 0 with nothing to show.
    pub fn height(&self, gap: f32) -> f32 { match self.rows() { 0 => 0.0, n => gap + n as f32 * (HEIGHT + GAP) - GAP } }
}

impl Island {
    /// As Controls appears.
    pub fn mixer_open(&mut self) {
        self.controls.mixer.audio.apps.retain(|a| a.playing);
        self.mixer_load();
    }

    /// Reads what plays, every second while Controls shows. A reading a change overtook is dropped, so it
    /// can't pull a slider back.
    pub fn mixer_load(&mut self) {
        let Some(me) = self.me.clone() else { return };
        let mixer = &mut self.controls.mixer;
        let Some(mark) = mixer.writer.mark().filter(|_| !mixer.loading) else { return };
        mixer.loading = true;
        std::thread::spawn(move || {
            let audio = audio::read();
            me.update_if(move |s, tx| {
                s.controls.mixer.loading = false;
                // The Island grows with its rows: animated, not at once.
                s.controls.mixer.writer.unchanged(mark) && s.mixer_take(audio) && { tx.animated(); true }
            });
        });
    }

    /// Shows a reading; true when it changed anything.
    fn mixer_take(&mut self, audio: Audio) -> bool {
        // Its menu goes with the output row, so it can't stay open.
        if audio.outputs.len() < 2 && self.open_select == Some(MENU) { self.open_select = None }
        self.controls.mixer.take(audio)
    }

    /// Shown at once; the OS follows.
    fn mixer_write(&mut self, key: &str, job: impl FnOnce() + Send + 'static) { if self.me.is_some() { self.controls.mixer.writer.send(key, job) } }

    fn mixer_volume(&mut self, app: &str, percent: u8) {
        let Some(a) = self.controls.mixer.audio.apps.iter_mut().find(|a| a.id == app && a.volume != percent) else { return };
        a.volume = percent;
        let app = app.to_string();
        self.mixer_write(&format!("volume {app}"), move || audio::set_volume(&app, percent));
    }

    fn mixer_mute(&mut self, app: &str) {
        let Some(a) = self.controls.mixer.audio.apps.iter_mut().find(|a| a.id == app) else { return };
        a.muted = !a.muted;
        let (app, muted) = (app.to_string(), a.muted);
        self.mixer_write(&format!("mute {app}"), move || audio::set_muted(&app, muted));
    }

    fn mixer_output(&mut self, name: &str) {
        let outputs = &mut self.controls.mixer.audio.outputs;
        let Some(id) = outputs.iter().find(|o| o.name == name).map(|o| o.id.clone()) else { return };
        for o in outputs.iter_mut() { o.current = o.id == id }
        self.mixer_write("output", move || audio::set_output(&id));
    }
}

pub fn view(s: &Island, layer: &mut Vec<El>) -> Option<El> {
    let mixer = &s.controls.mixer;
    if mixer.rows() == 0 { return None }
    let fg = s.cfg.text();
    let mut rows = col().key("mixer").role("group").label("Volume").w_full().gap(GAP);
    if mixer.audio.outputs.len() > 1 {
        let names: Vec<&str> = mixer.audio.outputs.iter().map(|o| o.name.as_str()).collect();
        rows = rows.child(row().key("mixer-output").w_full().h(HEIGHT).gap(8.0).center_y()
            .child(el().size(HEIGHT, HEIGHT).center().a11y_hidden().child(icon(&icons::HEADPHONES, 16.0).color(fg)))
            // A field, as a long device name would push an inline one out of the row.
            .child(el().w(0.0).grow(1.0).min_w(0.0).child(Select::new("output", &names).label("Output").appearance(SelectAppearance::Field).fill().menu_width(340.0).placeholder("Choose")
                .current(mixer.audio.outputs.iter().find(|o| o.current).map(|o| o.name.as_str()))
                .open(s.open_select == Some(MENU))
                .on_toggle(|s: &mut Island| s.open_select = if s.open_select == Some(MENU) { None } else { Some(MENU) })
                .on_close(|s: &mut Island| s.open_select = None)
                .on_choose(|s: &mut Island, name: &str, _: &mut Tx| { s.open_select = None; s.mixer_output(name) })
                .build(&s.cfg.kit(), layer))));
    }
    for a in &mixer.audio.apps {
        let (id, muted_id) = (a.id.clone(), a.id.clone());
        let (glyph, ink, fill) = if a.muted { (&icons::VOLUME_X, accent::orange(), accent::orange().alpha(0.22)) } else { (&icons::VOLUME, fg, card(fg)) };
        rows = rows.child(row().key(format!("mixer-{}", a.id)).w_full().h(HEIGHT).gap(8.0).center_y()
            .child(el().key("mute").role("switch").label(format!("Mute {}", a.name)).checked(a.muted).focusable(true)
                .size(HEIGHT, HEIGHT).center().radius(s.cfg.radius(HEIGHT / 2.0)).fill(fill).hover(fg.alpha(0.14 * fg.a)).press_scale(0.97)
                .on_press(move |s: &mut Island| s.mixer_mute(&muted_id))
                .child(icon(glyph, 16.0).color(ink).a11y_hidden()))
            .child(slider(s, "volume", &a.name, a.volume, move |s, v| s.mixer_volume(&id, v)).opacity(if a.muted { 0.6 } else { 1.0 })));
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{App, Output};
    use crate::config::{Config, Store, Tab};
    use crate::island::{CANVAS, Mode};

    fn app(name: &str, volume: u8, playing: bool) -> App { App { id: name.into(), name: name.into(), volume, muted: false, playing } }

    fn island(audio: Audio) -> Island {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        (s.mode, s.tab) = (Mode::Large, Tab::Controls);
        s.controls.mixer.audio = audio;
        s
    }

    #[test]
    fn an_app_that_pauses_keeps_its_row_until_controls_opens_again() {
        let mut s = island(Audio::default());
        let names = |s: &Island| s.controls.mixer.audio.apps.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
        let reading = |firefox| Audio { apps: vec![app("firefox", 50, firefox), app("idle", 50, false)], outputs: Vec::new() };
        assert!(s.controls.mixer.take(reading(true)));
        assert_eq!(names(&s), ["firefox"], "one that hasn't played has no row");
        assert!(s.controls.mixer.take(reading(false)));
        assert_eq!(names(&s), ["firefox"]);
        assert!(!s.controls.mixer.take(reading(false)), "the same reading draws nothing");
        s.mixer_open();
        assert!(names(&s).is_empty());
    }

    #[test]
    fn unplugging_the_second_output_closes_its_menu() {
        let outputs = |n: usize| Audio { outputs: vec![Output::default(); n], ..Audio::default() };
        let mut s = island(outputs(3));
        s.open_select = Some(MENU);
        s.mixer_take(outputs(2));
        assert_eq!(s.open_select, Some(MENU));
        s.mixer_take(outputs(1));
        assert_eq!(s.open_select, None);
    }

    #[test]
    fn the_island_grows_with_the_rows_up_to_the_display() {
        let base = island(Audio::default()).size().1;
        let apps = |n: usize| Audio { apps: (0..n).map(|i| app(&i.to_string(), 50, true)).collect(), outputs: Vec::new() };
        let one_output = Audio { outputs: vec![Output::default()], ..Audio::default() };
        assert_eq!(island(one_output).size().1, base, "one output is no choice");
        assert_eq!(island(apps(2)).size().1, base + 10.0 + 2.0 * HEIGHT + GAP);
        let s = island(apps(40));
        assert!(s.size().1 <= s.placement.max_h(), "{}", s.size().1);
    }

    #[test]
    fn sliders_take_the_pointer_and_the_arrow_keys() {
        let mut rt = rune::Runtime::new(island(Audio { apps: vec![app("firefox", 50, true)], outputs: Vec::new() }), crate::island::view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let level = |rt: &rune::Runtime<Island>| rt.state.controls.mixer.audio.apps[0].volume;
        let (x, y) = rt.find("volume").unwrap();
        rt.pointer_down(x, y);
        for step in 1..=6 { rt.pointer_move(x + step as f32 * 10.0, y); rt.frame(1.0 / 60.0); }
        rt.pointer_up(x + 60.0, y);
        rt.frame(1.0 / 60.0);
        let dragged = level(&rt);
        assert!((60..80).contains(&dragged), "{dragged}");
        rt.update(|_, tx| tx.focus("volume", true));
        rt.frame(1.0 / 60.0);
        rt.key(rune::KeyEvent { key: rune::Key::Left, mods: rune::Mods::default() });
        rt.frame(1.0 / 60.0);
        assert_eq!((level(&rt), rt.state.tab), (dragged - 5, Tab::Controls), "an arrow moves the slider, not the tab");
    }
}
