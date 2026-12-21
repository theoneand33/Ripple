//! System-wide shortcuts. What is registered is a chord, and a press does whatever the settings
//! give that chord to at that moment: renaming, reordering or regrouping an app leaves its
//! registration alone, a chord moved to another app takes the registration with it, and one no
//! setting has any more is released.

use rune::{Shortcut, ShortcutError, ShortcutId, Tx};

use crate::config::Config;
use crate::island::{Host, Island};

/// What a system-wide shortcut does.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Hotkey {
    /// Opens Large Mode, or closes it again.
    Large,
    /// Takes a screenshot and opens Screen Text on it.
    Screenshot,
    /// Turns presentation privacy on or off.
    Presenting,
    /// Opens the quick app at this place in the settings it was read from; another change to
    /// them can move it, so nothing keeps one.
    App(usize),
}

impl Hotkey {
    /// Ripple's own shortcuts, as Settings → General lists them.
    pub const OWN: [Hotkey; 3] = [Hotkey::Large, Hotkey::Screenshot, Hotkey::Presenting];

    pub fn all(cfg: &Config) -> impl Iterator<Item = Hotkey> + use<> {
        Hotkey::OWN.into_iter().chain((0..cfg.quick_apps.len()).map(Hotkey::App))
    }

    /// Its chord in the settings, as Rune spells it; empty is off.
    fn text(self, cfg: &Config) -> &str {
        match self { Hotkey::Large => &cfg.hotkey, Hotkey::Screenshot => &cfg.screenshot_hotkey, Hotkey::Presenting => &cfg.presenting_hotkey, Hotkey::App(i) => cfg.quick_apps.get(i).map_or("", |a| &a.hotkey) }
    }

    pub fn chord(self, cfg: &Config) -> Option<Shortcut> {
        let text = self.text(cfg).trim();
        // Most apps have none: no parse, no error to build.
        if text.is_empty() { None } else { text.parse().ok() }
    }

    pub fn set_chord(self, cfg: &mut Config, next: Option<&Shortcut>) {
        let text = next.map_or(String::new(), Shortcut::to_string);
        match self {
            Hotkey::Large => cfg.hotkey = text,
            Hotkey::Screenshot => cfg.screenshot_hotkey = text,
            Hotkey::Presenting => cfg.presenting_hotkey = text,
            Hotkey::App(i) => if let Some(a) = cfg.quick_apps.get_mut(i) { a.hotkey = text },
        }
    }

    pub fn name(self, cfg: &Config) -> String {
        match self {
            Hotkey::Large => "Open Large Mode".into(),
            Hotkey::Screenshot => "Take a screenshot".into(),
            Hotkey::Presenting => "Turn presentation privacy on or off".into(),
            Hotkey::App(i) => format!("Open {}", cfg.quick_apps.get(i).map_or("", |a| a.app.name.trim())),
        }
    }

    /// What `chord` does: the first setting that has it, should an edited file give it to two.
    pub fn of(cfg: &Config, chord: &Shortcut) -> Option<Hotkey> {
        Hotkey::all(cfg).find(|h| h.chord(cfg).as_ref() == Some(chord))
    }

    /// Every chord the settings ask for, once each, with what it does.
    pub fn wanted(cfg: &Config) -> Vec<(Shortcut, String)> {
        Hotkey::all(cfg).filter_map(|h| Some((h, h.chord(cfg)?))).filter(|(h, k)| Hotkey::of(cfg, k) == Some(*h)).map(|(h, k)| (k, h.name(cfg))).collect()
    }
}

/// A chord as the recorders show it: Ctrl+Alt+F, or ⌃⌥F on a Mac.
fn caps(chord: &Shortcut) -> String { chord.keycaps().join(if cfg!(target_os = "macos") { "" } else { "+" }) }

