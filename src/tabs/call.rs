//! A call or meeting: its length as a live activity, and here the controls that work for its app.
//! Discord's own calls, which its API reports, keep their live activity and the Discord tab.

use rune::{El, col, el, icon, row, text};

use super::{Live, accent, discord, empty};
use crate::calls::{self, App};
use crate::icons;
use crate::island::Island;

#[derive(Default)]
pub struct Calls {
    /// The call app recording the microphone, and since when (wall-clock seconds).
    pub detected: Option<(App, f64)>,
    /// The input actually in use and its OS mute. Never unmute automatically on loss of detection.
    mic: Option<(String, bool)>,
}

impl Island {
    /// A poll's finding: the call app recording the microphone (None for none), and the
    /// microphone's mute. A call goes on while the same app records; its length counts from `now`.
    pub fn calls_set(&mut self, app: Option<App>, mic: Option<(String, bool)>, now: f64) -> bool {
        let before = self.calls.detected;
        self.calls.detected = app.map(|app| match self.calls.detected {
            Some((was, since)) if was == app => (app, since),
            _ => (app, now),
        });
        let old = std::mem::replace(&mut self.calls.mic, app.and(mic));
        before != self.calls.detected || old != self.calls.mic
    }

    /// Mutes or unmutes the microphone for every app, then reads back what the OS made of it.
    fn call_mute(&mut self) {
        let Some(call) = current(self) else { return };
        let Some((id, muted)) = self.calls.mic.clone() else { return };
        let Some(me) = self.me.clone() else { return };
        me.spawn(move || {
            let read = calls::set_muted(call.0, &id, !muted);
            (id, read)
        }, move |s, (id, read)| {
            if current(s) == Some(call) && s.calls.mic.as_ref().is_some_and(|m| m.0 == id) {
                s.calls.mic = read.map(|on| (id, on));
            }
        });
    }
}

/// The call this tab shows: the one found, unless it is Discord's and Discord's API shows it.
pub fn current(s: &Island) -> Option<(App, f64)> {
    if !s.cfg.call_controls { return None }
    s.calls.detected.filter(|(app, _)| *app != App::Discord || !discord::in_call(s))
}

fn length(since: f64) -> String { calls::duration(crate::date::wall() - since) }

/// The call as a live activity: Discord's, else the one found, with its length; red while muted.
pub fn live(s: &Island) -> Option<Live> {
    discord::live(s).or_else(|| {
        let (app, since) = current(s)?;
        if s.cfg.hidden_tabs.contains(&crate::config::Tab::Call) { return None }
        let muted = s.calls.mic.as_ref().is_some_and(|m| m.1);
        let length = length(since);
        let (key, glyph, tint) = if muted { ("meeting-muted", &icons::MIC_OFF, accent::red()) } else { ("meeting", &icons::PHONE, accent::green()) };
        let spoken = format!("{} call, {length}{}", app.name(), if muted { ", microphone muted" } else { "" });
        Some(Live { key, glyph, tint, label: length, spoken, progress: None })
    })
}

