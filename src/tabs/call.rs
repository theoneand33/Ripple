//! A call or meeting: its length as a live activity, and here the controls that work for its app.
//! Discord's own calls, which its API reports, keep their live activity and the Discord tab.

use std::time::Instant;

use rune::{El, col, el, icon, row, text};

use super::{Live, accent, discord, empty};
use crate::calls::{self, App};
use crate::config::Tab;
use crate::icons;
use crate::island::Island;

#[derive(Default)]
pub struct Calls {
    /// The call app recording the microphone, and since when (monotonic time).
    pub detected: Option<(App, Instant)>,
    /// The input actually in use and its OS mute (None when readback failed).
    /// Never unmute automatically on loss of detection.
    mic: Option<(String, Option<bool>)>,
    mute_pending: bool,
    /// Polls started before a mute finished can contain the old state.
    mute_finished: Option<Instant>,
}

impl Calls {
    /// Discord's app mute cannot undo a device mute. Keep its device control until readback
    /// confirms it is unmuted, including while a command is still running.
    fn needs_unmute(&self) -> bool {
        self.mute_pending || self.mic.as_ref().is_some_and(|m| m.1 != Some(false))
    }

    fn begin_mute(&mut self) -> Option<(String, bool)> {
        if self.mute_pending { return None }
        let mic = self.mic.clone()?;
        self.mute_pending = true;
        // An unknown device state offers unmute, so recovery never mutes it again.
        Some((mic.0, mic.1.unwrap_or(true)))
    }

    fn finish_mute(&mut self, read: Option<bool>, finished: Instant) {
        self.mute_pending = false;
        self.mute_finished = Some(finished);
        if let Some((_, muted)) = &mut self.mic { *muted = read }
    }
}

impl Island {
    /// A poll's finding: the call app recording the microphone (None for none), and the
    /// microphone's mute. `now` is captured before querying the OS, so older polls cannot
    /// overwrite a completed mute. A call goes on while the same app records.
    pub fn calls_set(&mut self, app: Option<App>, mic: Option<(String, Option<bool>)>, now: Instant) -> bool {
        // Keep the call and input together until the command has read back its result.
        if self.calls.mute_pending || self.calls.mute_finished.is_some_and(|finished| now <= finished) { return false }
        let before = self.calls.detected;
        self.calls.detected = app.map(|app| match self.calls.detected {
            Some((was, since)) if was == app => (app, since),
            _ => (app, now),
        });
        // A failed read preserves recovery for a previously controllable input. An input that
        // never exposed a mute (common on macOS) must not gain a nonworking control.
        let mic = match app {
            Some(_) => mic.filter(|(id, state)| state.is_some()
                || before.map(|(app, _)| app) == app && self.calls.mic.as_ref().is_some_and(|(old, _)| old == id)),
            // The device mute outlives the call: keep the input until it reads back unmuted, so the
            // user can still unmute it here.
            None => self.calls.mic.clone().filter(|(_, state)| *state != Some(false)),
        };
        let old = std::mem::replace(&mut self.calls.mic, mic);
        self.call_tab_refresh();
        before != self.calls.detected || old != self.calls.mic
    }

    pub(crate) fn call_tab_refresh(&mut self) {
        if self.tab == Tab::Call && !self.visible_tabs().contains(&self.tab) {
            let tab = if discord_owns_call(self) && self.visible_tabs().contains(&Tab::Discord) { Tab::Discord } else { self.first_tab() };
            self.set_tab(tab);
        }
    }

    /// Mutes or unmutes the microphone for every app, then reads back what the OS made of it.
    fn call_mute(&mut self) {
        let call = current(self).map(|(app, _)| app);
        if call.is_none() && !left_muted(self) { return }
        let Some(me) = self.me.clone() else { return };
        let Some((id, muted)) = self.calls.begin_mute() else { return };
        me.spawn(move || match call {
            Some(app) => calls::set_muted(app, &id, !muted),
            // No call to check against: only ever unmute a device left muted.
            None => crate::audio::mic_muted(&id, Some(false)),
        }, move |s, read| {
            s.calls.finish_mute(read, Instant::now());
            s.call_tab_refresh();
        });
    }
}