/// Why `which` can't have `chord`: Ripple uses it for something else, or the OS said `error`.
pub fn refusal(cfg: &Config, which: Hotkey, chord: &Shortcut, error: Option<&ShortcutError>) -> Option<String> {
    if let Some(owner) = Hotkey::of(cfg, chord).filter(|h| *h != which) { return Some(format!("{} is already used in Ripple: {}.", caps(chord), owner.name(cfg))) }
    Some(match error? {
        ShortcutError::Conflict => format!("{} is already used by another program.", caps(chord)),
        e => rune_kit::shortcut_error_message(e, Some(chord)),
    })
}

/// Takes the registrations no setting asks for any more out of `held`.
fn unwanted<Id>(held: &mut Vec<(Shortcut, Id)>, cfg: &Config) -> Vec<Id> {
    held.extract_if(.., |(chord, _)| Hotkey::of(cfg, chord).is_none()).map(|(_, id)| id).collect()
}

impl Host {
    /// Registers `chord`; `name` is what Wayland's portal tells the user it does. Blocks while the
    /// portal asks. The settings decide what a press does, so save the chord there too.
    pub fn hold_hotkey(&self, chord: Shortcut, name: &str) -> Result<(), ShortcutError> {
        let key = chord.clone();
        // An empty portal id is the chord's own.
        let id = match self {
            Host::Window(h) => h.register_shortcut_named(chord.clone(), "", name, move |s, tx| {
                let token = tx.activation_token().map(str::to_string);
                s.hotkey_pressed(&key, token, tx)
            }),
            Host::Overlay(h, app, _) => {
                let h = h.clone();
                app.register_shortcut_named(chord.clone(), "", name, move |_, tx| {
                    let (token, key) = (tx.activation_token().map(str::to_string), key.clone());
                    h.update(move |s, tx| s.hotkey_pressed(&key, token, tx));
                })
            }
        }?;
        // A chord cleared while the portal was asking goes again.
        self.update(move |s, _| { s.hotkeys.push((chord, id)); s.release_hotkeys() });
        Ok(())
    }

    /// Registers these chords, at launch or after an import, and tells of those refused. Off the
    /// UI thread: on Wayland each may wait for the user.
    pub fn hold_hotkeys(&self, chords: Vec<(Shortcut, String)>) {
        if chords.is_empty() { return }
        let me = self.clone();
        // Queued: Rune takes shortcuts only once the app runs, which is after the Island starts.
        self.update(move |_, _| { std::thread::spawn(move || {
            let refused: Vec<(Shortcut, ShortcutError)> = chords.into_iter().filter_map(|(k, name)| me.hold_hotkey(k.clone(), &name).err().map(|e| (k, e))).collect();
            if !refused.is_empty() { me.update(move |s, _| s.hotkeys_refused(refused)) }
        }); });
    }

    fn release_hotkey(&self, id: ShortcutId) {
        let done = match self { Host::Window(h) => h.unregister_shortcut(id), Host::Overlay(_, app, _) => app.unregister_shortcut(id) };
        if let Err(e) = done { eprintln!("Ripple: {e}") }
    }
}

impl Island {
    /// Releases the chords no setting has any more. Off the UI thread: Wayland's portal binds the rest anew.
    pub fn release_hotkeys(&mut self) {
        let Some(me) = self.me.clone() else { return };
        let gone = unwanted(&mut self.hotkeys, &self.store.get());
        if !gone.is_empty() { std::thread::spawn(move || for id in gone { me.release_hotkey(id) }); }
    }

    fn hotkeys_refused(&mut self, refused: Vec<(Shortcut, ShortcutError)>) {
        for (chord, e) in &refused { eprintln!("Ripple: the shortcut {chord} is off: {e}") }
        // A desktop without global shortcuts would say so at every launch: Settings shows that one.
        let taken: Vec<String> = refused.iter().filter(|r| r.1 == ShortcutError::Conflict).map(|r| caps(&r.0)).collect();
        if !taken.is_empty() { self.script_alert(format!("{} taken by another program", taken.join(", "))) }
        if let Some(settings) = &self.settings_app { settings.update(move |s, _| s.hotkeys_refused(refused)) }
    }