/// A round button with its name under it: tinted red while `on` (muted).
fn control(s: &Island, key: &str, glyph: &'static rune::Icon, label: &str, caption: &str, on: bool) -> El {
    let fg = s.cfg.text();
    let (fill, ink) = if on { (accent::red().alpha(0.22), accent::red()) } else { (fg.alpha(0.1 * fg.a), fg) };
    col().gap(6.0).items_center()
        .child(el().key(key).role("button").label(label).focusable(true)
            .size(52.0, 52.0).center().radius(s.cfg.radius(26.0)).fill(fill)
            .hover(if on { accent::red().alpha(0.3) } else { fg.alpha(0.18 * fg.a) }).press(fg.alpha(0.26 * fg.a)).press_scale(0.96)
            .child(icon(glyph, 24.0).color(ink).a11y_hidden()))
        .child(text(caption).font(s.cfg.font(12.0, 500.0)).color(fg.alpha(0.7 * fg.a)).a11y_hidden())
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let root = col().key("call").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0);
    let Some((app, since)) = current(s) else {
        return root.child(text("Call").font(s.cfg.font(17.0, 700.0)).color(fg)).child(empty(s, "Not in a call"));
    };
    let header = row().key("call-header").w_full().gap(8.0).center_y()
        .child(icon(&icons::PHONE, 16.0).color(accent::green()).a11y_hidden())
        .child(text(format!("{} call", app.name())).font(s.cfg.font(17.0, 700.0)).color(fg).truncate().grow(1.0).min_w(0.0))
        .child(text(length(since)).key("call-length").font(s.cfg.font(15.0, 600.0).features("'tnum' 1")).color(muted));
    let (controls, note) = match s.calls.mic.as_ref().map(|m| m.1) {
        Some(on) => (
            row().key("call-controls").w_full().gap(20.0).justify_center()
                .child(control(s, "call-mute", if on { &icons::MIC_OFF } else { &icons::MIC }, if on { "Unmute this microphone for all apps" } else { "Mute this microphone for all apps" }, if on { "Unmute" } else { "Mute" }, on)
                    .on_press(Island::call_mute)),
            "Affects all apps using this mic, even after the call.".to_string(),
        ),
        None => (row(), format!("Your microphone can't be muted from here: use {}'s own controls.", app.name())),
    };
    root.child(header).child(controls).child(el().grow(1.0))
        .child(text(note).key("call-note").font(s.cfg.font(12.0, 400.0)).color(muted).wrap().align(rune::Align::Center).w_full())
}

#[cfg(test)]
mod tests {
    use crate::calls::App;
    use crate::config::{Config, Store, Tab};
    use crate::island::Island;

    fn island(cfg: Config) -> Island { Island::new(Store::memory(cfg), Vec::new()) }

    #[test]
    fn a_found_call_keeps_its_start_while_its_app_records_and_shows_its_tab() {
        let mut s = island(Config { hidden_tabs: Vec::new(), ..Config::default() });
        assert!(!s.visible_tabs().contains(&Tab::Call), "no call, no tab");
        let mic = |on| Some(("42".into(), on));
        assert!(s.calls_set(Some(App::Zoom), mic(false), 100.0));
        assert!(!s.calls_set(Some(App::Zoom), mic(false), 103.0), "the same call");
        assert_eq!(super::current(&s), Some((App::Zoom, 100.0)));
        assert!(s.visible_tabs().contains(&Tab::Call));
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting"));
        s.calls_set(Some(App::Zoom), mic(true), 106.0);
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting-muted"));
        s.calls_set(Some(App::Browser), None, 109.0);
        assert_eq!((super::current(&s), s.calls.mic.as_ref()), (Some((App::Browser, 109.0)), None), "another app: another call, and no mute where none is offered");
        s.calls_set(None, None, 112.0);
        assert!(super::current(&s).is_none() && super::live(&s).is_none() && !s.visible_tabs().contains(&Tab::Call));
    }

    #[test]
    fn the_setting_turns_found_calls_off() {
        let mut s = island(Config { call_controls: false, ..Config::default() });
        s.calls_set(Some(App::Teams), None, 1.0);
        assert!(super::live(&s).is_none());
    }

    #[test]
    fn discords_own_call_wins_over_finding_discord_recording() {
        let mut s = island(Config { hidden_tabs: Vec::new(), discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
        s.calls_set(Some(App::Discord), None, 1.0);
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting"), "Discord's API knows of no call: the one found shows");
        let member = crate::discord::Member { id: "1".into(), name: "Ada".into(), avatar: None, speaking: false, muted: false, deafened: false };
        s.discord_set(Ok(crate::discord::Voice { channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: vec![member] }), mute: false, deaf: false }));
        assert_eq!(super::live(&s).map(|l| l.key), Some("call"), "Discord's own activity, once");
        assert!(super::current(&s).is_none() && !s.visible_tabs().contains(&Tab::Call));
        s.cfg.hidden_tabs.push(Tab::Discord);
        assert!(super::live(&s).is_none(), "hiding Discord also hides its call");
    }
}
