//! Controls: quick toggles (Wi-Fi, Bluetooth, mute, keep awake, dark theme, Night Light, Do Not Disturb) and power actions (lock, sleep, restart,
//! shut down), each display's brightness (`brightness.rs`), and the volume of each app (`mixer.rs`). Restart and Shut Down ask for a second press, as they close every app.

use rune::{Color, El, col, el, icon, row, text};

use super::brightness::{self, Brightness};
use super::mixer::{self, Mixer};
use super::{Scrolls, accent, card};
use crate::config::Tab;
use crate::desktop::Switch;
use crate::icons;
use crate::island::Island;
use crate::system::{self, Power, Toggle};

#[derive(Default)]
pub struct Controls {
    /// Each toggle's state, by `Toggle::index`; None until read, or where the OS can't say.
    pub toggles: [Option<bool>; Toggle::ALL.len()],
    /// How often each was flipped: an answer from before the latest flip is dropped.
    flips: [u32; Toggle::ALL.len()],
    /// Restart or Shut Down, pressed once: the next press does it.
    pub armed: Option<Power>,
    pub brightness: Brightness,
    pub mixer: Mixer,
}

const GAP: f32 = 10.0;

/// The Large Island's height: the buttons', and the sliders under them.
pub fn height(s: &Island) -> f32 { super::size(Tab::Controls).1 + s.controls.brightness.height(GAP) + s.controls.mixer.height(GAP) }

impl Controls {
    /// Shows what the OS says of a toggle, asked after its `flip`th flip.
    fn answer(&mut self, t: Toggle, flip: u32, on: Option<bool>) { if self.flips[t.index()] == flip { self.toggles[t.index()] = on } }
}

impl Island {
    /// Reads every toggle, as the tab (or its Overview tile) appears.
    pub fn controls_load(&mut self) {
        self.controls.armed = None;
        self.brightness_open();
        self.mixer_open();
        let Some(me) = self.me.clone() else { return };
        // One thread each: a hung tool mustn't hold up the others.
        for t in Toggle::ALL {
            let flip = self.controls.flips[t.index()];
            me.spawn(move || system::toggle(t), move |s, on| s.controls.answer(t, flip, on));
        }
    }

    /// Flips a toggle at once, then shows what the OS made of it.
    fn controls_flip(&mut self, t: Toggle) {
        let i = t.index();
        let Some(on) = self.controls.toggles[i] else { return };
        self.controls.toggles[i] = Some(!on);
        self.controls.flips[i] += 1;
        let flip = self.controls.flips[i];
        self.controls.armed = None;
        let Some(me) = self.me.clone() else { return };
        me.spawn(move || { system::set_toggle(t, !on); system::toggle(t) }, move |s, now| s.controls.answer(t, flip, now));
    }

    fn controls_power(&mut self, p: Power) {
        let asks = matches!(p, Power::Restart | Power::ShutDown);
        if asks && self.controls.armed != Some(p) { self.controls.armed = Some(p); return }
        self.controls.armed = None;
        system::power(p);
    }
}