    /// The OS gives a chord Ripple holds to Ripple alone, so a recorder waiting for one never sees
    /// it: the press goes to the recorder instead, which refuses it.
    fn hotkey_pressed(&mut self, chord: &Shortcut, token: Option<String>, tx: &mut Tx) {
        match (&self.settings_app, self.me.clone()) {
            (Some(settings), Some(me)) if settings.is_visible() => {
                let chord = chord.clone();
                settings.update(move |s, _| if !s.recorded_own(&chord) { me.update(move |s, tx| s.run_hotkey(&chord, token, tx)) });
            }
            _ => self.run_hotkey(chord, token, tx),
        }
    }

    fn run_hotkey(&mut self, chord: &Shortcut, token: Option<String>, tx: &mut Tx) {
        match Hotkey::of(&self.cfg, chord) {
            Some(Hotkey::Large) => self.hotkey_with(token, tx),
            Some(Hotkey::Screenshot) => self.screenshot(),
            Some(Hotkey::Presenting) => self.toggle_presenting(tx),
            Some(Hotkey::App(i)) => if let Some(a) = self.cfg.quick_apps.get(i) { crate::tabs::open_quick_app(&a.app) },
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Launcher, QuickApp};

    fn app(name: &str, hotkey: &str) -> Launcher {
        Launcher { hotkey: hotkey.into(), ..Launcher::from(QuickApp { name: name.into(), launch: name.into() }) }
    }

    fn key(chord: &str) -> Shortcut { chord.parse().unwrap() }

    #[test]
    fn a_chord_follows_its_app_and_is_released_with_it() {
        let mut cfg = Config { quick_apps: vec![app("Files", "ctrl+alt+f"), app("Mail", "alt+ctrl+m")], ..Config::default() };
        let mut held = vec![(key("ctrl+alt+space"), 0), (key("ctrl+alt+f"), 1), (key("ctrl+alt+m"), 2)];
        assert_eq!(Hotkey::of(&cfg, &key("ctrl+alt+m")), Some(Hotkey::App(1)), "however the file spells it");
        cfg.quick_apps.swap(0, 1);
        cfg.quick_apps[0].app.name = "Post".into();
        assert!(unwanted(&mut held, &cfg).is_empty(), "moved and renamed, both stay registered");
        assert_eq!(Hotkey::of(&cfg, &key("ctrl+alt+m")).map(|h| h.name(&cfg)), Some("Open Post".into()));
        let mail = cfg.quick_apps.remove(0);
        cfg.screenshot_hotkey = "ctrl+alt+m".into();
        assert!(unwanted(&mut held, &cfg).is_empty(), "the chord went to the screenshot");
        assert_eq!(Hotkey::of(&cfg, &key(&mail.hotkey)), Some(Hotkey::Screenshot));
        cfg.screenshot_hotkey.clear();
        cfg.hotkey.clear();
        assert_eq!((unwanted(&mut held, &cfg), held), (vec![0, 2], vec![(key("ctrl+alt+f"), 1)]));
    }

    #[test]
    fn a_chord_two_settings_have_is_registered_once_for_the_first() {
        let cfg = Config { quick_apps: vec![app("Files", "ctrl+alt+space"), app("Mail", "ctrl+alt+m"), app("Post", "ctrl+alt+m"), app("Off", ""), app("Bad", "ctrl+nope")], ..Config::default() };
        let wanted = Hotkey::wanted(&cfg);
        assert_eq!(wanted, [(key("ctrl+alt+space"), "Open Large Mode".to_string()), (key("ctrl+alt+m"), "Open Mail".to_string())]);
        let why = |i, chord| refusal(&cfg, Hotkey::App(i), &key(chord), Some(&ShortcutError::Conflict)).unwrap();
        assert!(why(0, "ctrl+alt+space").ends_with("used in Ripple: Open Large Mode.") && why(2, "ctrl+alt+m").ends_with("used in Ripple: Open Mail."));
        assert!(why(1, "ctrl+alt+m").ends_with("used by another program."), "its own, taken elsewhere");
        assert_eq!(refusal(&cfg, Hotkey::App(1), &key("ctrl+alt+m"), None), None);
    }
}