/// Discord takes over once its API shows the call and the device needs no unmute control.
fn discord_owns_call(s: &Island) -> bool {
    discord::in_call(s) && (!s.cfg.call_controls || !s.calls.needs_unmute())
}

pub fn current(s: &Island) -> Option<(App, Instant)> {
    if !s.cfg.call_controls { return None }
    s.calls.detected.filter(|(app, _)| *app != App::Discord || !discord_owns_call(s))
}

/// No call, but the device Ripple controlled is still muted (or unknown): Unmute stays offered.
pub fn left_muted(s: &Island) -> bool {
    s.cfg.call_controls && s.calls.detected.is_none() && s.calls.mic.as_ref().is_some_and(|m| m.1 != Some(false))
}

pub fn tab(s: &Island) -> Tab {
    if discord_owns_call(s) && !s.cfg.hidden_tabs.contains(&Tab::Discord) { Tab::Discord } else { Tab::Call }
}

fn length(since: Instant) -> String { calls::duration(since.elapsed().as_secs_f64()) }

/// The call as a live activity: Discord's, else the one found, with its length; red while muted.
pub fn live(s: &Island) -> Option<Live> {
    if discord_owns_call(s) && let Some(live) = discord::live(s) { return Some(live) }
    if s.cfg.hidden_tabs.contains(&crate::config::Tab::Call) { return None }
    if left_muted(s) {
        return Some(Live { key: "mic-left-muted", glyph: &icons::MIC_OFF, tint: accent::red(), label: "Mic muted".into(),
            spoken: "Call ended, microphone still muted".into(), progress: None });
    }
    let (app, since) = current(s)?;
    let muted = s.calls.mic.as_ref().is_some_and(|m| m.1 == Some(true));
    let length = length(since);
    let (key, glyph, tint) = if muted { ("meeting-muted", &icons::MIC_OFF, accent::red()) } else { ("meeting", &icons::PHONE, accent::green()) };
    let spoken = format!("{} call, {length}{}", app.name(), if muted { ", microphone muted" } else { "" });
    Some(Live { key, glyph, tint, label: length, spoken, progress: None })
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
    if left_muted(s) {
        return root.child(text("Microphone still muted").font(s.cfg.font(17.0, 700.0)).color(fg))
            .child(row().key("call-controls").w_full().justify_center()
                .child(control(s, "call-mute", &icons::MIC_OFF, "Unmute this microphone for all apps", "Unmute", true).on_press(Island::call_mute)))
            .child(el().grow(1.0))
            .child(text("The call ended with this microphone muted for all apps.").key("call-note").font(s.cfg.font(12.0, 400.0)).color(muted).wrap().align(rune::Align::Center).w_full());
    }
    let Some((app, since)) = current(s) else {
        return root.child(text("Call").font(s.cfg.font(17.0, 700.0)).color(fg)).child(empty(s, "Not in a call"));
    };
    let header = row().key("call-header").w_full().gap(8.0).center_y()
        .child(icon(&icons::PHONE, 16.0).color(accent::green()).a11y_hidden())
        .child(text(format!("{} call", app.name())).font(s.cfg.font(17.0, 700.0)).color(fg).truncate().grow(1.0).min_w(0.0))
        .child(text(length(since)).key("call-length").font(s.cfg.font(15.0, 600.0).features("'tnum' 1")).color(muted));
    let (controls, note) = match s.calls.mic.as_ref().map(|m| m.1) {
        Some(state) => {
            let on = state.unwrap_or(true);
            (
                row().key("call-controls").w_full().gap(20.0).justify_center()
                    .child(control(s, "call-mute", if on { &icons::MIC_OFF } else { &icons::MIC }, if on { "Unmute this microphone for all apps" } else { "Mute this microphone for all apps" }, if on { "Unmute" } else { "Mute" }, on)
                        .on_press(Island::call_mute)),
                if state.is_none() { "Microphone state unavailable. Try Unmute to restore it." } else { "Affects all apps using this mic, even after the call." }.to_string(),
            )
        },
        None => (row(), format!("Your microphone can't be muted from here: use {}'s own controls.", app.name())),
    };
    root.child(header).child(controls).child(el().grow(1.0))
        .child(text(note).key("call-note").font(s.cfg.font(12.0, 400.0)).color(muted).wrap().align(rune::Align::Center).w_full())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};
    use crate::calls::App;
    use crate::config::{Config, Store, Tab};
    use crate::island::Island;

    fn island(cfg: Config) -> Island { Island::new(Store::memory(cfg), Vec::new()) }

    #[test]
    fn a_found_call_keeps_its_start_while_its_app_records_and_shows_its_tab() {
        let mut s = island(Config { hidden_tabs: Vec::new(), ..Config::default() });
        assert!(!s.visible_tabs().contains(&Tab::Call), "no call, no tab");
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mic = |on| Some(("42".into(), Some(on)));
        assert!(s.calls_set(Some(App::Zoom), mic(false), at(0)));
        assert!(!s.calls_set(Some(App::Zoom), mic(false), at(3)), "the same call");
        assert_eq!(super::current(&s), Some((App::Zoom, at(0))));
        assert!(s.visible_tabs().contains(&Tab::Call));
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting"));
        s.calls_set(Some(App::Zoom), mic(true), at(6));
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting-muted"));
        s.calls_set(Some(App::Browser), None, at(9));
        assert_eq!((super::current(&s), s.calls.mic.as_ref()), (Some((App::Browser, at(9))), None), "another app: another call, and no mute where none is offered");
        s.calls_set(None, None, at(12));
        assert!(super::current(&s).is_none() && super::live(&s).is_none() && !s.visible_tabs().contains(&Tab::Call));
    }

    #[test]
    fn ending_the_open_call_returns_to_a_visible_tab_and_keeps_navigation_working() {
        let mut s = island(Config { hidden_tabs: Vec::new(), default_tab: Tab::Search, ..Config::default() });
        s.calls_set(Some(App::Zoom), None, Instant::now());
        s.set_tab(Tab::Call);
        s.calls_set(None, None, Instant::now());
        assert_eq!(s.tab, Tab::Search);
        let visible = s.visible_tabs();
        let at = visible.iter().position(|tab| *tab == s.tab).unwrap();
        let next = visible[at + 1];
        s.move_tab(1);
        assert_eq!(s.tab, next);
    }

    #[test]
    fn mute_serializes_commands_and_rejects_stale_polls() {
        let mut s = island(Config::default());
        let start = Instant::now();
        let mic = |muted| Some(("42".into(), Some(muted)));
        s.calls_set(Some(App::Zoom), mic(false), start);
        assert_eq!(s.calls.begin_mute(), Some(("42".into(), false)));
        assert_eq!(s.calls.begin_mute(), None, "only one command can run");
        assert!(!s.calls_set(None, None, start + Duration::from_secs(1)));
        let finished = start + Duration::from_secs(2);
        s.calls.finish_mute(Some(true), finished);
        assert!(!s.calls_set(Some(App::Zoom), mic(false), start));
        assert!(!s.calls_set(Some(App::Zoom), mic(false), start + Duration::from_secs(1)), "a poll begun during the command is also stale");
        assert_eq!(s.calls.mic, mic(true), "an old read cannot undo the command result");
        assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)), "the next command uses the readback");
        s.calls.finish_mute(None, finished);
        assert_eq!(s.calls.mic, Some(("42".into(), None)), "a failed command keeps its input for recovery");
        assert!(s.calls_set(Some(App::Zoom), mic(true), finished + Duration::from_secs(1)));
        assert!(s.calls_set(None, None, finished + Duration::from_secs(2)));
    }

    #[test]
    fn call_length_uses_monotonic_elapsed_time() {
        let since = Instant::now() - Duration::from_secs(3723);
        assert_eq!(super::length(since), "1:02:03");
    }

    #[test]
    fn the_setting_turns_found_calls_off() {
        let mut s = island(Config { call_controls: false, ..Config::default() });
        s.calls_set(Some(App::Teams), None, Instant::now());
        assert!(super::live(&s).is_none());
    }

    #[test]
    fn discords_own_call_wins_over_finding_discord_recording() {
        let mut s = island(Config { hidden_tabs: Vec::new(), discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
        s.calls_set(Some(App::Discord), None, Instant::now());
        assert_eq!(super::live(&s).map(|l| l.key), Some("meeting"), "Discord's API knows of no call: the one found shows");
        s.set_tab(Tab::Call);
        let member = crate::discord::Member { id: "1".into(), name: "Ada".into(), avatar: None, speaking: false, muted: false, deafened: false };
        s.discord_set(Ok(crate::discord::Voice { channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: vec![member] }), mute: false, deaf: false }));
        assert_eq!(super::live(&s).map(|l| l.key), Some("call"), "Discord's own activity, once");
        assert!(super::current(&s).is_none() && !s.visible_tabs().contains(&Tab::Call));
        assert_eq!(s.tab, Tab::Discord, "Discord takes over the open Call tab without waiting for a microphone poll");
        let visible = s.visible_tabs();
        let next = visible[visible.iter().position(|t| *t == s.tab).unwrap() + 1];
        s.move_tab(1);
        assert_eq!(s.tab, next, "navigation keeps working immediately after takeover");
        s.cfg.hidden_tabs.push(Tab::Discord);
        assert!(super::live(&s).is_none(), "hiding Discord also hides its call");
    }

    #[test]
    fn discord_takeover_waits_for_the_device_to_be_unmuted() {
        for pending in [false, true] {
            let mut s = island(Config { hidden_tabs: Vec::new(), discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
            s.calls_set(Some(App::Discord), Some(("42".into(), Some(!pending))), Instant::now());
            s.set_tab(Tab::Call);
            if pending { assert!(s.calls.begin_mute().is_some()) }
            s.discord_set(Ok(crate::discord::Voice {
                channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: Vec::new() }),
                mute: false, deaf: false,
            }));
            assert_eq!(s.tab, Tab::Call, "takeover must keep a muted or pending device accessible");
            assert!(s.visible_tabs().contains(&Tab::Call));
            assert_eq!(super::tab(&s), Tab::Call, "the call bubble must open the device control");
            if pending {
                s.calls.finish_mute(Some(true), Instant::now());
                s.call_tab_refresh();
            }
            assert_eq!(super::live(&s).map(|l| l.key), Some("meeting-muted"));
            s.cfg.call_controls = false;
            assert_eq!(super::tab(&s), Tab::Discord);
            assert_eq!(super::live(&s).map(|l| l.key), Some("call"));
            s.cfg.call_controls = true;
            assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)), "unmute remains available");
            s.calls.finish_mute(Some(false), Instant::now());
            s.call_tab_refresh();
            assert_eq!(s.tab, Tab::Discord, "unmute readback completes takeover immediately");
            assert!(!s.visible_tabs().contains(&Tab::Call));
            assert_eq!(super::tab(&s), Tab::Discord);
            assert_eq!(super::live(&s).map(|l| l.key), Some("call"));
        }
    }

    #[test]
    fn discord_keeps_another_apps_device_unmute_accessible() {
        for app in [App::Teams, App::Zoom, App::Slack, App::FaceTime, App::Browser] {
            for pending in [false, true] {
                let mut s = island(Config { hidden_tabs: Vec::new(), discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
                s.calls_set(Some(app), Some(("42".into(), Some(!pending))), Instant::now());
                s.set_tab(Tab::Call);
                if pending { assert!(s.calls.begin_mute().is_some()) }
                s.discord_set(Ok(crate::discord::Voice {
                    channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: Vec::new() }),
                    mute: false, deaf: false,
                }));
                assert_eq!(super::tab(&s), Tab::Call, "{app:?}: the activity must open the device control");
                if pending { s.calls.finish_mute(Some(true), Instant::now()) }
                assert_eq!(super::live(&s).map(|l| l.key), Some("meeting-muted"), "{app:?}: show the device mute");
                assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)));
                s.calls.finish_mute(None, Instant::now());
                assert_eq!(super::tab(&s), Tab::Call, "failed readback keeps recovery accessible");
                assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)));
                s.calls.finish_mute(Some(false), Instant::now());
                assert_eq!(super::tab(&s), Tab::Discord, "Discord takes over after device unmute");
                assert_eq!(super::live(&s).map(|l| l.key), Some("call"));
            }
        }
    }

    #[test]
    fn failed_mute_readback_keeps_recovery_until_unmute_is_confirmed() {
        for initial in [false, true] {
            let mut s = island(Config { hidden_tabs: Vec::new(), discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
            s.calls_set(Some(App::Discord), Some(("42".into(), Some(initial))), Instant::now());
            s.set_tab(Tab::Call);
            assert!(s.calls.begin_mute().is_some());
            s.discord_set(Ok(crate::discord::Voice {
                channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: Vec::new() }),
                mute: false, deaf: false,
            }));
            s.calls.finish_mute(None, Instant::now());
            s.call_tab_refresh();
            assert_eq!(s.tab, Tab::Call);
            assert_eq!(super::tab(&s), Tab::Call);
            assert!(super::current(&s).is_some());
            assert_eq!(super::live(&s).map(|l| l.key), Some("meeting"), "unknown is not a confirmed mute");
            // Further failed polls must not erase the input the user can try to unmute.
            s.calls_set(Some(App::Discord), Some(("42".into(), None)), Instant::now());
            assert!(s.visible_tabs().contains(&Tab::Call));
            assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)), "unknown always offers unmute");
            s.calls.finish_mute(Some(false), Instant::now());
            s.call_tab_refresh();
            assert_eq!(s.tab, Tab::Discord);
            assert_eq!(super::tab(&s), Tab::Discord);
            assert!(super::current(&s).is_none());
            assert_eq!(super::live(&s).map(|l| l.key), Some("call"));
        }
    }

    #[test]
    fn a_microphone_left_muted_after_the_call_stays_unmutable_until_it_reads_back_unmuted() {
        let mut s = island(Config { hidden_tabs: Vec::new(), ..Config::default() });
        let start = Instant::now();
        s.calls_set(Some(App::Zoom), Some(("42".into(), Some(true))), start);
        s.calls_set(None, None, start + Duration::from_secs(3));
        assert!(super::current(&s).is_none() && super::left_muted(&s));
        assert!(s.visible_tabs().contains(&Tab::Call), "the Unmute control stays reachable");
        assert_eq!(super::live(&s).map(|l| l.key), Some("mic-left-muted"));
        assert_eq!(s.calls.begin_mute(), Some(("42".into(), true)), "offers unmute");
        s.calls.finish_mute(Some(false), start + Duration::from_secs(4));
        s.call_tab_refresh();
        assert!(!super::left_muted(&s) && super::live(&s).is_none() && !s.visible_tabs().contains(&Tab::Call));
        s.calls_set(Some(App::Zoom), Some(("42".into(), Some(false))), start + Duration::from_secs(6));
        s.calls_set(None, None, start + Duration::from_secs(9));
        assert!(s.calls.mic.is_none(), "an unmuted input is let go when the call ends");
    }

    #[test]
    fn unsupported_inputs_do_not_gain_a_mute_control() {
        let mut s = island(Config::default());
        s.calls_set(Some(App::Zoom), Some(("42".into(), None)), Instant::now());
        assert_eq!(s.calls.begin_mute(), None, "no writable mute discovered");
        s.calls_set(Some(App::Zoom), Some(("42".into(), Some(true))), Instant::now());
        s.calls_set(Some(App::Zoom), Some(("43".into(), None)), Instant::now());
        assert_eq!(s.calls.begin_mute(), None, "another input cannot inherit recovery");
    }
}