pub fn view(s: &Island, layer: &mut Vec<El>) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let mut toggles = row().key("controls-toggles").w_full().gap(10.0);
    // The desktop's switches, three to a row: wide enough for their names, and low to leave room.
    let mut switches = row().key("controls-switches").w_full().gap(10.0);
    for t in Toggle::ALL {
        let (name, glyph, tint) = match t {
            Toggle::Wifi => ("Wi-Fi", &icons::WIFI, accent::blue()),
            Toggle::Bluetooth => ("Bluetooth", &icons::BLUETOOTH, accent::bluetooth()),
            Toggle::Mute => ("Mute", &icons::VOLUME_X, accent::orange()),
            Toggle::KeepAwake => ("Keep Awake", &icons::COFFEE, accent::teal()),
            Toggle::Desktop(Switch::Dark) => ("Dark Theme", &icons::CONTRAST, accent::indigo()),
            Toggle::Desktop(Switch::NightLight) => ("Night Light", &icons::EYE_CARE, accent::orange()),
            Toggle::Desktop(Switch::Quiet) => ("Do Not Disturb", &icons::BELL_OFF, accent::indigo()),
        };
        let state = s.controls.toggles[t.index()];
        let on = state == Some(true);
        let status = match state { Some(true) => "On", Some(false) => "Off", None => "Unavailable" };
        let ink = if on { tint } else { fg.alpha(if state.is_some() { fg.a } else { 0.4 * fg.a }) };
        let low = matches!(t, Toggle::Desktop(_));
        let glyph = icon(glyph, if low { 18.0 } else { 20.0 }).color(ink).a11y_hidden();
        let name_text = text(name).font(s.cfg.font(if low { 12.0 } else { 13.0 }, 700.0)).color(ink).truncate().a11y_hidden();
        let status = text(status).font(s.cfg.font(11.0, 400.0)).color(muted).truncate().a11y_hidden();
        let body = if low { row().h(42.0).px(10.0).gap(8.0).center_y().child(glyph).child(col().w(0.0).grow(1.0).min_w(0.0).child(name_text).child(status)) }
            else { col().padding(10.0).gap(6.0).child(glyph).child(name_text).child(status) };
        let toggle = body.key(format!("toggle-{name}")).role("switch").label(name).checked(on).focusable(state.is_some()).disabled(state.is_none())
            .w(0.0).grow(1.0).min_w(0.0).radius(s.cfg.radius(16.0))
            .fill(if on { tint.alpha(0.22) } else { card(fg) }).hover(if on { tint.alpha(0.3) } else { fg.alpha(0.14 * fg.a) }).press_scale(0.97)
            .on_press(move |s: &mut Island| s.controls_flip(t));
        if low { switches = switches.child(toggle) } else { toggles = toggles.child(toggle) }
    }
    let mut actions = row().key("controls-power").w_full().gap(10.0);
    for p in [Power::Lock, Power::Sleep, Power::Restart, Power::ShutDown] {
        let (name, glyph) = match p {
            Power::Lock => ("Lock", &icons::LOCK),
            Power::Sleep => ("Sleep", &icons::MOON),
            Power::Restart => ("Restart", &icons::ROTATE_CCW),
            Power::ShutDown => ("Shut Down", &icons::POWER),
        };
        let armed = s.controls.armed == Some(p);
        let (label, ink): (&str, Color) = if armed { ("Confirm", accent::red()) } else { (name, fg) };
        actions = actions.child(
            col().key(format!("power-{name}")).role("button").label(if armed { format!("Confirm {name}") } else { name.to_string() }).focusable(true)
                .w(0.0).grow(1.0).min_w(0.0).py(10.0).gap(6.0).items_center().radius(s.cfg.radius(16.0))
                .fill(if armed { accent::red().alpha(0.22) } else { card(fg) }).hover(fg.alpha(0.14 * fg.a)).press_scale(0.97)
                .on_press(move |s: &mut Island| s.controls_power(p))
                .child(el().size(32.0, 32.0).center().radius(s.cfg.radius(16.0)).fill(ink.alpha(0.12)).a11y_hidden().child(icon(glyph, 16.0).color(ink)))
                .child(text(label).font(s.cfg.font(12.0, 600.0)).color(ink).truncate().a11y_hidden()),
        );
    }
    // What comes and goes sits last, so Restart and Shut Down hold still.
    let mut body = col().key("controls-body").w_full().px(16.0).pt(14.0).pb(14.0).gap(GAP).child(toggles).child(switches).child(actions);
    if let Some(brightness) = brightness::view(s) { body = body.child(brightness) }
    if let Some(mixer) = mixer::view(s, layer) { body = body.child(mixer) }
    col().key("controls").w_full().h_full().scrolls().child(body)
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Store, Tab};
    use crate::island::{Island, Mode};
    use crate::system::{Power, Toggle};

    #[test]
    fn restart_and_shut_down_ask_twice_and_flips_skip_unknown_toggles() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        (s.mode, s.tab) = (Mode::Large, Tab::Controls);
        s.controls_power(Power::Restart);
        assert_eq!(s.controls.armed, Some(Power::Restart), "the first press only arms");
        s.controls_power(Power::ShutDown);
        assert_eq!(s.controls.armed, Some(Power::ShutDown), "another action re-arms instead of running");
        s.controls.toggles = [Some(false), None, Some(true), Some(false), None, None, None];
        s.controls_flip(Toggle::Bluetooth);
        s.controls_flip(Toggle::Mute);
        s.controls_flip(Toggle::KeepAwake);
        assert_eq!(s.controls.toggles, [Some(false), None, Some(false), Some(true), None, None, None], "an unknown toggle stays put; a known one flips");
        assert_eq!(s.controls.armed, None, "a toggle disarms");
    }

    #[test]
    fn an_answer_from_before_a_flip_is_dropped() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        let i = Toggle::Mute.index();
        s.controls.answer(Toggle::Mute, 0, Some(false));
        s.controls_flip(Toggle::Mute);
        s.controls.answer(Toggle::Mute, 0, Some(false));
        assert_eq!(s.controls.toggles[i], Some(true), "read before the flip");
        s.controls.answer(Toggle::Mute, 1, Some(false));
        assert_eq!(s.controls.toggles[i], Some(false), "what the OS made of it");
    }
}
