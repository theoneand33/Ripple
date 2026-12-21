//! The Island: its state, the rules that move it between Still, Quick and Large, the alerts,
//! and the compact views. The Large mode's tabs are in `tabs/`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use rune::time::LocalTime;
use rune::{
    Align, AppHandle, Color, Curve, Cx, DisplayTarget, Drag, Easing, Edge, Effect, ExclusiveZone, GesturePhase, El, Image, ImageCache, Key, KeyEvent, Live, LoopSpec, OverlayHandle, OverlayPlacement,
    Phase, ScreenEdge, Shadow, Shortcut, ShortcutId, Spring, SurfaceFit, SystemMaterial, Transition, Tx, Vec2, Waker, WheelEvent, WindowHandle, col, el, icon, row, text,
};

use crate::config::{Config, FullscreenRule, Position, Store, Tab, Widget};
use crate::net::Weather;
use crate::platform::{self, Passthrough, Rounded, Screen};
use crate::system::{self, MediaCommand, Track};
use crate::tabs::{self, accent};
use crate::icons;
use crate::reminders::{Reminder, Reminders, Source};
use crate::reserve::{Band, Reserved};

/// The Island's smallest window, in points: the largest Island at its hover scale, its tab dock, plus their shadows.
/// The window spans the display's width when that's wider, so a widened Overview grows to it.
/// No larger than 180% zoom fits on a 1920 display.
pub const CANVAS: (f32, f32) = (1060.0, 600.0);
/// Room kept around the Island inside the window for its shadow and hover scale.
const PAD: f32 = 30.0;
/// The tab dock under the Large Island: its height, the gap above it, one button and the space between.
// 28pt buttons 3pt apart leave room for every tab in the canvas (a test checks it).
const DOCK: (f32, f32, f32, f32) = (44.0, 12.0, 28.0, 3.0);
/// Room between the Large Island's edge and its tab's content.
pub const LARGE_EDGE: f32 = 12.0;
/// Framer's spring (stiffness 400, damping 40, mass 2.5) as duration and bounce.
pub const SPRING: Spring = Spring::new(0.5, 0.3);
/// Resting is the system's answer to the pointer leaving: it settles faster, with little overshoot.
const COLLAPSE: Spring = Spring::new(0.35, 0.1);
/// The Island grows this much under the pointer, past its layout rect.
const HOVER_SCALE: f32 = 1.02;
/// How much of a hidden Island stays on the display, tucked into its edge, for the pointer to find.
const TUCK_LIP: f32 = 6.0;
/// The tucked Island slides into a wall, the display edge: no bounce, or the lip would dip out of sight.
const TUCK: Spring = Spring::new(0.3, 0.0);
/// Hidden mode's reveal answers a hover made many times a day: quick, barely any bounce.
const REVEAL: Spring = Spring::new(0.3, 0.15);
/// How long the pointer stays on a tucked Island before it slides out, in seconds: the display
/// edge holds tabs and title bars, so a pointer passing along it doesn't pull the Island out.
const REVEAL_DWELL: f64 = 0.1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Still,
    Quick,
    Large,
}

/// In the order they go over each other: a level answers a key just pressed, and Caps Lock
/// may stay on for good.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Alert {
    Volume,
    Brightness,
    /// Presentation privacy was just turned on, or off.
    Privacy,
    PrivacyOff,
    /// A game's match is waiting to be accepted; it shows until it is answered or gone.
    Match,
    Charging,
    Battery,
    /// A Bluetooth device's battery runs low.
    BluetoothLow,
    Bluetooth,
    /// A VPN connected, or reconnected with other addresses (and so, likely, another exit).
    Vpn,
    /// A VPN dropped.
    VpnOff,
    /// A task fell due, an event starts, or a script's or agent's alert.
    Reminder,
    Camera,
    Microphone,
    /// The OS's own tool saved a screenshot; a click opens it. Below
    /// the alerts above: it must not hide a camera, a microphone, or a reminder's button.
    Screenshot,
    CapsLock,
}

impl Alert {
    /// None draws in the text colour.
    fn color(self) -> Option<Color> {
        match self {
            Alert::Charging => Some(accent::charge()),
            Alert::Battery | Alert::BluetoothLow => Some(accent::low()),
            Alert::Bluetooth => Some(accent::bluetooth()),
            Alert::Vpn => Some(accent::green()),
            Alert::VpnOff => Some(accent::low()),
            Alert::Camera => Some(accent::camera()),
            Alert::Microphone => Some(accent::mic()),
            Alert::Reminder => Some(accent::orange()),
            Alert::Match => Some(accent::green()),
            Alert::Privacy => Some(accent::orange()),
            Alert::Volume | Alert::Brightness | Alert::PrivacyOff | Alert::CapsLock | Alert::Screenshot => None,
        }
    }

    fn icon(self) -> &'static rune::Icon {
        match self {
            Alert::Charging | Alert::Battery => &icons::ZAP,
            Alert::BluetoothLow => &icons::BLUETOOTH,
            Alert::Bluetooth => &icons::HEADPHONES,
            Alert::Vpn => &icons::SHIELD,
            Alert::VpnOff => &icons::SHIELD_OFF,
            Alert::Camera => &icons::CAMERA,
            Alert::Microphone => &icons::MIC,
            Alert::Volume => &icons::VOLUME,
            Alert::Brightness => &icons::SUN,
            Alert::Privacy => crate::privacy::glyph(true),
            Alert::PrivacyOff => crate::privacy::glyph(false),
            Alert::CapsLock => &icons::CAPS_LOCK,
            Alert::Reminder => &icons::BELL,
            Alert::Match => &icons::GAMEPAD,
            Alert::Screenshot => &icons::IMAGE,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Alert::Charging => "charging",
            Alert::Battery => "battery",
            Alert::BluetoothLow => "bluetooth-low",
            Alert::Bluetooth => "bluetooth",
            Alert::Vpn => "vpn",
            Alert::VpnOff => "vpn-off",
            Alert::Camera => "camera",
            Alert::Microphone => "microphone",
            Alert::Volume => "volume",
            Alert::Brightness => "brightness",
            Alert::Privacy => "privacy",
            Alert::PrivacyOff => "privacy-off",
            Alert::CapsLock => "caps-lock",
            Alert::Reminder => "reminder",
            Alert::Match => "match",
            Alert::Screenshot => "screenshot",
        }
    }
}

/// A live activity shown in a bubble beside the compact Island.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bubble {
    /// A phone transfer is open, and with it a port.
    Phone,
    Pomodoro,
    Download,
    /// The build with this key, by `ripple build`.
    Build(u64),
    /// A call or meeting: Discord's, or one found from the app recording the microphone.
    Call,
    /// Coding agents working, or one waiting on the user.
    Agents,
    /// No internet, as the OS judges it.
    Offline,
    /// The plugin at this index in `Plugins::list`, by its `live` function.
    Plugin(usize),
    /// A VPN is up: its exit country and IP.
    Vpn,
    /// The game in front's frame rate (`fps::watch`).
    Fps,
    CapsLock,
}

impl Bubble {
    /// The tab a press opens, when the activity has one.
    fn tab(self, s: &Island) -> Option<Tab> {
        match self { Bubble::Phone => Some(Tab::Shelf), Bubble::Pomodoro => Some(Tab::Pomodoro), Bubble::Call => Some(tabs::call_tab(s)), Bubble::Agents => Some(Tab::Agents), Bubble::Offline => Some(Tab::Controls), Bubble::Plugin(_) => Some(Tab::Plugins), Bubble::Download | Bubble::Build(_) | Bubble::Vpn | Bubble::Fps | Bubble::CapsLock => None }
    }
}

/// Room between the Island and a bubble, and between bubbles.
const BUBBLE_GAP: f32 = 8.0;
/// Seconds a finished download's tick shows.
const DOWNLOAD_DONE: f64 = 3.0;

/// The Island's own handle: its window, or on Wayland a layer-shell overlay, since Wayland
/// lets no ordinary window place or raise itself.
#[derive(Clone)]
pub enum Host {
    Window(AppHandle<Island>),
    /// The overlay, the windowless app that hosts it (for quitting), and whether it is shown.
    Overlay(OverlayHandle<Island>, AppHandle<()>, Arc<AtomicBool>),
}

impl Host {
    pub fn update(&self, f: impl FnOnce(&mut Island, &mut Tx) + Send + 'static) {
        match self { Host::Window(h) => h.update(f), Host::Overlay(h, ..) => h.update(f) }
    }

    pub fn update_if(&self, f: impl FnOnce(&mut Island, &mut Tx) -> bool + Send + 'static) {
        match self { Host::Window(h) => h.update_if(f), Host::Overlay(h, ..) => h.update_if(f) }
    }

    pub fn place(&self, display: DisplayTarget, placement: OverlayPlacement) {
        match self {
            Host::Window(h) => h.place(display, placement),
            Host::Overlay(h, ..) => { h.set_display(display); h.set_placement(Some(placement)) }
        }
    }

    pub fn is_visible(&self) -> bool {
        match self { Host::Window(h) => h.is_visible(), Host::Overlay(_, _, shown) => shown.load(Ordering::Relaxed) }
    }

    /// A Wayland layer-shell overlay, which can sit over or under panels.
    pub fn is_overlay(&self) -> bool { matches!(self, Host::Overlay(..)) }

    /// Shows the Island without taking focus.
    pub fn show(&self) {
        match self { Host::Window(h) => h.show(), Host::Overlay(h, _, shown) => { shown.store(true, Ordering::Relaxed); h.show() } }
    }

    pub fn hide(&self) {
        match self { Host::Window(h) => h.hide(), Host::Overlay(h, _, shown) => { shown.store(false, Ordering::Relaxed); h.hide() } }
    }

    pub fn quit(&self) {
        match self { Host::Window(h) => h.quit(), Host::Overlay(_, app, _) => app.quit() }
    }

    /// Runs blocking `work` off the UI thread, then `done` with its answer on it.
    pub fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut Island, T) + Send + 'static) {
        let me = self.clone();
        std::thread::spawn(move || { let answer = work(); me.update(move |s, _| done(s, answer)) });
    }

    /// Lets a click give the overlay keyboard focus; a window takes it on click already.
    fn allow_keys(&self) {
        if let Host::Overlay(h, ..) = self { h.request_keys() }
    }

    /// Shows the Island and gives it keyboard focus, with Wayland's token for a shortcut press.
    pub(crate) fn take_focus(&self, token: Option<String>) {
        match self { Host::Window(h) => h.activate(token.unwrap_or_default()), Host::Overlay(..) => { self.show(); self.allow_keys() } }
    }
}

/// Where the Island's window sits on its display and where the Island is anchored inside it.
/// All in the Island's own points: at a scale (`Config::zoom`) the display is that much smaller.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Placement {
    /// The window's top-left on the display, in points.
    pub window: (f32, f32),
    /// The Island's horizontal anchor inside the window: -1 its left edge, 0 its centre, 1 its right edge.
    pub align: i8,
    pub x: f32,
    /// True when the Island hangs from `y`; false when it stands on it.
    pub top: bool,
    pub y: f32,
    /// The zoom these points are drawn at.
    pub zoom: f32,
    /// How far down the window stays on the display: less than `CANVAS.1` on a short display.
    pub visible_h: f32,
    /// How far right the window stays on the display: less than `CANVAS.0` on a narrow display.
    pub visible_w: f32,
    /// The window's width: the display's, though never below `CANVAS.0`.
    pub canvas_w: f32,
}

impl Placement {
    pub fn of(cfg: &Config, display: (f32, f32)) -> Placement {
        // Only as large as fits the display, though never below 100%.
        let zoom = cfg.zoom().min((display.0 / CANVAS.0).min(display.1 / CANVAS.1).max(1.0));
        let (dw, dh) = (display.0 / zoom, display.1 / zoom);
        // A headless capture draws at `CANVAS`: no window to resize.
        let canvas_w = if rune::is_headless() { CANVAS.0 } else { dw.floor().max(CANVAS.0) };
        // (align, x on the display, top?, y on the display)
        let (align, x, top, y) = if cfg.notch_mode {
            (0, dw * 0.5, true, 0.0)
        } else {
            match cfg.position_mode {
                Position::TopLeft => (-1, 15.0, true, 15.0),
                Position::TopRight => (1, dw - 15.0, true, 15.0),
                Position::BottomLeft => (-1, 15.0, false, dh - 45.0),
                Position::BottomRight => (1, dw - 15.0, false, dh - 45.0),
                Position::TopCenter => (0, dw * 0.498, true, 20.0),
                Position::BottomCenter => (0, dw * 0.498, false, dh - 45.0),
                Position::Free => (0, dw * cfg.island_x / 100.0, true, cfg.island_y / zoom),
            }
        };
        // The window stays on the display; the Island moves inside it instead.
        // Round before the clamp, and floor the limit, so a fractional zoom never pushes the window past the edge.
        let wx = match align { -1 => x - PAD, 0 => x - canvas_w / 2.0, _ => x + PAD - canvas_w }.round().min((dw - canvas_w).floor()).max(0.0);
        let wy = if top { y - PAD } else { y + PAD - CANVAS.1 }.round().min((dh - CANVAS.1).floor()).max(0.0);
        Placement { window: (wx, wy), align, x: x - wx, top, y: y - wy, zoom, visible_h: (dh - wy).min(CANVAS.1), visible_w: (dw - wx).min(canvas_w), canvas_w }
    }

    /// Whether the Island hangs from a window that meets the display's top: every top position
    /// but a low Free one. The bottom has no such edge to tuck into: the display's size counts the
    /// taskbar or Dock, which would cover it.
    pub fn at_top(&self) -> bool { self.top && self.window.1 == 0.0 }

    /// The points at the display's top that would keep other windows off the Island: down to the
    /// compact Island's bottom, however large it rests or opens. None for one at the bottom or
    /// placed low, where that would cost half the display (a small display's window meets its top anyway).
    pub fn space(&self, cfg: &Config) -> Option<f32> {
        (self.at_top() && self.y <= PAD).then(|| (self.y + cfg.compact_h()) * self.zoom)
    }

    /// The tallest the Island gets with its dock and shadow still on the display.
    pub fn max_h(&self) -> f32 {
        (if self.top { self.visible_h - self.y } else { self.y }) - DOCK.0 - DOCK.1 - 8.0
    }

    /// The widest the Island gets around its anchor and still stays on the display and in the window.
    pub fn max_w(&self) -> f32 {
        (match self.align { -1 => self.visible_w - self.x, 0 => 2.0 * self.x.min(self.visible_w - self.x), _ => self.x }) - 8.0
    }

    /// The window's rect on the display, in the display's points.
    pub fn frame(&self) -> [f32; 4] {
        let k = self.zoom;
        [self.window.0 * k, self.window.1 * k, self.canvas_w * k, CANVAS.1 * k]
    }

    pub fn rect(&self, (w, h): (f32, f32)) -> [f32; 4] {
        let left = match self.align { -1 => self.x, 0 => self.x - w / 2.0, _ => self.x - w };
        [left, if self.top { self.y } else { self.y - h }, w, h]
    }
}

pub struct Island {
    pub store: Store,
    pub cfg: Config,
    pub mode: Mode,
    pub tab: Tab,
    /// The pointer is over the Island or its dock.
    pub hovered: bool,
    /// Large was opened on purpose (a click, Cmd+number, the Shelf), not resting there.
    pub(crate) large_by_hand: bool,
    /// Over the Island, over the dock, over a bubble, over the edge strip (`edge_strip`), over the safe zones (`safe_zones`).
    over: [bool; 6],
    /// The pointer left both; the next poll lets the Island rest.
    left: bool,

    pub time: String,
    pub date: String,
    /// (year, month, day), for the Calendar tab.
    pub today: (i32, u32, u32),
    /// Minutes since midnight now, for Day Progress.
    pub minutes: u32,
    /// None on a machine without a battery.
    pub percent: Option<u8>,
    pub charging: bool,
    pub weather: Weather,
    pub track: Option<Track>,
    pub show_track_length: bool,
    /// The visualizer's bars, driven by the audio output's level.
    pub meter: Meter,
    /// The output's level has been read, so the bars follow it instead of a canned motion.
    pub metered: bool,
    pub art: Option<Image>,
    /// The track's synced lyrics, once LRCLIB has them.
    pub lyrics: Option<Vec<crate::net::Lyric>>,
    /// The playback position in ms, run on from the last poll so lyrics keep time between polls.
    pub lyric_ms: u32,
    /// When a poll last moved the track's position; None once a poll repeats it (buffering, a stale player).
    track_at: Option<f64>,
    pub art_hovered: bool,
    /// The bubble under the pointer: a bubble that goes away takes no hover-leave with it.
    bubble_hovered: Option<Bubble>,
    /// The marquee under the pointer, by key: it holds still so it can be read.
    pub marquee_hovered: Option<String>,
    /// What the last delete took, until the tab changes.
    pub undo: Option<tabs::Undo>,
    /// The select whose menu is open, by key. Its menu hangs outside the Island.
    pub open_select: Option<&'static str>,
    /// A select's menu was open at the last poll.
    menu_was_open: bool,
    /// The pointer last moved over the open menu, or over the Island under its scrim.
    near_menu: bool,
    pub background: Option<Image>,
    /// The Bluetooth devices connected, those asleep since included.
    pub bluetooth: Vec<crate::bluetooth::Device>,
    bluetooth_low: crate::bluetooth::LowAlerts,
    /// The device the low battery alert is about, and its percent.
    bluetooth_low_device: (String, u8),
    /// The last Bluetooth poll found nothing connected, among the devices that keep their link and
    /// those that sleep; a disconnect needs two in a row.
    bluetooth_missed: [bool; 2],
    /// What the last Bluetooth alert says: connected, or disconnected.
    bluetooth_joined: bool,
    /// The VPN's exit while one is up (`vpn::watch`).
    pub vpn: Option<crate::vpn::Exit>,
    pub camera: bool,
    pub microphone: bool,
    /// Percent; None until the first reading, or where the OS doesn't say.
    volume: Option<u8>,
    brightness: Option<u8>,
    /// Caps Lock is on: its alert stays until it goes off.
    caps_lock: bool,
    /// No internet: its live activity shows until it is back.
    offline: bool,
    /// The last connectivity poll found none; going offline needs two in a row.
    offline_seen: bool,
    /// A multiplayer match waiting on the user (`games::watch`).
    pub game: Option<crate::games::Match>,
    /// The match the user just answered, ignored until the game stops reporting it.
    answered: Option<crate::games::Match>,
    /// The game in front's frame rate while the FPS counter is on (`fps::watch`).
    pub fps: Option<crate::fps::Rate>,
    /// Wakes the FPS counter when a setting changes; it sleeps while off.
    fps_kick: Option<crate::fps::Wake>,
    /// Stops the FPS counter as Ripple quits.
    fps_quit: crate::fps::Quit,
    /// The focused app is full screen.
    fullscreen: bool,
    /// The focused app is one of `cfg.hide_apps`.
    hide_app: bool,
    /// The alerts showing for a while, each until when; `alert` picks the first in `Alert` order.
    timed: Vec<(Alert, f64)>,
    reminder: String,
    /// It is Ripple's own words, so it shows while presenting too.
    reminder_own: bool,
    /// The reminder's meeting link, for its Join button.
    reminder_link: Option<String>,
    /// The reminder's verification code, for its Copy button.
    reminder_code: Option<String>,
    /// A mirrored notification's buttons, pressed on its app's behalf.
    reminder_actions: Option<crate::mirror::Actions>,
    reply: rune::TextEdit,
    /// Reminders waiting for the Island to show them.
    reminders: Reminders,
    /// The hour of rain or snow already alerted (Unix seconds).
    rain_alerted: std::collections::HashMap<String, i64>,
    /// Seconds until each break reminder (eye, hourly), counted only while no app is full screen.
    break_left: [Option<f64>; 2],
    /// The clock at the last count.
    break_tick: f64,
    /// The hour a water reminder last came, as (day, hour).
    water_mark: Option<(i64, u32)>,
    /// Camera and microphone alerts still to take their turn.
    capture_queue: Vec<Alert>,
    paused_until: Option<f64>,
    /// After a play/pause click: the state shown, and until when polls of the same track that
    /// still report the old state are ignored while the player catches up.
    expect_playing: Option<(bool, f64)>,

    pub finder: tabs::Finder,
    pub ai: tabs::Assistant,
    pub clipboard: tabs::Clipboard,
    pub pomodoro: tabs::Pomodoro,
    /// Builds running or just ended, as `builds::read` gives them.
    pub builds: Vec<crate::builds::Build>,
    /// Files downloading now; None while none is.
    pub download: Option<crate::downloads::Progress>,
    /// Until when a finished download shows its tick.
    download_done: Option<f64>,
    pub calc: tabs::Calculator,
    pub rates: crate::calc::Rates,
    pub shelf: tabs::Shelf,
    pub screenshots: crate::screenshots::Screenshots,
    pub tasks: tabs::Tasks,
    pub habits: tabs::Habits,
    pub calendar: tabs::Calendar,
    pub notes: tabs::Notes,
    /// The link picker under the note or task being typed.
    pub picker: crate::links::Picker,
    /// Which lines of the Markdown editor being typed in show their source.
    pub reveal: tabs::Reveal,
    /// Sync of Notes, Tasks and events, by `sync::Kind`.
    pub syncs: tabs::Syncs,
    pub stremflix: tabs::Stremflix,
    pub obsidian: tabs::Obsidian,
    /// The System tab's figures; None until the first sample.
    pub stats: Option<system::Stats>,
    hardware: Option<Sender<Option<std::time::Duration>>>,
    hardware_interval: std::cell::Cell<Option<std::time::Duration>>,
    pub limits: tabs::Limits,
    pub stocks: tabs::Stocks,
    pub contributions: tabs::Contributions,
    pub clocks: tabs::Clocks,
    pub rain: tabs::RainMap,
    pub discord: tabs::Discord,
    pub calls: tabs::Calls,
    pub screen_time: tabs::ScreenTime,
    /// Wakes the watcher of the app in front, which sleeps while nothing needs it.
    front_kick: Option<std::sync::mpsc::Sender<()>>,
    pub controls: tabs::Controls,
    pub colors: tabs::Colors,
    pub screen_text: tabs::ScreenText,
    pub translate: tabs::Translate,
    pub prompter: tabs::Teleprompter,
    pub agents: tabs::Agents,
    pub t3: tabs::T3,
    pub plugins: crate::plugins::Plugins,
    pub dashboard: tabs::Dashboard,

    pub me: Option<Host>,
    pub settings: Option<WindowHandle>,
    /// The Settings window's state, told when a saved hotkey could not be registered.
    pub settings_app: Option<AppHandle<crate::settings::Settings>>,
    /// The tray icon, whose menu ticks presentation privacy. It lives as long as the app.
    pub tray: Option<std::mem::ManuallyDrop<rune::Tray>>,
    pub images: Option<ImageCache>,
    pub screens: Vec<Screen>,
    pub placement: Placement,
    passthrough: Passthrough,
    reserved: Reserved,
    /// The Island's window has keyboard focus.
    pub(crate) focused: bool,
    /// The window that had focus when the pointer reached the Island; it gets focus back on close.
    prior: Option<platform::WindowId>,
    weather_kick: Option<Sender<()>>,
    /// The system-wide shortcuts registered now (`crate::hotkeys`).
    pub hotkeys: Vec<(Shortcut, ShortcutId)>,
    wheel: f32,
    wheel_reset: f64,
    /// This wheel gesture already changed tab; the rest of it, momentum included, is ignored.
    wheel_spent: bool,
    /// A phased trackpad gesture is under the fingers; a pause in it is not a new gesture.
    wheel_phased: bool,
    /// The way the last tab change went: 1 to the next tab, -1 to the previous.
    pub tab_dir: i32,
    swipe_lock_until: f64,
    /// What was typed into the dock to name a tab, and until when more letters add to it.
    type_ahead: (String, f64),
    /// The tab just changed; the next poll stamps `linger_until` from it.
    tab_changed: bool,
    /// Until when leaving waits after the last tab change (`cfg.tab_linger` from the change).
    linger_until: Option<f64>,
    /// When a lingering Island closes, unless the pointer comes back first.
    close_at: Option<f64>,
    /// When a tucked Island under the pointer slides out (`REVEAL_DWELL`).
    reveal_at: Option<f64>,
    next_second: f64,
    intro_at: Option<f64>,
}

/// Whether a setting needs to know which app is in front.
fn needs_front(cfg: &Config) -> bool { cfg.screen_time || !cfg.hide_apps.is_empty() || (cfg!(any(windows, target_os = "linux")) && cfg.fps_counter) }

/// The first of `tabs` whose name, or one of its words, starts with `typed` (lower case).
fn tab_named(tabs: &[Tab], typed: &str) -> Option<Tab> {
    let name = |t: &Tab| t.name().to_lowercase();
    tabs.iter().find(|t| name(t).starts_with(typed))
        .or_else(|| tabs.iter().find(|t| name(t).split([' ', '&']).any(|w| w.starts_with(typed))))
        .copied()
}

/// How wide a single line of text draws, roughly: the compact Island sizes itself to its
/// track title before anything is laid out.
pub fn estimate_width(text: &str, size: f32) -> f32 {
    text.chars().map(|c| match c {
        'i' | 'l' | 'j' | '.' | ',' | '\'' | '!' | ':' | ';' | '|' => 0.3,
        ' ' | 'f' | 't' | 'r' | '(' | ')' | '-' => 0.36,
        'm' | 'w' | 'M' | 'W' | '@' => 0.9,
        c if c.is_ascii_uppercase() => 0.68,
        c if c.is_ascii() => 0.56,
        _ => 1.0,
    }).sum::<f32>() * size
}

impl Island {
    pub fn new(store: Store, screens: Vec<Screen>) -> Island {
        let cfg = store.get();
        let mut island = Island {
            mode: Mode::Still,
            tab: cfg.default_tab,
            hovered: false,
            large_by_hand: false,
            over: [false; 6],
            left: false,
            time: String::new(),
            today: (1970, 1, 1),
            minutes: 0,
            date: String::new(),
            percent: None,
            charging: false,
            weather: Weather::default(),
            track: None,
            show_track_length: false,
            meter: Meter::default(),
            metered: false,
            lyrics: None,
            lyric_ms: 0,
            track_at: None,
            art: None,
            art_hovered: false,
            bubble_hovered: None,
            marquee_hovered: None,
            undo: None,
            open_select: None,
            menu_was_open: false,
            near_menu: false,
            background: None,
            bluetooth: Vec::new(),
            bluetooth_low: Default::default(),
            bluetooth_low_device: Default::default(),
            bluetooth_missed: [false; 2],
            bluetooth_joined: false,
            vpn: None,
            camera: false,
            microphone: false,
            volume: None,
            brightness: None,
            timed: Vec::new(),
            caps_lock: false,
            offline: false,
            offline_seen: false,
            game: None,
            answered: None,
            fullscreen: false,
            hide_app: false,
            reminder: String::new(),
            reminder_own: false,
            reminder_link: None,
            reminder_code: None,
            reminder_actions: None,
            reply: Default::default(),
            reminders: Reminders::default(),
            water_mark: None,
            rain_alerted: Default::default(),
            break_left: [None; 2],
            break_tick: 0.0,
            capture_queue: Vec::new(),
            paused_until: None,
            expect_playing: None,
            finder: tabs::Finder::default(),
            ai: tabs::Assistant::default(),
            clipboard: tabs::Clipboard::new(&cfg, store.dir().as_deref()),
            pomodoro: tabs::Pomodoro::new(tabs::PomodoroLengths::of(&cfg)),
            builds: Vec::new(),
            download: None,
            download_done: None,
            calc: tabs::Calculator::default(),
            rates: Default::default(),
            shelf: tabs::Shelf::default(),
            screenshots: Default::default(),
            tasks: tabs::Tasks::default(),
            habits: tabs::Habits::default(),
            calendar: tabs::Calendar::default(),
            notes: tabs::Notes::new(&cfg),
            picker: Default::default(),
            reveal: Default::default(),
            syncs: Default::default(),
            stremflix: tabs::Stremflix::default(),
            obsidian: tabs::Obsidian::default(),
            stats: None,
            hardware: None,
            hardware_interval: Default::default(),
            limits: tabs::Limits::new(store.dir().as_deref()),
            stocks: tabs::Stocks::default(),
            contributions: tabs::Contributions::default(),
            clocks: tabs::Clocks::default(),
            rain: tabs::RainMap::default(),
            discord: tabs::Discord::default(),
            calls: tabs::Calls::default(),
            screen_time: tabs::ScreenTime::new(store.dir().as_deref()),
            front_kick: None,
            fps: None,
            fps_kick: None,
            fps_quit: crate::fps::Quit::default(),
            controls: tabs::Controls::default(),
            colors: tabs::Colors::default(),
            screen_text: tabs::ScreenText::default(),
            translate: tabs::Translate::default(),
            prompter: tabs::Teleprompter::new(&cfg),
            agents: tabs::Agents::default(),
            t3: tabs::T3::new(store.dir().as_deref()),
            plugins: crate::plugins::Plugins::new(store.dir().as_deref()),
            dashboard: tabs::Dashboard::default(),
            me: None,
            settings: None,
            settings_app: None,
            tray: None,
            images: None,
            placement: Placement::of(&cfg, (1920.0, 1080.0)),
            screens,
            passthrough: Passthrough::default(),
            reserved: Reserved::default(),
            focused: false,
            prior: None,
            weather_kick: None,
            hotkeys: Vec::new(),
            wheel: 0.0,
            wheel_reset: 0.0,
            wheel_spent: false,
            wheel_phased: false,
            tab_dir: 1,
            swipe_lock_until: 0.0,
            type_ahead: (String::new(), 0.0),
            tab_changed: false,
            linger_until: None,
            close_at: None,
            reveal_at: None,
            next_second: 0.0,
            intro_at: None,
            store,
            cfg,
        };
        island.placement = Placement::of(&island.cfg, island.screen().size);
        island.tab = island.first_tab();
        island.mode = island.rest();
        island.set_clock();
        island
    }

    // --- Where it is ---

    /// The display the settings name, else the primary one.
    pub fn screen(&self) -> Screen {
        self.screens.iter().find(|s| s.name == self.cfg.display)
            .or_else(|| self.screens.iter().find(|s| s.primary))
            .or(self.screens.first())
            .cloned()
            .unwrap_or(Screen { name: String::new(), target: DisplayTarget::Primary, size: (1920.0, 1080.0), scale: 1.0, origin: (0.0, 0.0), extent: (1920.0, 1080.0), position: (0, 0), primary: true })
    }

    /// Moves the window to where the settings put the Island.
    pub fn place_window(&mut self) {
        let screen = self.screen();
        self.placement = Placement::of(&self.cfg, screen.size);
        if let Some(me) = &self.me {
            let [x, y, width, height] = self.placement.frame();
            match me {
                Host::Window(_) => { me.place(screen.target, OverlayPlacement::Rect { x, y, width, height }); self.passthrough.resize((width, height)) }
                Host::Overlay(h, ..) => {
                    let (placement, zone, span) = self.layer();
                    h.set_exclusive_zone(zone);
                    h.set_span_edge(span);
                    me.place(screen.target, placement);
                    h.resize((width, height));
                }
            }
        }
    }

    /// A display was plugged in, unplugged, or woke from sleep (Wayland overlay). The compositor
    /// drops the layer surface of a display that goes away, and the display that comes back has
    /// a new id, so the Island moves to the displays connected now and shows again unless hidden.
    pub fn displays_changed(&mut self, screens: Vec<Screen>) {
        let names: Vec<String> = screens.iter().map(|s| s.name.clone()).collect();
        if let Some(settings) = &self.settings_app { settings.update(move |s, _| s.screens = names) }
        self.screens = screens;
        // A search's places and marks are on the displays as they were.
        self.screen_text.find = None;
        self.place_window();
        if let Some(me) = &self.me && me.is_visible() { me.show() }
    }

    /// The overlay lost its surface (Wayland): the compositor closed it, or its GPU surface or
    /// device failed. A show makes a new one. Rune reports only changes, so a show that fails
    /// before the overlay is available again isn't retried in a loop.
    pub fn availability(&mut self, availability: rune::Availability, _: &mut Tx) {
        if availability != rune::Availability::Unavailable { return }
        if let Some(me) = &self.me && me.is_visible() { me.show() }
    }

    /// The layer surface's placement, how it treats the space panels reserve, and whether it spans
    /// its edge (Wayland layer-shell). To reserve space itself it must be anchored along the whole
    /// top edge, and can't ignore panels: compositors place this layer first, so a panel there moves below it.
    pub fn layer(&self) -> (OverlayPlacement, ExclusiveZone, bool) {
        if let Some(space) = self.placement.space(&self.cfg).filter(|_| self.cfg.reserve_space) {
            return (OverlayPlacement::Edge { edge: ScreenEdge::Top, margin: 0.0, align: Align::Start, inset: 0.0 }, ExclusiveZone::Reserve(space.ceil() as u32), true);
        }
        let [x, y, width, height] = self.placement.frame();
        (OverlayPlacement::Rect { x, y, width, height }, if self.cfg.overlap_panels { ExclusiveZone::Ignore } else { ExclusiveZone::Auto }, false)
    }

    /// Keeps the space the settings ask for free while the Island is shown, hiding itself or not:
    /// windows that resized each time it came and went would be worse. The tray's Hide releases it.
    pub fn reserve_space(&mut self) {
        let Some(me @ Host::Window(_)) = &self.me else { return };
        let space = self.placement.space(&self.cfg).filter(|_| self.cfg.reserve_space && me.is_visible() && crate::reserve::possible(Some(me)));
        self.reserved.set(space.and_then(|points| Band::on(&self.screen(), &self.screens, points)));
    }

    /// Before the app quits: saves what was typed last and the Screen Time since the last save, and
    /// frees the space kept for the Island.
    pub fn quitting(&mut self) {
        self.store.flush();
        self.vault_quit();
        if self.cfg.screen_time { self.screen_time.log.finish() }
        self.reserved = Reserved::default();
        // A Windows trace session outlives Ripple unless it is stopped.
        self.fps_quit.now();
    }

    // --- What it shows ---

    pub fn playing(&self) -> bool { self.track.as_ref().is_some_and(|t| t.playing) }

    /// The compact view shows the track: while it plays, and for 3 seconds after a pause.
    fn shows_track(&self) -> bool { !self.put_away() && (self.playing() || self.paused_until.is_some()) }

    /// Resting while an app the user hides it for has focus: no track or live activity brings it out, bar a phone transfer.
    fn put_away(&self) -> bool { self.hide_app && self.mode == Mode::Still }

    /// Hide when inactive, unless the focused app's rule says otherwise.
    pub fn hiding(&self) -> bool {
        match self.app_rule() { FullscreenRule::Hidden => true, FullscreenRule::Standby | FullscreenRule::Still => false, FullscreenRule::NoChange => self.cfg.hide_inactive }
    }

    /// The focused app's rule: hidden for a chosen app, full screen or not, else the full screen one.
    fn app_rule(&self) -> FullscreenRule {
        if self.hide_app { FullscreenRule::Hidden } else if self.fullscreen { self.cfg.fullscreen } else { FullscreenRule::NoChange }
    }

    /// Hide when inactive: resting with no track or live activity to show.
    pub fn hidden(&self) -> bool { self.hiding() && self.mode == Mode::Still && !self.shows_track() && self.activities().is_empty() }

    /// The live activities besides a track, first first: the glance shows the first of the
    /// track and these, and bubbles beside it the rest.
    fn activities(&self) -> Vec<Bubble> {
        // An open port shows whatever else is put away.
        let phone = tabs::phone_live(self).map(|_| Bubble::Phone);
        if self.put_away() { return phone.into_iter().collect() }
        // Plugins tick only while their tab is visible (not hidden), so their activities show only then.
        // One's label is whatever its plugin says, so none shows while presenting.
        let plugins = if self.visible_tabs().contains(&Tab::Plugins) && !self.conceals(Widget::Panel(Tab::Plugins)) { self.plugins.list.len() } else { 0 };
        phone.into_iter().chain([
            // First: in a game, its frame rate is what the user turned this on to watch.
            (self.shows_fps(), Bubble::Fps),
            (self.pomodoro.active(), Bubble::Pomodoro),
            (self.download.is_some(), Bubble::Download),
        ].into_iter()
            .chain(self.builds.iter().map(|b| (!self.quiet(), Bubble::Build(b.key))))
            .chain([(tabs::call_live(self).is_some(), Bubble::Call), (tabs::agents_live(self).is_some(), Bubble::Agents), (self.offline, Bubble::Offline)])
            .chain((0..plugins).map(|i| (tabs::plugin_live(self, i).is_some(), Bubble::Plugin(i))))
            .chain([(self.cfg.vpn_alerts && self.vpn.is_some(), Bubble::Vpn), (self.caps_lock, Bubble::CapsLock)])
            .filter_map(|(on, kind)| on.then_some(kind))).collect()
    }

    /// The FPS counter shows while a game reports frames, unless the focused app's rule hides the
    /// Island (it would bring a hidden Island out over the game) or it's quiet, as downloads are.
    fn shows_fps(&self) -> bool {
        self.cfg.fps_counter && self.fps.is_some() && self.app_rule() != FullscreenRule::Hidden && !self.quiet()
    }

    /// The VPN as it may show: while presenting, not where it exits.
    fn shown_vpn(&self) -> Option<std::borrow::Cow<'_, crate::vpn::Exit>> {
        use std::borrow::Cow;
        self.vpn.as_ref().map(|exit| if self.cfg.presenting { Cow::Owned(Default::default()) } else { Cow::Borrowed(exit) })
    }

    /// The label of the live activity the glance shows beside the time; Caps Lock shows as an alert instead.
    fn live(&self) -> Option<String> {
        match self.activities().first()? {
            Bubble::Phone => tabs::phone_live(self).map(|l| l.label),
            Bubble::Pomodoro => Some(self.pomodoro.live_label(!self.cfg.presenting)),
            Bubble::Download => self.download.map(|d| d.label()),
            Bubble::Build(key) => self.build_live(*key).map(|l| l.label),
            Bubble::Call => tabs::call_live(self).map(|l| l.label),
            Bubble::Agents => tabs::agents_live(self).map(|l| l.label),
            Bubble::Offline => Some("Offline".into()),
            Bubble::Plugin(i) => tabs::plugin_live(self, *i).map(|l| l.label),
            Bubble::Vpn => self.shown_vpn().map(|e| e.label()),
            Bubble::Fps => self.fps.map(|r| r.label()),
            Bubble::CapsLock => None,
        }
    }

    /// The build with this key as its live activity.
    fn build_live(&self, key: u64) -> Option<tabs::Live> {
        use crate::builds::State;
        let b = self.builds.iter().find(|b| b.key == key)?;
        let (glyph, tint, progress) = match b.state {
            State::Running(p) => (&icons::HAMMER, accent::blue(), p.map(|p| f32::from(p) / 100.0)),
            State::Passed => (&icons::CHECK, accent::green(), Some(1.0)),
            State::Failed => (&icons::X, accent::red(), Some(1.0)),
        };
        Some(tabs::Live { key: "build", glyph, tint, label: b.label(!self.cfg.presenting), spoken: b.spoken(!self.cfg.presenting), progress })
    }

    pub fn alert(&self) -> Option<Alert> {
        // Caps Lock is an alert when it is the only live activity; otherwise it takes a bubble.
        let caps = !self.shows_track() && self.activities() == [Bubble::CapsLock];
        self.timed.iter().map(|t| t.0).chain(self.game.as_ref().map(|_| Alert::Match)).min().or(caps.then_some(Alert::CapsLock))
    }

    /// What the compact Island shows, coarsely: a change opens, swaps or closes its content.
    fn face(&self) -> (Mode, Option<Alert>, Vec<Bubble>, bool, usize) {
        (self.mode, self.alert(), self.activities(), self.download_done.is_some(), self.builds.iter().filter(|b| b.ended()).count())
    }

    /// Applies a poller's report. Rune lands a commit no input caused at once, so an alert the
    /// report opens, swaps or ends animates here as the user's own change would.
    pub(crate) fn report(&mut self, tx: &mut Tx, f: impl FnOnce(&mut Self, &mut Tx) -> bool) -> bool {
        let before = self.face();
        let changed = f(self, tx);
        if self.face() != before { tx.animated() }
        changed
    }

    /// Until when `alert` shows; None when it isn't.
    fn shown_until(&self, alert: Alert) -> Option<f64> { self.timed.iter().find(|t| t.0 == alert).map(|t| t.1) }

    /// Shows `alert` until `until`, in place of `replaces` (itself included) if one shows.
    pub(crate) fn show_alert(&mut self, alert: Alert, until: f64, replaces: &[Alert]) {
        self.timed.retain(|t| t.0 != alert && !replaces.contains(&t.0));
        self.timed.push((alert, until));
    }

    /// A reminder shows: other alerts of its kind wait their turn.
    fn reminding(&self) -> bool { self.shown_until(Alert::Reminder).is_some() }

    /// A reply is being typed into the alert showing: other alerts wait for it.
    fn drafting(&self) -> bool { self.reminding() && !self.reply.text.is_empty() }

    /// Live activities the compact Island has no room for, each in a circle of its own beside it:
    /// away from the display edge the Island hugs, or taking turns right then left when centred.
    pub fn bubbles(&self) -> Vec<(Bubble, [f32; 4])> {
        if self.mode == Mode::Large { return Vec::new() }
        let kinds = self.activities().into_iter().skip(usize::from(!self.shows_track()));
        let [x, y, w, h] = self.rect();
        let (mut right, mut left) = (x + w, x);
        kinds.enumerate().map(|(i, kind)| {
            let want_right = match self.placement.align { -1 => true, 1 => false, _ => i % 2 == 0 };
            // A side with no room left in the window gives way to the other.
            let (fits_right, fits_left) = (right + BUBBLE_GAP + h <= self.placement.canvas_w, left - BUBBLE_GAP - h >= 0.0);
            let x = if if want_right { fits_right || !fits_left } else { fits_right && !fits_left } {
                right += BUBBLE_GAP + h;
                right - h
            } else {
                left -= BUBBLE_GAP + h;
                left
            };
            (kind, [x, y, h, h])
        }).collect()
    }

    /// The alert showing is an event's, with a meeting to join.
    fn joinable(&self) -> bool { self.alert() == Some(Alert::Reminder) && self.reminder_link.is_some() }

    /// The alert showing carries a verification code to copy.
    fn copyable(&self) -> bool { self.alert() == Some(Alert::Reminder) && self.reminder_code.is_some() }

    /// The buttons of the mirrored notification showing; a code's Copy goes first, alone, as it
    /// expires in minutes. Two at most fit the compact Island.
    fn shown_actions(&self) -> &[crate::mirror::Button] {
        match &self.reminder_actions {
            // They name the app or its answers, and a reply would show as it is typed.
            Some(a) if !self.cfg.presenting && a.current() && self.alert() == Some(Alert::Reminder) && !self.copyable() && !self.joinable() => &a.buttons[..a.buttons.len().min(2)],
            _ => &[],
        }
    }

    /// The alert showing has a button: an event's Join, a code's Copy, a match's Show or Accept, a screenshot's Open, or a notification's own.
    fn has_button(&self) -> bool { self.joinable() || self.copyable() || matches!(self.alert(), Some(Alert::Match | Alert::Screenshot)) || !self.shown_actions().is_empty() }

    fn alert_buttons_width(&self) -> f32 {
        if self.shown_actions().is_empty() { return if self.has_button() { 70.0 } else { 0.0 } }
        // Gap, horizontal padding and label, for each visible button.
        self.shown_actions().iter().map(|b| (if b.reply { 208.0 } else { 32.0 }) + estimate_width(&b.label, 12.0).min(ACTION_MAX_W)).sum::<f32>().ceil()
    }

    /// The Island colour at the opacity set for the mode it is in.
    fn island_bg(&self) -> Color {
        let bg = self.cfg.bg();
        bg.alpha(bg.a * if self.mode == Mode::Large { self.cfg.large_opacity } else { self.cfg.compact_opacity } / 100.0)
    }

    pub fn low_battery(&self) -> bool { !self.charging && self.percent.is_some_and(|p| p < 20) }

    fn percent_label(&self) -> String { self.percent.map_or(String::new(), |p| format!("{p}%")) }

    /// The text beside an alert's icon.
    fn alert_label(&self, alert: Alert) -> String {
        match alert {
            Alert::Charging | Alert::Battery => self.percent_label(),
            // It shows on connect and on disconnect.
            Alert::Bluetooth => if self.bluetooth_joined { "Connected" } else { "Disconnected" }.into(),
            Alert::BluetoothLow => {
                let (name, battery) = &self.bluetooth_low_device;
                format!("{} {battery}%", if self.cfg.presenting { "Device".into() } else { tabs::clip(name, 13) })
            }
            // The country it exits from; the live activity after it shows the IP. Fits the alert's width.
            Alert::Vpn => match self.shown_vpn() {
                Some(exit) if !exit.country.is_empty() => tabs::clip(&exit.country, 13),
                _ => "VPN on".into(),
            },
            Alert::VpnOff => "VPN off".into(),
            Alert::Camera => "Camera".into(),
            Alert::Microphone => "Microphone".into(),
            Alert::Volume | Alert::Brightness => String::new(),
            Alert::Privacy => "Privacy on".into(),
            Alert::PrivacyOff => "Privacy off".into(),
            Alert::CapsLock => "Caps Lock".into(),
            Alert::Match => "Match found".into(),
            Alert::Screenshot => "Screenshot".into(),
            // Fits the alert's width.
            Alert::Reminder if self.cfg.presenting && !self.reminder_own => "New alert".into(),
            Alert::Reminder => {
                let title = self.reminder.as_str();
                if title.chars().count() > 13 { format!("{}…", title.chars().take(12).collect::<String>()) } else { title.to_string() }
            }
        }
    }

    fn now_playing_text(&self) -> (String, String) {
        let Some(t) = self.shown_track() else { return Default::default() };
        (t.name.clone(), if t.artist.is_empty() { String::new() } else { format!(" • {}", t.artist) })
    }

    fn now_playing_width(&self) -> f32 {
        let (name, artist) = self.now_playing_text();
        // 2 points of slack, so a title that fits doesn't scroll.
        (estimate_width(&name, 13.0) + estimate_width(&artist, 13.0) + PLAYING_CHROME + 2.0).ceil().clamp(122.0, 300.0)
    }

    /// True when the Island must clear a physical notch (Notch Mode, not Mini).
    fn clears_notch(&self) -> bool { self.cfg.notch_mode && !self.cfg.notch_mini }

    pub fn notch_inset(&self) -> f32 { if self.clears_notch() { 34.0 } else { 0.0 } }

    /// Notch Mode's compact width: the notch, plus the wider half of the glance and its padding on
    /// each side, so neither half sits under the notch. Mirrors `glance`.
    fn notch_glance_width(&self) -> f32 {
        if !self.cfg.notch_auto_size { return 300.0 }
        const NOTCH: f32 = 200.0; // a MacBook notch is about 180-190pt wide; sized for the widest plus slack
        let label = |l: &str| estimate_width(l, 16.0);
        let percent = || label(&self.percent_label());
        let (left, right) = match self.alert() {
            Some(alert) => (20.0, label(&self.alert_label(alert))),
            None if let Some(live) = self.live() => (label(&self.time), 20.0 + label(&live)),
            None => (label(&self.time), match self.weather.temp {
                Some(temp) if !(self.cfg.standby && self.percent.is_some()) => 16.0 + label(&format!("{temp}º")),
                _ if self.charging && self.percent.is_some() => 16.0 + percent(),
                _ => percent(),
            }),
        };
        (NOTCH + 2.0 * (left.max(right) + 12.0)).ceil().max(210.0)
    }

    pub fn size(&self) -> (f32, f32) {
        let notch = self.clears_notch();
        let alerting = self.alert().is_some();
        let track = self.shows_track();
        let concealed = self.conceals(Widget::Panel(self.tab));
        let large = tabs::markup_size(self).unwrap_or(tabs::size(self.tab));
        let mut w = match self.mode {
            Mode::Large if self.tab == Tab::Overview => tabs::overview_width(self),
            Mode::Large if self.tab == Tab::Notes && !concealed => tabs::notes_width(self),
            Mode::Large => large.0,
            _ if matches!(self.alert(), Some(Alert::Volume | Alert::Brightness)) && !notch => 100.0, // just the ring
            _ if self.alert() == Some(Alert::BluetoothLow) && !notch => (68.0 + estimate_width(&self.alert_label(Alert::BluetoothLow), 16.0)).ceil().max(176.0), // padding, icon and gap
            _ if alerting => self.alert_buttons_width() + if notch { self.notch_glance_width() } else { 176.0 },
            _ if track => self.now_playing_width(),
            _ if notch => if self.mode == Mode::Quick || self.cfg.show_info_idle || self.live().is_some() { self.notch_glance_width() } else { 210.0 },
            _ if let Some(live) = self.live() => (110.0 + estimate_width(&live, 15.0)).ceil().max(168.0), // "23:59" + ring + "24:59"
            Mode::Quick | Mode::Still => 140.0, // fits "23:59" + weather/"100%"
        };
        if notch && track && !alerting && self.mode != Mode::Large { w = (w + 40.0).max(300.0) }
        let h = match self.mode {
            // The Overview fits its tiles.
            Mode::Large if self.tab == Tab::Overview => ((self.notch_inset() - LARGE_EDGE).max(0.0) + 2.0 * LARGE_EDGE + tabs::overview_height(self)).min(self.placement.max_h().max(large.1)),
            // Controls grows with its sliders, and scrolls past what the display holds.
            Mode::Large if self.tab == Tab::Controls => ((self.notch_inset() - LARGE_EDGE).max(0.0) + tabs::controls_height(self)).min(self.placement.max_h().max(large.1)),
            Mode::Large => (self.notch_inset() - LARGE_EDGE).max(0.0) + large.1,
            _ => self.cfg.compact_h(),
        };
        (w, h)
    }

    /// Hidden, the Island tucks into the display's top with just a lip showing; a hover unhides
    /// it, so it slides back down.
    pub fn rect(&self) -> [f32; 4] {
        let [x, y, w, h] = self.placement.rect(self.size());
        if !self.tucked() { return [x, y, w, h] }
        [x, TUCK_LIP - h, w, h]
    }

    /// Hidden at the display's top. Elsewhere the Island hides in place instead, drawn clear.
    fn tucked(&self) -> bool { self.hidden() && self.placement.at_top() }

    /// Out of its tuck, the Island rests below the display's top, past the lip the pointer found.
    /// This strip spans that gap and counts as the Island, so the pointer still on the lip keeps
    /// it out instead of it tucking back under the pointer and coming out again, over and over.
    /// Only while the pointer is on the Island, or just left it (`left`, so it can cross onto the
    /// strip): otherwise clicks above an open Island pass through to what is under it.
    fn edge_strip(&self) -> Option<[f32; 4]> {
        if !self.hiding() || !self.placement.at_top() || self.mode == Mode::Still || !(self.hovered || self.left) { return None }
        let [x, y, w, _] = self.rect();
        (y > 0.0).then_some([x, 0.0, w, y])
    }

    /// The tab dock's rect, the gap to the Island included: under the Large Island, or over it
    /// when the Island stands on the bottom of the display.
    fn dock_rect(&self) -> Option<[f32; 4]> {
        if self.mode != Mode::Large { return None }
        let (h, gap, button, space) = DOCK;
        let n = self.visible_tabs().len() as f32;
        let w = n * button + (n - 1.0) * space + 2.0 * space;
        let [x, y, iw, ih] = self.rect();
        // Not clamp: a dock wider than the canvas would panic it.
        let left = (x + iw / 2.0 - w / 2.0).min(self.placement.canvas_w - w - 4.0).max(4.0);
        Some([left, if self.placement.top { y + ih } else { y - gap - h }, w, gap + h])
    }

    /// The Island's corner radii, in Rune's `corners` order: a capsule compact, 44 open; notch
    /// mode squares the top.
    fn corner_radii(&self) -> [f32; 4] {
        if self.cfg.win95() { return [0.0; 4] }
        let r = if self.mode == Mode::Large { 44.0 } else { self.rect()[3] / 2.0 };
        if self.cfg.notch_mode { [0.0, 0.0, r, r] } else { [r; 4] }
    }

    /// What the pointer can be over: the Island at its hover scale with the edge strip and the
    /// bubbles beside it, then the dock under Large. Apart, as the dock is wider than the Island.
    pub(crate) fn parts(&self) -> Vec<Rounded> {
        // Out of a picture of the screen, it is not there to click either.
        if self.unseen() { return Vec::new() }
        let rect = self.rect();
        let grow = (HOVER_SCALE - 1.0) / 2.0;
        let island = Rounded { rect, radii: self.corner_radii() }.grow(rect[2] * grow + 2.0, rect[3] * grow + 2.0);
        let ([x, y, w, h], [tl, tr, br, bl]) = (island.rect, island.radii);
        // The edge strip reaches the display's top: square there.
        let (y, h, radii) = if self.edge_strip().is_some() { (0.0, y + h, [0.0, 0.0, br, bl]) } else { (y, h, [tl, tr, br, bl]) };
        let bubbles = self.bubbles();
        let l = bubbles.iter().map(|b| b.1[0]).fold(x, f32::min);
        let r = bubbles.iter().map(|b| b.1[0] + b.1[2]).fold(x + w, f32::max);
        // Bubbles are as tall and as round as the compact Island, so its corners stand for theirs.
        let mut parts = vec![Rounded { rect: [l, y, r - l, h], radii }];
        // Rounded on the far side, as the dock's pill; square across the gap to the Island.
        let pill = self.cfg.radius(DOCK.0 / 2.0);
        let dock_radii = if self.placement.top { [0.0, 0.0, pill, pill] } else { [pill, pill, 0.0, 0.0] };
        parts.extend(self.dock_rect().map(|rect| Rounded { rect, radii: dock_radii }));
        parts
    }

    /// Room around each of the open Island's parts (`cfg.safe_zone`) that counts as the Island,
    /// so a pointer that strays just past an edge doesn't close it. Only while the pointer is on
    /// it: clicks beside an Island resting open (standby) pass through to what is under it.
    fn safe_zones(&self) -> Vec<Rounded> {
        let m = self.cfg.safe_zone;
        if m <= 0.0 || self.mode == Mode::Still || !self.hovered || self.open_select.is_some() { return Vec::new() }
        self.parts().into_iter().map(|p| p.grow(m, m)).collect()
    }

    /// The Island rests and hands focus back: the pointer left or pressed beside it in the safe
    /// zone, or something is to be pasted.
    pub(crate) fn close(&mut self, tx: &mut Tx) {
        tx.blur();
        self.set_mode(Mode::Still);
        self.give_focus_back();
    }

    // --- Tabs ---

    /// The dock's tabs: the saved order without the hidden ones and those with nothing to show.
    pub fn visible_tabs(&self) -> Vec<Tab> {
        self.cfg.tab_order.iter().copied().filter(|t| !self.cfg.hidden_tabs.contains(t) && tabs::has_content(self, *t)).collect()
    }

    pub(crate) fn first_tab(&self) -> Tab {
        let visible = self.visible_tabs();
        if visible.contains(&self.cfg.default_tab) { self.cfg.default_tab } else { visible.first().copied().unwrap_or(Tab::Search) }
    }

    // --- Modes ---

    /// Where the Island rests when nothing holds it open.
    pub fn rest(&self) -> Mode {
        // Standby is on by default, so the opt-in settings win over it or they could never apply.
        // Hiding wins over both, since it only works at Still. The focused app's rule wins over all.
        match self.app_rule() { FullscreenRule::Standby => return Mode::Quick, FullscreenRule::Still => return Mode::Still, FullscreenRule::NoChange | FullscreenRule::Hidden => {} }
        if self.hiding() { Mode::Still } else if self.cfg.large_standby { Mode::Large } else if self.cfg.standby { Mode::Quick } else { Mode::Still }
    }

    /// Every mode change but a jump straight to a tab (Cmd+number, the Shelf) goes through here;
    /// Still means wherever the Island rests.
    pub fn set_mode(&mut self, mode: Mode) {
        let was = self.mode;
        self.mode = if mode == Mode::Still { self.rest() } else { mode };
        self.large_by_hand = mode == Mode::Large;
        if self.mode == Mode::Large && was != Mode::Large {
            if self.cfg.open_default_tab { self.tab = self.first_tab() }
            // An agent waiting on an answer goes over the default tab.
            if !self.agents.requests.is_empty() && self.visible_tabs().contains(&Tab::Agents) { self.tab = Tab::Agents }
            self.entered_tab();
        }
        // Resting closes an open select even when the Island rests in Large.
        if mode == Mode::Still || self.mode != Mode::Large { self.open_select = None }
        if self.mode != Mode::Large { self.tab_changed = false; self.linger_until = None; self.close_at = None }
    }

    pub fn hover(&mut self, hovered: bool, tx: &mut Tx) { self.set_over(0, hovered, tx) }

    fn hover_dock(&mut self, hovered: bool, tx: &mut Tx) { self.set_over(1, hovered, tx) }

    /// Moving from the Island to its dock leaves one before entering the other: the Island
    /// rests only if the pointer is over neither by the next poll.
    fn set_over(&mut self, part: usize, inside: bool, tx: &mut Tx) {
        let was = self.hovered;
        self.over[part] = inside;
        self.hovered = self.over.iter().any(|o| *o);
        if self.hovered && !was {
            self.close_at = None;
            // Each show makes a new layer surface, so this is asked again on every entry; not while
            // it has the keys, as sway takes them away when asked twice.
            if !self.focused && let Some(me) = &self.me { me.allow_keys() }
            self.remember_prior(|_| {});
            // A tucked Island slides out once the pointer has stayed on it (`poll_timers`).
            if !self.tucked() { self.open_on_hover(part) }
        } else if !self.hovered {
            self.art_hovered = false;
            self.marquee_hovered = None;
            self.left = true;
            tx.wake_at(tx.clock());
        }
    }

    /// The compact Island under the pointer opens: Quick, or Large when idle info asks for it.
    fn open_on_hover(&mut self, part: usize) {
        // Not from a bubble: Large has none, so the hover would vanish and close it again. Not
        // from hiding either: the idle info was out of sight, so the hover first shows it.
        if self.mode == Mode::Still && self.cfg.show_info_idle && !self.playing() && part != 2 && !self.hidden() { self.set_mode(Mode::Large) }
        else if self.mode != Mode::Large { self.set_mode(Mode::Quick) }
    }

    /// The pointer stayed off the Island and its dock.
    fn leave(&mut self, tx: &mut Tx) -> bool {
        if self.hovered { return false }
        // Kept open by choice: Large waits for a click or the shortcut. A colour pick takes the
        // pointer away on purpose, and a mark drawn on a screenshot may run past the Island's edge;
        // `pick_ended` and `linger` then give it time to come back. So does a playing
        // teleprompter, until its script ends.
        if self.mode == Mode::Large && (!self.cfg.close_on_leave || self.colors.picking || self.screen_text.held() || self.finding() || self.prompting()) {
            self.close_at = None;
            return std::mem::take(&mut self.left);
        }
        let now = tx.clock();
        let left = std::mem::take(&mut self.left);
        if left && self.mode == Mode::Large && let Some(at) = self.linger_until && now < at {
            self.close_at = Some(at);
            tx.wake_at(at);
            return false;
        }
        if !left && !self.close_at.is_some_and(|t| now >= t) { return false }
        self.close_at = None;
        // An open select's menu is modal: the Island under it hears no hover, so it stays open until the menu closes.
        if self.open_select.is_none() { self.close(tx) }
        true
    }

    /// A click on a bubble opens Large, on the activity's tab when it has a visible one.
    fn open_bubble(&mut self, kind: Bubble, tx: &mut Tx) {
        tx.blur();
        self.set_mode(Mode::Large);
        if let Bubble::Plugin(i) = kind { self.plugins.open = i }
        if let Some(tab) = kind.tab(self).filter(|t| self.visible_tabs().contains(t)) {
            self.set_tab(tab);
        }
        // The bubble is gone in Large, so its hover is too; the Island closes unless the pointer reaches it.
        self.bubble_hovered = None;
        self.over[2] = false;
        self.hovered = self.over.iter().any(|o| *o);
        self.close_unless_reached(tx);
    }

    /// A colour pick or a teleprompter's script ended with the pointer anywhere: the tab stays a
    /// moment, and closes as usual unless the pointer comes back to it.
    pub(crate) fn pick_ended(&mut self, tx: &mut Tx) {
        if self.mode == Mode::Large && self.cfg.close_on_leave { self.close_unless_reached(tx) }
    }

    /// The pointer is off the Island through no wish to leave: a drag that held it open let go
    /// outside, or the Island shrank. Rune may report the pointer gone only after this, so the
    /// wait covers a leave still to come.
    pub(crate) fn linger(&mut self, tx: &mut Tx) {
        let at = tx.clock() + 3.0;
        self.linger_until = Some(self.linger_until.map_or(at, |t| t.max(at)));
        if self.mode == Mode::Large && self.cfg.close_on_leave { self.close_unless_reached(tx) }
    }

    /// Large closes in a few seconds unless the pointer reaches the Island (`set_over` clears it).
    fn close_unless_reached(&mut self, tx: &mut Tx) {
        if self.hovered { return }
        let at = tx.clock() + 3.0;
        self.close_at = Some(at);
        tx.wake_at(at);
    }

    /// A click on the Island itself: Large opens and closes.
    pub fn toggle(&mut self, tx: &mut Tx) {
        tx.blur();
        let closing = self.mode == Mode::Large;
        let call = !closing && self.alert().is_none() && !self.shows_track() && self.activities().first() == Some(&Bubble::Call);
        self.set_mode(if closing { Mode::Quick } else { Mode::Large });
        if call && let Some(tab) = Bubble::Call.tab(self) { self.set_tab(tab) }
        if closing { self.give_focus_back() }
    }

    /// The system-wide shortcut: opens Large Mode with keyboard focus (`token` is Wayland's for
    /// the press), or closes it again.
    pub fn hotkey_with(&mut self, token: Option<String>, tx: &mut Tx) {
        tx.blur();
        // Resting in Large (Large standby) is not open: the hotkey opens it by hand and takes focus.
        if self.large_open() {
            self.set_mode(if self.hovered { Mode::Quick } else { Mode::Still });
            return self.give_focus_back();
        }
        self.close_at = None;
        self.set_mode(Mode::Large);
        self.remember_prior(move |s| if s.mode == Mode::Large && let Some(me) = &s.me { me.take_focus(token) });
    }

    /// Remembers the window that has focus, to hand it back on close; `then` runs once it is
    /// known. GNOME Wayland asks Window Calls off the UI thread, as focus would name the Island.
    fn remember_prior(&mut self, then: impl FnOnce(&mut Island) + Send + 'static) {
        // Plasma Wayland names no window to remember; KWin follows focus for `give_focus_back`.
        #[cfg(target_os = "linux")]
        platform::track_focus();
        if !self.focused && matches!(self.me, Some(Host::Window(_))) { self.prior = platform::focused_window() }
        #[cfg(target_os = "linux")]
        if !self.focused && self.prior.is_none() && let Some(me @ Host::Window(_)) = self.me.clone() {
            return me.spawn(platform::gnome_focused_window, move |s, w| { if w.is_some() { s.prior = w } then(s) });
        }
        then(self)
    }

    /// The window that had focus last before the Island.
    pub(crate) fn prior(&self) -> Option<platform::WindowId> { self.prior }

    /// Follows focus from window to window while the Island is open without it: `prior` is else
    /// as old as the pointer's arrival. Ripple's own window leaves it as it is, since a click
    /// focuses the Island a moment before it hears of it. Off the UI thread, as X11 is asked each
    /// time; the Island hears only of a change.
    pub(crate) fn follow_prior(&self) {
        let (false, Some(me @ Host::Window(_)), prior) = (self.focused, self.me.clone(), self.prior) else { return };
        std::thread::spawn(move || {
            let now = platform::focused_window();
            if now != prior && !now.is_some_and(crate::paste::ours) { me.update(move |s, _| if !s.focused && s.prior == prior { s.prior = now }) }
        });
    }

    /// Hands keyboard focus back to the window that had it before the Island took it.
    fn give_focus_back(&mut self) {
        if !self.focused { return }
        if let Some(window) = self.prior { platform::focus_window(window) }
        #[cfg(target_os = "linux")]
        if self.prior.is_none() { platform::focus_previous() }
        // Given away; the focus event may lag, and a second close mustn't steal it back.
        self.focused = false;
    }

    pub fn window_focus(&mut self, focused: bool, tx: &mut Tx) {
        #[cfg(target_os = "linux")]
        if !focused && self.passthrough.still_focused_on_x11() { return }
        self.focused = focused;
        if focused || self.hovered || self.prompting() { return }
        tx.blur();
        self.set_mode(Mode::Still);
    }

    /// Switches to `tab`, sliding the way it lies from the current one, and loads what it shows.
    pub fn set_tab(&mut self, tab: Tab) {
        let visible = self.visible_tabs();
        let at = |t: Tab| visible.iter().position(|v| *v == t);
        if let (Some(from), Some(to)) = (at(self.tab), at(tab))
            && from != to
        {
            self.tab_dir = if to > from { 1 } else { -1 };
        }
        self.tab = tab;
        self.entered_tab();
    }

    pub fn move_tab(&mut self, direction: i32) {
        let visible = self.visible_tabs();
        let Some(i) = visible.iter().position(|t| *t == self.tab) else { return };
        let next = i as i32 + direction;
        if next < 0 || next >= visible.len() as i32 { return }
        self.open_tab(visible[next as usize]);
    }

    /// The user's tab change: `set_tab`, and it earns the linger.
    fn open_tab(&mut self, tab: Tab) {
        if self.tab != tab && self.mode == Mode::Large { self.tab_changed = true }
        self.set_tab(tab);
    }

    fn entered_tab(&mut self) {
        self.open_select = None;
        self.undo = None;
        if self.mode == Mode::Large { tabs::entered(self) }
    }

    // --- Shelf ---

    /// Opens Large straight on `tab`, the starred tab aside; a pending close no longer applies.
    pub(crate) fn open_by_hand(&mut self, tab: Tab) {
        self.close_at = None;
        self.mode = Mode::Large;
        self.large_by_hand = true;
        self.open_tab(tab);
    }

    /// A file drag over the Island opens the Shelf; one that leaves without dropping lets it rest.
    fn drop_hover(&mut self, over: bool, _: &mut Tx) {
        self.shelf.dropping = over;
        if over {
            self.open_by_hand(Tab::Shelf);
        } else if !self.hovered && !self.shelf.desktop_drag {
            self.set_mode(Mode::Still);
        }
    }

    /// A drag starting anywhere on the desktop opens the Shelf, ready for the drop. When it ends
    /// it rests, even under the pointer, unless files are over the Island: then the drop or the
    /// drag leaving decides.
    pub fn desktop_drag(&mut self, active: bool) {
        if active {
            if !self.visible_tabs().contains(&Tab::Shelf) { return }
            self.shelf.desktop_drag = true;
            self.open_by_hand(Tab::Shelf);
        } else if std::mem::take(&mut self.shelf.desktop_drag) && !self.shelf.dropping {
            self.set_mode(Mode::Still);
        }
    }

    /// Dropped files go on top of the Shelf; one already there moves up.
    pub fn drop_files(&mut self, files: &[std::path::PathBuf], _: &mut Tx) {
        self.shelf_put(files, &[], |shelf| {
            shelf.retain(|f| !files.contains(f));
            shelf.splice(0..0, files.iter().cloned());
        });
        self.shelf.dropping = false;
        self.shelf.desktop_drag = false;
        self.open_by_hand(Tab::Shelf);
    }

    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.mode == Mode::Large && self.markup_key(ev, tx) { return true }
        if self.prompter_key(ev, tx) || self.mode == Mode::Large && self.find_key(ev, tx) { return true }
        match ev.key {
            Key::Right => self.move_tab(1),
            Key::Left => self.move_tab(-1),
            Key::Command(c @ '1'..='9') => {
                let visible = self.visible_tabs();
                // 9 is the last tab, however many there are, as in browsers.
                let tab = if c == '9' { visible.last() } else { visible.get(c as usize - '1' as usize) };
                let Some(&tab) = tab else { return false };
                self.open_by_hand(tab);
            }
            _ => return false,
        }
        // Keyboard tab changes land at once: they repeat too often to animate.
        tx.instant();
        true
    }

    /// Typing while a dock button has focus jumps to the tab of that name; letters typed within
    /// a second of each other add up ("ca" picks Calendar over Clipboard).
    fn dock_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Key::Text(typed) = &ev.key else { return false };
        let now = tx.clock();
        if now > self.type_ahead.1 { self.type_ahead.0.clear() }
        // A Space that starts nothing presses the focused button, as it always did.
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || (typed.trim().is_empty() && self.type_ahead.0.is_empty()) { return false }
        self.type_ahead = (self.type_ahead.0.clone() + &typed.to_lowercase(), now + 1.0);
        if let Some(tab) = tab_named(&self.visible_tabs(), &self.type_ahead.0) {
            self.open_tab(tab);
            tx.instant();
            tx.focus(format!("dock-{}", tab as u8), true);
        }
        true
    }

    /// A horizontal wheel or trackpad swipe over the Large Island changes tab.
    pub fn wheel(&mut self, e: WheelEvent, tx: &mut Tx) -> bool {
        let now = tx.clock();
        if self.mode != Mode::Large { return false }
        // A fresh touch starts a new gesture. A pause in a trackpad gesture does not: the
        // fingers are still down, so the rest of that swipe stays spent. A wheel that reports
        // no phases has no touch, so an idle gap starts its next run instead.
        let touch = e.phase == GesturePhase::Began && !e.momentum;
        if touch || (!self.wheel_phased && !e.momentum && now > self.wheel_reset) {
            self.wheel = 0.0;
            self.wheel_spent = false;
        }
        if touch { self.wheel_phased = true }
        if e.phase == GesturePhase::Ended { self.wheel_phased = false }
        self.wheel_reset = now + 0.2;
        if e.dy.abs() > e.dx.abs() { return false }
        if self.wheel_spent { return true }
        // Content moving left (negative dx) is a swipe to the next tab.
        self.wheel -= e.dx;
        if self.wheel.abs() >= 60.0 {
            let direction = if self.wheel > 0.0 { 1 } else { -1 };
            self.wheel = 0.0;
            self.wheel_spent = true;
            self.move_tab(direction);
        }
        true
    }

    /// A press on the Island's own surface: a short one toggles Large, a sideways drag of 60
    /// points or more changes tab.
    pub fn drag(&mut self, d: &mut Drag, tx: &mut Tx) {
        if d.phase != Phase::Up || d.cancelled() { return }
        if d.dx.abs() <= 8.0 && d.dy.abs() <= 8.0 {
            if self.mode != Mode::Large && self.alert() == Some(Alert::Screenshot) {
                return self.open_screenshot_alert();
            }
            return self.toggle(tx);
        }
        if self.mode != Mode::Large || tx.clock() < self.swipe_lock_until { return }
        if d.dx.abs() < 60.0 || d.dx.abs() <= d.dy.abs() { return }
        self.swipe_lock_until = tx.clock() + 0.8;
        self.move_tab(if d.dx > 0.0 { -1 } else { 1 });
    }

    // --- Settings ---

    /// Picks up settings another window changed.
    pub fn reload(&mut self) {
        self.finder.settings.take();
        let old = std::mem::replace(&mut self.cfg, self.store.get());
        self.sync_settings_changed(&old);
        // No more readings come once no app is chosen, so the last one ends here.
        if self.cfg.hide_apps.is_empty() { self.hide_app = false }
        self.watch_front();
        // A Large kept open after the pointer left (`close_on_leave` off) stays through a settings change.
        if self.mode != Mode::Large || (!self.hovered && self.cfg.close_on_leave && !self.prompting()) { self.set_mode(Mode::Still) }
        if !self.visible_tabs().contains(&self.tab) {
            self.set_tab(self.first_tab());
        }
        let size = self.screen().size;
        // What `layer` reads besides the placement.
        let zones = |c: &Config| (c.overlap_panels, c.reserve_space, c.notch_mode);
        if old.display != self.cfg.display || zones(&old) != zones(&self.cfg) || Placement::of(&old, size) != Placement::of(&self.cfg, size) { self.place_window() }
        if old.location != self.cfg.location { self.location_changed() } else if old.weather_unit != self.cfg.weather_unit { self.refresh_weather() }
        if old.bg_image != self.cfg.bg_image { self.load_background() }
        if old.hour12 != self.cfg.hour12 { self.set_clock() }
        if old.fps_counter != self.cfg.fps_counter {
            if !self.cfg.fps_counter { self.fps = None }
            // Turned off and on, it tries again: a refusal shown before may no longer hold.
            if let Some(settings) = &self.settings_app { settings.update(|s, _| s.fps_refused = None) }
            if let Some(kick) = &self.fps_kick { kick.set(self.cfg.fps_counter) }
        }
        if old.hide_from_capture != self.cfg.hide_from_capture && let Some(w) = self.passthrough.window() { platform::hide_from_capture(w, self.cfg.hide_from_capture) }
        if !old.lyrics && self.cfg.lyrics { self.fetch_lyrics() }
        if old.screenshot_alerts != self.cfg.screenshot_alerts { self.screenshots_track() }
        if old.auto_launch != self.cfg.auto_launch {
            let on = self.cfg.auto_launch;
            std::thread::spawn(move || system::set_auto_launch(on));
        }
        self.release_hotkeys();
        tabs::reloaded(self, &old);
    }

    /// Wakes the watcher of the app in front when a setting needs it.
    pub fn watch_front(&self) {
        if needs_front(&self.cfg) && let Some(kick) = &self.front_kick { let _ = kick.send(()); }
    }

    /// Changes the settings from the Island itself (tasks, the T3 choices); an open Settings
    /// window shows the change.
    pub fn save(&mut self, f: impl FnOnce(&mut Config)) {
        // A headless run has no other window to write the store, and its scene set `cfg` itself:
        // the store would only overwrite the scene.
        if rune::is_headless() { return f(&mut self.cfg) }
        self.cfg = self.store.update(f);
        if let Some(settings) = &self.settings_app { settings.update(|s, _| s.refresh()) }
    }

    /// Another city's weather is asked for. The old one's goes at once, so nothing (the Overview,
    /// the rain alert, the sun's themes) reads it as the new city's.
    pub fn location_changed(&mut self) {
        self.weather = Weather::default();
        self.refresh_weather();
    }

    fn refresh_weather(&self) { if let Some(kick) = &self.weather_kick { let _ = kick.send(()); } }

    /// Takes on `weather` fetched for `location`, unless another city was picked meanwhile. True when it changed.
    fn set_weather(&mut self, location: &str, weather: Weather) -> bool {
        self.cfg.location == location && self.weather != weather && { self.weather = weather; true }
    }

    /// Once a second: a profile's set time came. An Island in use isn't changed under the user: it waits until that closes.
    fn scheduled_profile(&mut self) -> bool {
        let now = crate::profiles::now();
        if rune::is_headless() || !self.cfg.profile_due(now) || self.large_open() || self.hovered { return false }
        self.store.update(|c| { c.follow_profiles(now); });
        self.reload();
        if let Some(settings) = &self.settings_app { settings.update(|s, _| s.refresh()) }
        true
    }

    fn load_background(&mut self) {
        self.background = None;
        let url = self.cfg.bg_image.trim().to_string();
        let Some(me) = self.me.clone() else { return };
        if url.is_empty() || url == "none" { return }
        std::thread::spawn(move || fetch_image(&me, url.clone(), false, move |s, image| if s.cfg.bg_image.trim() == url { s.background = Some(image) }));
    }

    // --- The clock ---

    fn set_clock(&mut self) {
        let ms = crate::date::now_ms();
        // A headless capture reads the same clock on every machine.
        let now = if rune::is_headless() { LocalTime::at_offset(1_767_260_460_000, 0) } else { LocalTime::at(ms) };
        self.time = crate::date::clock(now.hour, now.minute, self.cfg.hour12);
        self.date = crate::date::format_date(now.year, now.month, now.day);
        self.today = (now.year, now.month, now.day);
        self.minutes = now.hour * 60 + now.minute;
    }

    // --- What the pollers report ---

    /// Shows `title`, Ripple's own words, now, in place of any reminder showing.
    pub fn remind(&mut self, title: String, now: f64) { self.show_reminder(crate::reminders::Alert::own(title), now) }

    /// While a reply is being typed, the alert waits its turn rather than take the draft away.
    pub fn show_reminder(&mut self, alert: crate::reminders::Alert, now: f64) {
        if self.drafting() { return self.offer(Reminder { title: alert.title, own: alert.own, link: alert.link, code: alert.code, actions: alert.actions, tab: alert.tab, ..Self::script(String::new()) }) }
        self.reminders.ended();
        self.put_up(alert, now)
    }

    fn put_up(&mut self, alert: crate::reminders::Alert, now: f64) {
        self.reply = Default::default();
        self.show_alert(Alert::Reminder, now + alert.secs, &[]);
        (self.reminder, self.reminder_own, self.reminder_link, self.reminder_code, self.reminder_actions) = (alert.title, alert.own, alert.link, alert.code, alert.actions);
        if let Some(tab) = alert.tab { self.set_tab(tab) }
        if !self.large_open() { self.set_mode(Mode::Quick) }
    }

    /// Holds a reminder until the Island may show it (`deliver`).
    pub fn offer(&mut self, reminder: Reminder) { self.reminders.offer(reminder) }

    /// Reminders wait: Large is open, or it's quiet. Headless runs show none, so every machine
    /// renders the same.
    fn holds_reminders(&self) -> bool { rune::is_headless() || self.large_open() || self.quiet() }

    /// Once a second: what waits shows as one alert, unless reminders are held or one from
    /// elsewhere shows.
    fn deliver(&mut self, now: f64) {
        if self.holds_reminders() || self.drafting() { return }
        let mut reminders = std::mem::take(&mut self.reminders);
        reminders.retain(|r| self.stands(r));
        // One that ends this tick no longer shows: the poll after this second sweeps it.
        let on_screen = self.shown_until(Alert::Reminder).is_some_and(|until| now < until);
        let next = reminders.next(on_screen);
        self.reminders = reminders;
        let Some(mut a) = next else { return };
        let (mut tasks, mut events) = (Vec::new(), Vec::new());
        for r in std::mem::take(&mut a.fresh) {
            match r.source {
                Source::Task => tasks.push(r.id),
                Source::Event => events.push(r.id),
                Source::Agent | Source::Script => {}
            }
        }
        if !tasks.is_empty() { self.tasks_reminded(tasks) }
        if !events.is_empty() { self.events_alerted(events) }
        self.put_up(a, now)
    }

    /// Whether what a waiting reminder is about is still so.
    fn stands(&self, r: &Reminder) -> bool {
        // A replacement can arrive while the first notification is still queued.
        // Keep a code copyable even after the desktop popup times out.
        if let Some(actions) = &r.actions && (!self.cfg.mirror_notifications || (!actions.current() && r.code.is_none())) { return false }
        match r.source {
            Source::Task => self.task_due(&r.id),
            Source::Event => self.event_due(&r.id),
            Source::Agent => self.agents_asking(&r.id),
            // Its id starts with when it was offered.
            Source::Script => r.id.split('-').next().and_then(|ms| ms.parse::<i64>().ok()).is_some_and(|ms| crate::date::now_ms() - ms <= crate::notify::STALE_MS),
        }
    }

    /// Non-urgent alerts (water, breaks, rain, and everything `offer`ed) wait: it's quiet hours,
    /// or an app is full screen and that is set to quiet too. Downloads don't show. Low battery shows.
    pub fn quiet(&self) -> bool {
        (self.cfg.quiet_fullscreen && self.fullscreen) || (self.cfg.quiet_hours && self.cfg.quiet_at(LocalTime::at(crate::date::now_ms()).hour))
    }

    /// A reminder of the Island's own (water, breaks, rain) may show now: none is held, and none
    /// shows, which it would replace; one held back stays due until then.
    fn may_remind(&self) -> bool { !self.holds_reminders() && !self.reminding() }

    /// Large is open by hand or under the pointer, not merely resting there (large_standby).
    pub(crate) fn large_open(&self) -> bool {
        self.mode == Mode::Large && (self.large_by_hand || self.hovered)
    }

    /// Once a second: the 20-20-20 eye break and the hourly break, paused while an app is full
    /// screen. One due while Large is open waits until it closes.
    fn break_reminders(&mut self, now: f64) {
        let elapsed = now - std::mem::replace(&mut self.break_tick, now);
        let on = [self.cfg.eye_breaks, self.cfg.hourly_breaks];
        let paused = self.fullscreen || !self.may_remind();
        if let Some(i) = count_breaks(&mut self.break_left, on, elapsed, paused) {
            self.remind(["Look away 20s", "Take a break"][i].into(), now);
        }
    }

    /// On the hour within the set hours, while the Water widget is on the Overview and today's
    /// glasses are short of the goal.
    pub fn water_reminders(&mut self, now: f64) {
        if !self.may_remind() { return }
        let t = LocalTime::at(crate::date::now_ms());
        let mark = (crate::date::days_from_civil(t.year, t.month, t.day), t.hour);
        // Track the hour even while reminders are off, so turning them on or adding the widget mid-hour stays quiet.
        if !hour_turned(&mut self.water_mark, mark) || !self.cfg.water_reminders || !self.cfg.on_dashboard(crate::config::Widget::Water) { return }
        if water_due(&self.cfg, mark) { self.remind("Drink water".into(), now) }
    }

    /// "Rain at 2:00": when the coming rain or snow starts, on the user's clock.
    pub fn precip_label(&self) -> String {
        let Some((at, snow)) = self.weather.precip else { return String::new() };
        let t = LocalTime::at(at * 1000);
        format!("{} at {}", if snow { "Snow" } else { "Rain" }, crate::date::clock(t.hour, t.minute, self.cfg.hour12))
    }

    /// Once a second: an alert once rain or snow is due within the hour; Large waits for compact.
    fn rain_alert(&mut self, now: f64) {
        // `rain_alerted` stays through a pause in the rain: `rain_due` lets only rain 3 hours away from it alert again.
        let Some((at, _)) = self.weather.precip else { return };
        if !self.cfg.rain_alerts || !self.may_remind() { return }
        if !rain_due(at, crate::date::now_secs(), self.rain_alerted.get(&self.cfg.location).copied()) { return }
        self.rain_alerted.insert(self.cfg.location.clone(), at);
        self.remind(self.precip_label(), now);
    }

    /// The alert's Join button: opens the meeting and ends the alert.
    fn join(&mut self) {
        if let Some(link) = self.reminder_link.take() { system::open_external(&link) }
        self.end_alert(Alert::Reminder);
    }

    /// Ends `alert` early, the way an action on it does.
    pub(crate) fn end_alert(&mut self, alert: Alert) {
        self.timed.retain(|t| t.0 != alert);
        self.set_mode(Mode::Still);
    }

    /// The alert's Copy button: copies the code, and the alert says so before it ends. A meeting
    /// batched with the code, or the notification's own buttons, keep the alert, now in Copy's place.
    fn copy_code(&mut self, tx: &mut Tx) {
        let Some(code) = self.reminder_code.take() else { return };
        tx.copy(code);
        if self.reminder_link.is_some() || self.reminder_actions.is_some() { return }
        // Reminders arriving meanwhile wait for "Copied" to end, rather than bring back the code copied.
        self.reminders.ended();
        (self.reminder, self.reminder_own) = ("Copied".into(), true);
        self.show_alert(Alert::Reminder, tx.clock() + 1.5, &[]);
    }

    /// Retire the buttons immediately so a double click can't send the action twice.
    fn act(&mut self, i: usize, tx: &mut Tx) {
        if !self.cfg.mirror_notifications { return }
        let Some(button) = self.shown_actions().get(i) else { return };
        if button.reply && self.reply.text.trim().is_empty() { return }
        let response = button.reply.then(|| std::mem::take(&mut self.reply.text));
        let Some(actions) = self.reminder_actions.take() else { return };
        if let Some(me) = self.me.clone() {
            std::thread::spawn(move || if let Err(why) = crate::mirror::act(&actions, i, response.as_deref()) { me.update(move |s, tx| s.unsent(why, response, tx)) });
        }
        self.reminders.ended();
        self.show_alert(Alert::Reminder, tx.clock(), &[]);
        // Another button, such as Mark read, sends no reply: a typed one goes to the clipboard.
        self.keep_draft(crate::mirror::Unsent::Unreachable, tx);
    }

    /// A press that didn't reach the app. A typed reply goes to the clipboard rather than be lost.
    fn unsent(&mut self, why: crate::mirror::Unsent, draft: Option<String>, tx: &mut Tx) {
        let title = match why { crate::mirror::Unsent::Gone => "Already dismissed", crate::mirror::Unsent::Unreachable => "Not sent" };
        let title = if let Some(draft) = draft { tx.copy(draft); format!("{title}: reply copied") } else { title.into() };
        if self.reminding() { self.own_alert(title) } else { self.remind(title, tx.clock()) }
    }

    /// The alert or its notification ended mid-draft: the text goes to the clipboard, as a failed send's does.
    fn keep_draft(&mut self, why: crate::mirror::Unsent, tx: &mut Tx) {
        let draft = std::mem::take(&mut self.reply.text);
        self.reply = Default::default();
        if draft.trim().is_empty() { return }
        // The draft's own alert: the note takes its place now rather than queue behind it.
        self.timed.retain(|t| t.0 != Alert::Reminder);
        self.unsent(why, Some(draft), tx)
    }

    /// Once a second: the alerts `ripple notify` queued, to show like any reminder.
    fn notifications(&mut self) {
        let Some(dir) = self.store.dir() else { return };
        for title in crate::notify::take(&dir) { self.script_alert(title) }
    }

    /// Another app's notification, while mirroring is on.
    pub fn mirror(&mut self, notice: crate::mirror::Notice) {
        if !self.cfg.mirror_notifications { return }
        let (title, code) = (notice.title(), notice.code());
        // An update (a download's progress, the next track) is news only when it brings a code.
        if title.is_empty() || (notice.update && code.is_none()) { return }
        self.offer(Reminder { code, actions: notice.actions, ..Self::script(title) })
    }

    /// Ripple's own news: queued like a script's, and shown while presenting too.
    pub fn own_alert(&mut self, title: String) { self.offer(Reminder { own: true, ..Self::script(title) }) }

    /// A script's or a plugin's alert: it goes stale like a queued one.
    /// A code in its text gets a Copy button.
    pub fn script_alert(&mut self, title: String) {
        let code = crate::mirror::code(&title);
        self.offer(Reminder { code, ..Self::script(title) })
    }

    fn script(title: String) -> Reminder {
        // The count keeps two equal texts offered in one millisecond two alerts.
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Reminder { source: Source::Script, id: format!("{}-{n}", crate::date::now_ms()), title, own: false, link: None, code: None, actions: None, tab: None }
    }

    /// An alert shows on the compact Island, except over a playing teleprompter: a call turning
    /// the camera on mustn't take the script away.
    pub(crate) fn alert_mode(&mut self) { if !self.prompting() { self.set_mode(Mode::Quick) } }

    fn set_battery(&mut self, battery: Option<(u8, bool)>, tx: &mut Tx) -> bool {
        let (percent, charging) = battery.map_or((None, false), |(p, c)| (Some(p), c));
        if (percent, charging) == (self.percent, self.charging) { return false }
        let now = tx.clock();
        if charging && !self.charging && self.cfg.battery_alerts {
            self.alert_mode();
            self.show_alert(Alert::Charging, now + 1.5, &[]);
        }
        if percent != self.percent && percent.is_some_and(|p| [20, 15, 10, 5, 3].contains(&p)) && self.cfg.battery_alerts {
            self.alert_mode();
            self.show_alert(Alert::Battery, now + 3.0, &[]);
        }
        (self.percent, self.charging) = (percent, charging);
        self.schedule(tx);
        true
    }

    /// The first device connecting and the last one leaving show an alert, and so does a device
    /// whose battery runs low, in place of its "Connected". Devices that sleep count apart from the
    /// rest, so a mouse on the desk doesn't hide a headset's alerts, and one asleep is still here.
    pub fn set_bluetooth(&mut self, mut devices: Vec<crate::bluetooth::Device>, tx: &mut Tx) -> bool {
        // Only one seen awake can have gone to sleep: a mouse in a drawer stays paired too.
        devices.retain(|d| d.link != crate::bluetooth::Link::Asleep || self.bluetooth.iter().any(|b| b.address == d.address));
        // The devices before, as they are known now: while a mouse is being paired, Windows doesn't say yet that it is one.
        let before: Vec<_> = self.bluetooth.iter().map(|b| devices.iter().find(|d| d.address == b.address).unwrap_or(b).clone()).collect();
        let mut turned = false;
        // The steady ones last: when both change in one poll, the alert is theirs.
        for sleeps in [true, false] {
            let [was, is] = [&before, &devices].map(|list| list.iter().any(|d| d.sleeps() == sleeps));
            let missed = std::mem::replace(&mut self.bluetooth_missed[usize::from(sleeps)], !is);
            // A failed query reads as "nothing connected": one miss alone is not a disconnect.
            if was && !is && !missed { devices.extend(before.iter().filter(|d| d.sleeps() == sleeps).cloned()) }
            else if was != is { (turned, self.bluetooth_joined) = (true, is) }
        }
        let changed = devices != self.bluetooth;
        self.bluetooth = devices;
        // Off forgets what was shown, so a device low when the alerts come back on alerts then.
        if !self.cfg.battery_alerts { self.bluetooth_low = Default::default() }
        let low = if self.cfg.battery_alerts { self.bluetooth_low.next(&self.bluetooth) } else { None };
        let alert = if let Some((d, battery)) = low.and_then(|d| Some((d, d.battery?))) {
            self.bluetooth_low_device = (d.name.clone(), battery);
            Alert::BluetoothLow
        } else if turned { Alert::Bluetooth } else { return changed };
        self.alert_mode();
        self.show_alert(alert, tx.clock() + 3.0, &[Alert::Bluetooth, Alert::BluetoothLow]);
        self.schedule(tx);
        true
    }

    /// A VPN coming up, moving to another exit or dropping shows its alert for 3 s; while it is
    /// up its exit is a live activity. Off in Settings, neither shows.
    pub fn set_vpn(&mut self, exit: Option<crate::vpn::Exit>, tx: &mut Tx) -> bool {
        if exit == self.vpn { return false }
        self.vpn = exit;
        if !self.cfg.vpn_alerts { return false }
        self.alert_mode();
        let alert = if self.vpn.is_some() { Alert::Vpn } else { Alert::VpnOff };
        self.show_alert(alert, tx.clock() + 3.0, &[Alert::Vpn, Alert::VpnOff]);
        self.schedule(tx);
        true
    }

    /// A volume or brightness change shows its ring for 1.5 s, from the latest change. The first
    /// reading only sets the level. Large stays as it is: the ring shows only when compact.
    pub fn set_levels(&mut self, volume: Option<u8>, brightness: Option<u8>, tx: &mut Tx) -> bool {
        let mut moved = None;
        for (alert, new, old) in [(Alert::Volume, volume, &mut self.volume), (Alert::Brightness, brightness, &mut self.brightness)] {
            // A failed read keeps the last level, so the next change still shows.
            if new.is_none() || new == *old { continue }
            if old.is_some() && new.is_some() { moved = Some(alert) }
            *old = new;
        }
        let Some(alert) = moved else { return false };
        // A poll's commit lands at once otherwise: the Island would snap open with no ring entrance.
        tx.animated();
        if self.mode != Mode::Large { self.set_mode(Mode::Quick) }
        self.show_alert(alert, tx.clock() + 1.5, &[Alert::Volume, Alert::Brightness]);
        self.schedule(tx);
        true
    }

    fn set_fullscreen(&mut self, on: bool) -> bool { self.set_app_state(|s| &mut s.fullscreen, on) }

    pub fn set_hide_app(&mut self, on: bool) -> bool { self.set_app_state(|s| &mut s.hide_app, on) }

    /// Takes a reading of the focused app. Its rule applies to a resting Island; one held open
    /// stays until it rests.
    fn set_app_state(&mut self, state: fn(&mut Island) -> &mut bool, on: bool) -> bool {
        // Hovered or focused, the focused-window check may read Ripple itself; keep the last reading.
        // A hidden Island can inherit focus when the last app closes. It isn't being used,
        // so let the next reading clear the rule that hid it.
        if on == *state(self) || self.hovered || (self.focused && !self.put_away()) { return false }
        let before = self.rest();
        let resting = self.mode == before && !self.large_by_hand;
        *state(self) = on;
        // Only a rule that moves the rest moves the Island: a Large opened by hand stays so.
        // An alert up now shows out its time first; its end rests the Island.
        if resting && self.rest() != before { self.set_mode(if self.alert().is_some() { Mode::Quick } else { Mode::Still }) }
        true
    }

    /// A download whose file is there (`Progress::done`) stays a moment, full, with a tick.
    /// Quiet hours hold downloads back.
    pub fn set_download(&mut self, download: Option<crate::downloads::Progress>, tx: &mut Tx) -> bool {
        let download = download.filter(|_| !self.quiet());
        if download.is_none() && self.download_done.is_some() { return false }
        if let Some(d) = download.filter(|d| d.done) {
            // One the Island never showed running ends quietly too.
            if self.download.is_none() { return false }
            self.download = Some(d);
            let at = tx.clock() + DOWNLOAD_DONE;
            self.download_done = Some(at);
            tx.wake_at(at);
            return true
        }
        if download.is_some() { self.download_done = None }
        self.download != download && { self.download = download; true }
    }

    /// Quiet hours hold builds back too, but where they show: a build outlasting them appears.
    pub fn set_builds(&mut self, builds: Vec<crate::builds::Build>) -> bool {
        self.builds != builds && { self.builds = builds; true }
    }

    /// A match's alert shows from the moment a game reports it until it goes, even in quiet
    /// hours: the user queued for it. One the user answered stays hidden while it is still reported.
    pub fn set_game(&mut self, game: Option<crate::games::Match>) -> bool {
        if game.is_none() { self.answered = None }
        let game = game.filter(|g| self.answered.as_ref() != Some(g));
        if game == self.game { return false }
        let was = self.game.is_some();
        self.game = game;
        if self.game.is_some() && !was && self.mode != Mode::Large { self.set_mode(Mode::Quick) }
        else if self.game.is_none() && self.mode == Mode::Quick && !self.hovered && self.alert().is_none() { self.set_mode(Mode::Still) }
        true
    }

    /// The FPS counter's reading: None when no game is in front, or it stopped presenting.
    pub fn set_fps(&mut self, rate: Option<crate::fps::Rate>) -> bool {
        let rate = rate.filter(|_| self.cfg.fps_counter);
        rate != self.fps && { self.fps = rate; true }
    }

    /// The match alert's button: brings the game forward, or accepts League's match.
    fn answer_match(&mut self) {
        let Some(game) = self.game.take() else { return };
        self.answered = Some(game.clone());
        std::thread::spawn(move || crate::games::answer(&game));
        if !self.large_open() { self.set_mode(Mode::Still) }
    }

    /// Caps Lock's alert shows from the moment it goes on until it goes off; Large stays as it is.
    pub fn set_caps_lock(&mut self, on: bool) -> bool {
        if on == self.caps_lock { return false }
        self.caps_lock = on;
        // Turning it off leaves a hovered Island or another alert as it is.
        if on && self.mode != Mode::Large { self.set_mode(Mode::Quick) }
        else if !on && self.mode == Mode::Quick && !self.hovered && self.alert().is_none() { self.set_mode(Mode::Still) }
        true
    }

    /// Offline shows from the second offline poll in a row (one alone may be a network switching
    /// over) until a poll finds the internet, or can't tell.
    pub fn set_online(&mut self, online: Option<bool>) -> bool {
        let offline = online == Some(false);
        let seen = std::mem::replace(&mut self.offline_seen, offline);
        let now = offline && (seen || self.offline);
        now != self.offline && { self.offline = now; true }
    }

    /// Camera and microphone alerts take turns, three seconds each.
    pub fn set_capture(&mut self, camera: Option<bool>, microphone: Option<bool>, tx: &mut Tx) -> bool {
        let (camera, microphone) = (camera.unwrap_or(self.camera), microphone.unwrap_or(self.microphone));
        if (camera, microphone) == (self.camera, self.microphone) { return false }
        for (alert, in_use, was) in [(Alert::Camera, camera, self.camera), (Alert::Microphone, microphone, self.microphone)] {
            if in_use && !was { self.capture_queue.push(alert) }
        }
        (self.camera, self.microphone) = (camera, microphone);
        self.capture_queue.retain(|a| if *a == Alert::Camera { camera } else { microphone });
        self.next_capture(tx);
        true
    }

    fn capturing(&self) -> bool { self.timed.iter().any(|t| matches!(t.0, Alert::Camera | Alert::Microphone)) }

    fn next_capture(&mut self, tx: &mut Tx) {
        if self.capturing() || self.capture_queue.is_empty() { return }
        self.alert_mode();
        let alert = self.capture_queue.remove(0);
        self.show_alert(alert, tx.clock() + 3.0, &[]);
        self.schedule(tx);
    }

    /// Drops the lyrics and looks up the current track's, when the setting is on and the length known.
    fn fetch_lyrics(&mut self) {
        self.lyrics = None;
        let Some(t) = self.track.as_ref().filter(|t| self.cfg.lyrics && !t.name.trim().is_empty()) else { return };
        let (Some((_, length)), Some(me)) = (t.progress, self.me.clone()) else { return };
        let (name, artist) = (t.name.clone(), t.artist.clone());
        std::thread::spawn(move || {
            let Some(lines) = crate::net::lyrics(&artist, &name, length) else { return };
            // The track may have changed while the lyrics loaded.
            me.update(move |s, _| if s.track.as_ref().is_some_and(|t| t.name == name && t.artist == artist) { s.lyrics = Some(lines) });
        });
    }

    /// A polled track, unless it is the old state of a play/pause the player has not applied yet.
    fn poll_track(&mut self, track: Option<Track>, tx: &mut Tx) -> bool {
        if let (Some((want, until)), Some(old), Some(new)) = (self.expect_playing, &self.track, &track) {
            let same = old.name == new.name && old.artist == new.artist && old.source == new.source;
            if same && new.playing != want && tx.clock() < until { return false }
        }
        self.expect_playing = None;
        self.set_track(track, tx)
    }

    pub fn set_track(&mut self, track: Option<Track>, tx: &mut Tx) -> bool {
        if track == self.track {
            // The position stalled: hold the polled position rather than run on past it.
            if self.track_at.take().is_none() { return false }
            self.lyric_ms = track.as_ref().and_then(|t| t.progress).map_or(0, |(p, _)| p.saturating_mul(1000));
            return true;
        }
        // A poll that only played on a few seconds: the bar runs at playback speed until the next one.
        // Polls land at once (no input caused them), so this one asks for motion; seeks still jump.
        if let (Some(old), Some(new)) = (&self.track, &track)
            && let (Some((from, _)), Some((to, _))) = (old.progress, new.progress)
            && (1..=4).contains(&to.saturating_sub(from))
            && (Track { progress: new.progress, ..old.clone() }) == *new
        {
            tx.animated();
            tx.motion_curve(Curve::tween(2.0, Easing::LINEAR));
        }
        let was_paused = self.track.as_ref().is_some_and(|t| t.paused);
        let paused = track.as_ref().is_some_and(|t| t.paused);
        if paused && !was_paused {
            self.paused_until = Some(tx.clock() + 3.0);
            self.schedule(tx);
        } else if !paused {
            self.paused_until = None;
        }
        // A length that arrives after the title counts as a change: the lookup needs it.
        let song = |t: &Option<Track>| t.as_ref().map(|t| (t.name.clone(), t.artist.clone(), t.progress.is_some()));
        let new_song = song(&self.track) != song(&track);
        let art_url = |t: &Option<Track>| t.as_ref().and_then(|t| t.artwork_url.clone());
        let (old_art, new_art) = (art_url(&self.track), art_url(&track));
        self.meter.playing.store(track.as_ref().is_some_and(|t| t.playing), Ordering::Relaxed);
        self.track = track;
        self.track_at = Some(tx.clock());
        // Polls round down, so one up to 1.5 s behind the run-on position is the same moment; further back is a seek.
        let polled = self.track.as_ref().and_then(|t| t.progress).map_or(0, |(p, _)| p.saturating_mul(1000));
        self.lyric_ms = if !new_song && polled.saturating_add(1500) > self.lyric_ms { polled.max(self.lyric_ms) } else { polled };
        if new_song { self.fetch_lyrics() }
        if old_art != new_art {
            self.art = None;
            if let (Some(url), Some(me)) = (new_art, self.me.clone()) {
                std::thread::spawn(move || fetch_image(&me, url.clone(), true, move |s, image| {
                    // The track may have changed while the cover loaded.
                    if s.track.as_ref().and_then(|t| t.artwork_url.as_deref()) == Some(url.as_str()) { s.art = Some(image) }
                }));
            }
        }
        true
    }

    // --- Timers ---

    /// Runs `lyric_ms` on at playback speed and wakes for the next line; true when the line changed.
    fn run_lyrics(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(lines) = self.lyrics.as_deref().filter(|_| self.cfg.lyrics) else { return false };
        let Some((position, length)) = self.track.as_ref().filter(|t| t.playing).and_then(|t| t.progress) else { return false };
        // Up to 3 s past the poll: a late poll holds the line rather than running past the song.
        let ahead = self.track_at.map_or(0, |at| ((now - at).clamp(0.0, 3.0) * 1000.0) as u32);
        let ms = position.saturating_mul(1000).saturating_add(ahead).min(length.saturating_mul(1000)).max(self.lyric_ms);
        let changed = crate::net::lyric_at(lines, ms) != crate::net::lyric_at(lines, self.lyric_ms);
        self.lyric_ms = ms;
        if let Some(next) = lines.iter().map(|l| l.0).find(|t| *t > ms) { tx.wake_at(now + f64::from(next - ms) / 1000.0) }
        changed
    }

    /// Asks for a poll at the next deadline any timer holds.
    pub(crate) fn schedule(&self, tx: &mut Tx) {
        let deadlines = [self.paused_until, self.download_done, tabs::deadline(self), self.intro_at, self.close_at, self.reveal_at];
        if let Some(due) = deadlines.into_iter().flatten().chain(self.timed.iter().map(|t| t.1)).reduce(f64::min) { tx.wake_at(due) }
    }

    /// Runs before every frame: the clock, the timers, the tabs' own and the input region.
    pub fn poll(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.report(tx, |s, tx| s.poll_timers(now, tx))
    }

    fn poll_timers(&mut self, now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        if now >= self.next_second {
            let before = (self.time.clone(), self.date.clone());
            self.set_clock();
            changed |= before != (self.time.clone(), self.date.clone());
            self.next_second = now + 1.0;
            tx.wake_at(self.next_second);
            changed |= tabs::each_second(self, now);
            if self.reminder_actions.as_ref().is_some_and(|a| !a.current() || !self.cfg.mirror_notifications) {
                self.reminder_actions = None;
                self.keep_draft(crate::mirror::Unsent::Gone, tx);
                changed = true;
            }
            self.notifications();
            self.deliver(now);
            self.water_reminders(now);
            self.rain_alert(now);
            self.break_reminders(now);
            changed |= self.scheduled_profile();
            let theme = self.cfg.sun_theme(self.weather.sun, crate::date::now_secs()).filter(|t| *t != self.cfg.theme).map(str::to_string);
            if let Some(theme) = theme { self.save(|c| c.set_theme(&theme)) }
        }
        changed |= tabs::poll(self, now, tx);
        changed |= self.run_lyrics(now, tx);

        // Allow time to finish a focused draft, then a minute after focus leaves.
        if self.reply.focused && !self.reply.text.is_empty() && self.shown_actions().iter().any(|b| b.reply) {
            self.show_alert(Alert::Reminder, now + 60.0, &[]);
        }
        let due = |t: &mut Option<f64>| t.is_some_and(|d| now >= d) && { *t = None; true };
        let (ended, timed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.timed).into_iter().partition(|t| now >= t.1);
        self.timed = timed;
        let mut alert_ended = false;
        for (alert, _) in ended {
            changed = true;
            alert_ended |= match alert {
                // Leaves Large alone, as `set_levels` did.
                Alert::Volume | Alert::Brightness => self.mode != Mode::Large,
                Alert::Camera | Alert::Microphone => { self.next_capture(tx); !self.capturing() }
                Alert::Reminder => { self.keep_draft(crate::mirror::Unsent::Unreachable, tx); (self.reminder_link, self.reminder_code, self.reminder_actions) = (None, None, None); true }
                Alert::Screenshot => { self.screenshots.shown = None; true }
                _ => true,
            };
        }
        // An alert ending leaves a Large the user opened meanwhile, by hand or under the pointer.
        if alert_ended && !self.large_open() {
            self.set_mode(Mode::Still);
            changed = true;
        }
        if std::mem::take(&mut self.tab_changed) {
            let at = now + f64::from(self.cfg.tab_linger);
            self.linger_until = Some(at);
            // A tab change after the pointer left pushes the pending close out too.
            if self.close_at.is_some() { self.close_at = Some(at) }
        }
        if let Some(kind) = self.bubble_hovered && !self.bubbles().iter().any(|b| b.0 == kind) {
            self.bubble_hovered = None;
            self.set_over(2, false, tx);
        }
        // Likewise the edge strip goes when the Island rests (an alert ending, say) with the pointer on it.
        if self.over[3] && self.edge_strip().is_none() { self.set_over(3, false, tx) }
        let zones = self.safe_zones().len();
        for part in 4 + zones..self.over.len() { if self.over[part] { self.set_over(part, false, tx) } }
        changed |= self.leave(tx);
        // Armed from the state, not the hover's start, so an Island that tucks under a resting pointer still comes out.
        if self.hovered && self.tucked() {
            let at = *self.reveal_at.get_or_insert(now + REVEAL_DWELL);
            if now >= at { self.reveal_at = None; self.open_on_hover(0); changed = true }
        } else { self.reveal_at = None }
        changed |= due(&mut self.paused_until);
        if due(&mut self.download_done) { self.download = None; changed = true }
        if due(&mut self.intro_at) {
            system::open_external(&format!("https://github.com/{}/blob/main/instructions.md", crate::net::REPO));
            self.save(|c| c.new_user = false);
        }
        self.schedule(tx);

        let menu_open = self.open_select.is_some();
        if std::mem::replace(&mut self.menu_was_open, menu_open) != menu_open {
            // The menu closed. Rune reports the Island's hover again only once layout settles, so a
            // pointer last on the menu or the Island gets a moment to reach the Island (its hover
            // cancels the close); elsewhere, the next poll lets the Island rest.
            let near = std::mem::take(&mut self.near_menu);
            if !menu_open && !self.hovered {
                if near {
                    let at = tx.clock() + 3.0;
                    self.close_at = Some(at);
                    tx.wake_at(at);
                } else {
                    self.left = true;
                    tx.wake_at(tx.clock());
                }
            }
        }

        // A select's menu opens outside the Island: the whole window takes clicks while one is open.
        // The dock, the bubbles and the safe zone take clicks too.
        let shapes = if self.open_select.is_some() { vec![Rounded::square([0.0, 0.0, self.placement.canvas_w, CANVAS.1])] } else {
            let zones = self.safe_zones();
            if zones.is_empty() { self.parts() } else { zones }
        };
        let screen = self.screen();
        // The window's points are the Island's times its zoom.
        let k = self.placement.zoom;
        let (wx, wy) = self.placement.window;
        let shapes: Vec<Rounded> = shapes.into_iter().map(|s| s.scaled(k)).collect();
        self.passthrough.sync(&shapes, (wx * k, wy * k), &screen, tx);
        self.reserve_space();
        changed
    }

    // --- Starting up ---

    /// Runs once the window exists: the pollers start here, after the first frame.
    pub fn start(&mut self, waker: Waker) {
        if !rune::is_headless() { self.clipboard.watch(waker.clone()) }
        self.images = Some(ImageCache::new(waker));
        self.clipboard_decode();
        self.begin();
    }

    /// The pollers, once `me` is set: at `start` for a window; an overlay's handle only exists
    /// after its state does, so `main` calls this when it sets `me`.
    pub fn begin(&mut self) {
        if rune::is_headless() || self.weather_kick.is_some() { return }
        let Some(me) = self.me.clone() else { return };
        if self.cfg.new_user { self.intro_at = Some(3.0) }
        // Starting in Large: the tab showing loads now, as it would on opening.
        self.entered_tab();
        self.load_background();
        self.shelf_track();
        self.screenshots_track();
        // Their tabs stay hidden until found.
        if self.cfg.t3_devices.is_empty() && !self.cfg.t3_detected { self.t3_detect() }
        // Unless entering the tab just did: two renewals at once would spend one refresh token twice.
        if !tabs::shows(self, Tab::Limits) { self.limits_load() }
        if self.cfg.auto_launch { std::thread::spawn(|| system::set_auto_launch(true)); }
        me.hold_hotkeys(crate::hotkeys::Hotkey::wanted(&self.cfg));

        fn every(ms: u64, f: impl Fn() + Send + 'static) {
            std::thread::spawn(move || loop {
                f();
                std::thread::sleep(std::time::Duration::from_millis(ms));
            });
        }
        let (h, store) = (me.clone(), self.store.clone());
        every(2000, move || { let t = system::media(&store.get().player); h.update_if(move |s, tx| s.poll_track(t, tx)); });
        let h = me.clone();
        every(10000, move || { let b = crate::bluetooth::connected(); h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_bluetooth(b, tx))); });
        let h = me.clone();
        every(tabs::LIMITS_EVERY_MS, move || h.update_if(|s, _| { s.limits_sample(); false }));
        let h = me.clone();
        every(3000, move || { let c = system::camera_in_use(); h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_capture(Some(c), None, tx))); });
        let (h, store) = (me.clone(), self.store.clone());
        every(3000, move || {
            let sampled = std::time::Instant::now();
            let (m, recording) = system::microphone(store.get().call_controls);
            let call = recording.map(|recording| {
                let (call, input) = crate::calls::detect(&recording).unzip();
                let muted = input.flatten().map(|id| (id.to_owned(), crate::audio::mic_muted(id, None)));
                (call, muted)
            });
            h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_capture(None, Some(m), tx)
                | call.is_some_and(|(call, muted)| s.calls_set(call, muted, sampled))));
        });
        let h = me.clone();
        std::thread::spawn(move || system::watch_drags(|active| h.update(move |s, _| s.desktop_drag(active))));
        let h = me.clone();
        let store = self.store.clone();
        // No rule and no break reminders, no query: the default pays nothing.
        every(1000, move || { let f = { let c = store.get(); (c.fullscreen != FullscreenRule::NoChange || c.eye_breaks || c.hourly_breaks || c.quiet_fullscreen) && platform::fullscreen() }; h.update_if(move |s, _| s.set_fullscreen(f)); });
        let (fps, fps_changes) = crate::fps::Wake::new(self.cfg.fps_counter);
        self.fps_kick = Some(fps.clone());
        let focus = fps.clone();
        let (h, store) = (me.clone(), self.store.clone());
        let (kick, kicked) = std::sync::mpsc::channel();
        self.front_kick = Some(kick);
        // One foreground watcher for Hide for apps, Screen Time and FPS, asleep while all are off.
        std::thread::spawn(move || {
            use std::sync::mpsc::RecvTimeoutError::Disconnected;
            let mut presence = crate::presence::Watch::default();
            loop {
                let cfg = store.get();
                if !needs_front(&cfg) { if kicked.recv().is_err() { return } else { continue } }
                focus.changed();
                // FPS resolves its own presentation target: XWayland can work even when
                // this desktop cannot name the native Wayland app in front.
                let front = if cfg.screen_time || !cfg.hide_apps.is_empty() { platform::front() } else { Ok(None) };
                let on = matches!(&front, Ok(Some(f)) if cfg.hide_apps.iter().any(|a| a.owns(&f.names)));
                let reading = cfg.screen_time.then(|| crate::screentime::Reading::now(front.map(|f| f.map(|f| f.program)).and_then(|f| Ok((f, presence.read()?)))));
                h.update_if(move |s, tx| {
                    // A poll's commit lands at once otherwise: the Island would snap away and back.
                    // The list may have emptied since, and no later reading would undo this one.
                    let hid = s.set_hide_app(on && !s.cfg.hide_apps.is_empty()) && { tx.animated(); true };
                    reading.is_some_and(|r| s.screen_time_reading(r)) | hid
                });
                if kicked.recv_timeout(std::time::Duration::from_secs(1)) == Err(Disconnected) { return }
            }
        });
        let h = me.clone();
        every(250, move || { let on = system::caps_lock().unwrap_or(false); h.update_if(move |s, _| s.set_caps_lock(on)); });
        let h = me.clone();
        let meter = self.meter.clone();
        std::thread::spawn(move || meter.run(move |on| h.update_if(move |s, _| std::mem::replace(&mut s.metered, on) != on)));
        let h = me.clone();
        std::thread::spawn(move || system::watch_levels(|v, b| h.update_if(move |s, tx| s.set_levels(v, b, tx))));
        let h = me.clone();
        std::thread::spawn(move || crate::downloads::watch(|d| h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_download(d, tx)))));
        if let Some(dir) = self.store.dir() {
            let h = me.clone();
            every(500, move || { let b = crate::builds::read(&dir); h.update_if(move |s, tx| s.report(tx, |s, _| s.set_builds(b))); });
        }
        let h = me.clone();
        std::thread::spawn({
            let store = self.store.clone();
            move || crate::vpn::watch(move || { let c = store.get(); c.vpn_alerts.then_some(c.vpn_lookup) }, |e| h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_vpn(e, tx))))
        });
        let h = me.clone();
        std::thread::spawn({
            let store = self.store.clone();
            move || crate::mirror::watch(move || store.get().mirror_notifications, |n| h.update_if(move |s, _| { s.mirror(n); false }))
        });
        let h = me.clone();
        std::thread::spawn(move || crate::games::watch(|g| h.update_if(move |s, tx| s.report(tx, |s, _| s.set_game(g)))));
        let (h, quit) = (me.clone(), self.fps_quit.clone());
        let refused = me.clone();
        std::thread::spawn(move || crate::fps::watch(fps, fps_changes, quit,
            |r| h.update_if(move |s, tx| s.report(tx, |s, _| s.set_fps(r))),
            |why| refused.update(move |s, _| if let Some(settings) = &s.settings_app { settings.update(move |s, _| s.fps_refused = Some(why)) })));
        self.discord_watch();
        let h = me.clone();
        every(5000, move || { let o = system::online(); h.update_if(move |s, tx| s.report(tx, |s, _| s.set_online(o))); });
        let h = me.clone();
        every(5000, move || { let b = system::battery(); h.update_if(move |s, tx| s.report(tx, |s, tx| s.set_battery(b, tx))); });
        let h = me.clone();
        let (send, receive) = std::sync::mpsc::channel::<Option<std::time::Duration>>();
        self.hardware = Some(send);
        std::thread::spawn(move || {
            use std::sync::mpsc::RecvTimeoutError;
            let mut monitor: Option<system::Monitor> = None;
            let mut interval = None;
            // Readings stop: drop the baseline, and the figures with it, so reopening shows "—"
            // until a new reading rather than old ones.
            let stop = |monitor: &mut Option<system::Monitor>| {
                if monitor.take().is_some() { h.update_if(|s, _| { s.stats = None; false }) }
            };
            loop {
                // Sleep until opened. A close or a settings change interrupts even a five-second wait.
                if interval.is_none() {
                    let Ok(next) = receive.recv() else { break };
                    interval = next;
                }
                while let Ok(next) = receive.try_recv() { interval = next }
                let Some(period) = interval else { stop(&mut monitor); continue };
                let start = std::time::Instant::now();
                let wait = if h.is_visible() {
                    let monitor = monitor.get_or_insert_with(system::Monitor::new);
                    let stats = monitor.sample();
                    // The first reading follows the baseline, rather than waiting a full
                    // refresh period. Later readings keep the user's chosen cadence.
                    let wait = if stats.is_none() { monitor.ready_in() } else { period.saturating_sub(start.elapsed()) };
                    h.update_if(move |s, _| {
                        if stats.is_none() || !tabs::shows(s, Tab::System) || s.stats == stats { return false }
                        s.stats = stats;
                        true
                    });
                    wait
                } else { stop(&mut monitor); period };
                match receive.recv_timeout(wait) {
                    Ok(next) => { interval = next; if next.is_none() { stop(&mut monitor) } }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        // Once a day: it waits for a closed Large like any reminder.
        let (h, store) = (me.clone(), self.store.clone());
        std::thread::spawn(move || loop {
            let (cfg, t) = (store.get(), LocalTime::at(crate::date::now_ms()));
            let today = crate::date::days_from_civil(t.year, t.month, t.day);
            // A failed request tries again next hour.
            if cfg.update_check && cfg.update_day != today && let Some(tag) = crate::net::latest_release() {
                h.update(move |s, _| {
                    // Not while held, as the alert would go stale: next hour.
                    if s.holds_reminders() { return }
                    s.save(|c| c.update_day = today);
                    if crate::net::newer(&tag, env!("CARGO_PKG_VERSION")) { s.own_alert(format!("Ripple {tag} is out")) }
                });
            }
            std::thread::sleep(std::time::Duration::from_secs(3600));
        });

        let (kick, kicked) = std::sync::mpsc::channel();
        self.weather_kick = Some(kick);
        let store = self.store.clone();
        std::thread::spawn(move || loop {
            let cfg = store.get();
            // No location: clear the weather so no icon shows and no request is sent.
            let w = if cfg.location.is_empty() { Some(Weather::default()) } else { crate::net::weather(&cfg.location, cfg.weather_unit.id()) };
            // A failed refresh keeps the last weather, which is this city's: a new city starts with none.
            if let Some(w) = w { me.update_if(move |s, _| s.set_weather(&cfg.location, w)) }
            if kicked.recv_timeout(std::time::Duration::from_secs(600)) == Err(std::sync::mpsc::RecvTimeoutError::Disconnected) { break }
        });
    }

    pub fn set_window(&mut self, window: WindowHandle) {
        platform::hide_from_capture(&window, self.cfg.hide_from_capture);
        self.passthrough.set_window(window);
    }
}

/// Moves `last` to `mark`; true only when the hour changed since an earlier mark, so the first mark after launch just seeds it.
fn hour_turned(last: &mut Option<(i64, u32)>, mark: (i64, u32)) -> bool {
    last.replace(mark).is_some_and(|prev| prev != mark)
}

/// A water reminder is due at `(day, hour)`: within the set hours and short of the goal.
fn water_due(cfg: &Config, (day, hour): (i64, u32)) -> bool {
    (cfg.water_from..cfg.water_to).contains(&hour) && cfg.water(day) < cfg.water_goal
}

/// Rain starting at `at` is due an alert at `now` (Unix seconds): within the hour before, or up to
/// 15 minutes after when Large held it back, and not the rain already alerted. A forecast often
/// moves a rain by an hour or two: a start within 3 hours of the alerted one is the same rain.
fn rain_due(at: i64, now: i64, alerted: Option<i64>) -> bool {
    (-900..=3600).contains(&(at - now)) && alerted.is_none_or(|a| (at - a).abs() > 3 * 3600)
}

/// Each break's period in seconds: 20 minutes for the eyes, an hour to get up.
const BREAKS: [f64; 2] = [20.0 * 60.0, 3600.0];

/// Counts `elapsed` off the breaks that are on, unless `paused`; returns the one that fell due,
/// which starts its period again.
fn count_breaks(left: &mut [Option<f64>; 2], on: [bool; 2], elapsed: f64, paused: bool) -> Option<usize> {
    let mut due = None;
    for i in 0..2 {
        if !on[i] { left[i] = None; continue }
        let l = left[i].get_or_insert(BREAKS[i]);
        if paused { continue }
        // A gap of over a minute (sleep, a suspended app) was a break itself: start again.
        if elapsed > 60.0 { *l = BREAKS[i]; continue }
        *l -= elapsed;
        if *l <= 0.0 && due.is_none() { *l = BREAKS[i]; due = Some(i) }
    }
    due
}

/// Fetches an image (blocking) and hands it, loaded, to `put` on the UI thread.
/// `foreign` images come from other apps or hosts: raster only, since Rune bounds neither SVGZ
/// expansion nor the local files an SVG may reference.
pub fn fetch_image(me: &Host, url: String, foreign: bool, put: impl FnOnce(&mut Island, Image) + Send + 'static) {
    let Some(bytes) = crate::net::fetch_image(&url) else { return };
    if foreign && crate::net::is_vector(&bytes) { return }
    me.update(move |s, _| if let Some(image) = s.images.as_ref().map(|i| i.load(bytes)) { put(s, image) });
}

// --- Views ---

pub fn view(s: &Island, cx: &mut Cx<Island>) -> El {
    let cfg = &s.cfg;
    // A panel can appear via a tab, an Overview edit or a profile change. Notify the worker
    // only when the visible view asks for a different interval.
    if let Some(hardware) = &s.hardware {
        let interval = tabs::shows(s, Tab::System).then(|| std::time::Duration::from_secs_f32(cfg.hardware_refresh));
        if s.hardware_interval.replace(interval) != interval { let _ = hardware.send(interval); }
    }
    cx.zoom(s.placement.zoom);
    // Drawn as nothing rather than hidden: hiding gives back the space kept for the Island, and
    // every window would move while its picture is taken.
    if s.unseen() { return el() }
    let mut layer = Vec::new();
    let [left, top, w, h] = s.rect();
    let hidden = s.hidden();
    let tucked = s.tucked();
    let large = s.mode == Mode::Large;
    // The tucked lip keeps the Island's fill; its content stays out of sight.
    let (bg, fg) = if !hidden { (s.island_bg(), cfg.text()) } else if tucked { (s.island_bg(), Color::TRANSPARENT) } else { (Color::TRANSPARENT, Color::TRANSPARENT) };
    let radii = s.corner_radii();

    let mut island = glass(cfg, el().key("island").role("group").label("Ripple").hit(), bg)
        .absolute(left, top).size(w, h)
        .corners(radii).clip_corners(radii)
        .motion(cfg.spring(if tucked { TUCK } else if s.hiding() && s.mode == Mode::Quick { REVEAL } else if s.mode == Mode::Still { COLLAPSE } else { SPRING }))
        // Large is always under the pointer, so the hover lift only tells the compact Island apart.
        // Hover passes are frequent: no bounce.
        .scale(if s.hovered && !large { HOVER_SCALE } else { 1.0 })
        .scale_motion(Spring::new(0.25, 0.0))
        .on_hover_change(Island::hover)
        .on_drag(Island::drag)
        .on_wheel(Island::wheel);
    // A hidden Shelf takes no drops.
    let shelf = s.visible_tabs().contains(&Tab::Shelf);
    if shelf {
        island = island.on_drop_files(Island::drop_files).on_drop_hover(Island::drop_hover);
    }
    // iOS-style continuous corners when expanded; compact stays a true capsule.
    if large && !cfg.win95() { island = island.continuous_corners() }
    if !hidden {
        let (blur, alpha) = if s.hovered { (32.0, 0.25) } else { (24.0, 0.12) };
        island = island.box_shadow(Shadow { x: 0.0, y: 0.0, blur, spread: 0.0, color: Color::BLACK.alpha(alpha), inset: false });
    }
    if let Some(image) = s.background.as_ref().filter(|i| i.is_ready() && i.error().is_none() && !hidden) {
        island = island.child(el().key("background").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).pixels_fit(image.pixels(), SurfaceFit::Fill).a11y_hidden());
    }

    if large {
        let inset = s.notch_inset();
        // Tabs slide the way the swipe went; the old one leaves with this build's direction.
        // A short shift, not the full width: a swipe changes tab in one step and doesn't track the finger.
        let shift = |e: Edge| { let d = e.direction(); Effect { offset_fraction: Vec2::new(0.2 * d.x, 0.2 * d.y), opacity: 0.0, blur: 1.5, ..Effect::IDENTITY } };
        let edge = if s.tab_dir < 0 { Edge::Leading } else { Edge::Trailing };
        let push = Transition { insertion: shift(edge), removal: shift(edge.opposite()), ..Transition::push(edge) };
        island = island.child(
            el().key("tabs").pin(Some(LARGE_EDGE), Some(inset.max(LARGE_EDGE)), Some(LARGE_EDGE), Some(LARGE_EDGE))
                .transition(Transition::blur_replace())
                .child_exit(push)
                .child(
                    el().key(format!("tab-{}", s.tab as u8)).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .transition(push)
                        // A press on a disabled control or between controls would reach the Island and close Large.
                        .on_press(|_: &mut Island| {})
                        .child(tabs::view(s, &mut layer)),
                ),
        );
        // An open menu is modal, so the Island under it hears no hover: the menu (the layer's last
        // element, or the last two with a submenu open) and its scrim note where the pointer is
        // instead, for when the menu closes.
        if s.open_select.is_some() {
            let surfaces = if s.open_select == Some(tabs::SHELF_CONVERT) { 2 } else { 1 };
            let menus = layer.split_off(layer.len().saturating_sub(surfaces));
            layer = layer.into_iter().map(|e| e.on_pointer_move(|s: &mut Island, p| {
                let [x, y, w, h] = s.rect();
                s.near_menu = p.x >= x && p.x < x + w && p.y >= y && p.y < y + h;
            })).collect();
            layer.extend(menus.into_iter().map(|e| e.on_pointer_move(|s: &mut Island, _| s.near_menu = true)));
        }
    } else if s.mode == Mode::Quick || s.alert().is_some() || s.shows_track() || cfg.show_info_idle || s.live().is_some() {
        island = island.child(if s.shows_track() && s.alert().is_none() { now_playing(s, fg) } else { glance(s, fg) });
    }

    if !large && let Some(dot) = capture_dot(s) { island = island.child(dot) }
    if !large && !hidden && let Some(mark) = privacy_mark(s) { island = island.child(mark) }

    // The border draws over the content, as a CSS border does.
    island = island.child(border(s, radii, hidden));
    let mut canvas = el().key("canvas").w_full().h_full();
    // Behind everything, so the Island, its dock and bubbles still take their own presses.
    for (i, Rounded { rect: [x, y, w, h], .. }) in s.safe_zones().into_iter().enumerate() {
        canvas = canvas.child(el().key(format!("safe-zone-{i}")).hit().absolute(x, y).size(w, h).a11y_hidden()
            .on_press(Island::close)
            .on_hover_change(move |s: &mut Island, hovered, tx| s.set_over(4 + i, hovered, tx)));
    }
    // Windows lets the window take a held drag near the Island (platform::DROP_NEAR); this catches it there, behind the Island.
    if shelf && cfg!(windows) {
        let near = platform::DROP_NEAR;
        canvas = canvas.child(el().key("drop-near").absolute(left - near, top - near).size(w + 2.0 * near, h + 2.0 * near)
            .on_drop_files(Island::drop_files).on_drop_hover(Island::drop_hover));
    }
    if let Some([x, y, w, h]) = s.edge_strip() {
        canvas = canvas.child(el().key("edge-strip").hit().absolute(x, y).size(w, h).a11y_hidden()
            .on_hover_change(|s: &mut Island, hovered, tx| s.set_over(3, hovered, tx)));
    }
    let mut canvas = canvas.child(island);
    // A select's menu opens outside the Island: the whole overlay takes clicks while one is open.
    if s.open_select.is_some() { canvas = canvas.hit() }
    if let Some(rect) = s.dock_rect() { canvas = canvas.child(dock(s, rect)) }
    for (kind, rect) in s.bubbles() { canvas = canvas.child(bubble(s, kind, rect)) }
    rune_kit::root(canvas, layer)
}

/// The Large Island's tabs as a row of icons in a pill of their own.
fn dock(s: &Island, [x, y, w, h]: [f32; 4]) -> El {
    let cfg = &s.cfg;
    let (bg, fg) = (s.island_bg(), cfg.text());
    let (height, gap, button, space) = DOCK;
    let round = |r: f32| cfg.radius(r);
    let mut pill = glass(cfg, row().key("dock").role("group").label("Tabs").on_key(Island::dock_key), bg)
        .w_full().h(height).px(space).gap(space).center_y().radius(round(height / 2.0))
        .border(1.0, fg.alpha(0.12 * fg.a))
        .box_shadow(Shadow { x: 0.0, y: 0.0, blur: 24.0, spread: 0.0, color: Color::BLACK.alpha(0.2), inset: false });
    for tab in s.visible_tabs() {
        let on = tab == s.tab;
        pill = pill.child(
            el().key(format!("dock-{}", tab as u8)).role("button").label(tab.name()).checked(on).focusable(true)
                .size(button, button).center().radius(round(button / 2.0))
                .fill(if on { fg.alpha(0.18 * fg.a) } else { Color::TRANSPARENT })
                .hover(fg.alpha(0.1 * fg.a)).press(fg.alpha(0.2 * fg.a)).press_scale(0.97)
                .child(icon(tabs::icon_of(tab), 17.0).color(if on { fg } else { fg.alpha(0.55 * fg.a) }).a11y_hidden())
                .on_press(move |s: &mut Island| s.open_tab(tab)),
        );
    }
    // The gap to the Island is part of the dock, so crossing it keeps the Island open.
    // It grows out of the Island's edge, not its own centre.
    let enter = Transition::blur_replace();
    let edge = Effect { anchor: Vec2::new(0.5, if s.placement.top { 0.0 } else { 1.0 }), ..enter.insertion };
    let zone = el().key("dock-zone").hit().absolute(x, y).size(w, h).motion(s.cfg.spring(SPRING))
        .transition(Transition { insertion: edge, removal: Effect { opacity: 0.0, ..edge }, ..enter })
        .on_hover_change(Island::hover_dock);
    if s.placement.top { zone.pt(gap) } else { zone.pb(gap) }.child(pill)
}

/// A live activity in a circle beside the compact Island, styled like it. A press opens Large.
fn bubble(s: &Island, kind: Bubble, [x, y, w, h]: [f32; 4]) -> El {
    let cfg = &s.cfg;
    let fg = cfg.text();
    let (key, content) = match kind {
        Bubble::Phone => ("bubble-phone".into(), tabs::phone_live(s).map_or_else(el, |l| l.bubble(h))),
        Bubble::Pomodoro => ("bubble-pomodoro".to_string(), tabs::pomodoro_bubble(&s.pomodoro, !cfg.presenting, h * 0.6)),
        Bubble::Download => ("bubble-download".into(), s.download.map_or_else(el, |d| download_ring(s, d, h * 0.6))),
        Bubble::Build(key) => (format!("bubble-build-{key}"), s.build_live(key).map_or_else(el, |l| l.bubble(h))),
        Bubble::Call => ("bubble-call".into(), tabs::call_live(s).map_or_else(el, |l| l.bubble(h))),
        Bubble::Agents => ("bubble-agents".into(), tabs::agents_live(s).map_or_else(el, |l| l.bubble(h))),
        Bubble::Offline => ("bubble-offline".into(), icon(&icons::WIFI_OFF, h * 0.45).color(accent::red())),
        Bubble::Plugin(i) => (format!("bubble-plugin-{i}"), tabs::plugin_live(s, i).map_or_else(el, |l| l.bubble(h))),
        Bubble::Vpn => ("bubble-vpn".into(), s.shown_vpn().map_or_else(el, |exit| vpn_bubble(cfg, &exit, h))),
        Bubble::Fps => ("bubble-fps".into(), s.fps.map_or_else(el, |r| text(r.fps.to_string()).font(cfg.font(h * 0.36, 700.0).features("'tnum' 1")).color(fg).a11y_hidden())),
        Bubble::CapsLock => ("bubble-caps-lock".into(), el().role("img").label("Caps Lock").child(icon(Alert::CapsLock.icon(), h * 0.45).color(fg).a11y_hidden())),
    };
    let enter = Transition::blur_replace();
    let bubble = el().key(key).role("button").label(match kind {
        Bubble::Phone => "Phone transfer open: open the Shelf".into(),
        Bubble::Pomodoro => "Pomodoro: open its tab".to_string(),
        Bubble::Download => "Downloading: open Ripple".into(),
        Bubble::Build(key) => s.build_live(key).map_or_else(|| "Build".into(), |l| format!("{}: open Ripple", l.spoken)),
        Bubble::Call => tabs::call_live(s).map_or_else(|| "Call".into(), |l| format!("{}: open its tab", l.spoken)),
        Bubble::Agents => "Coding agents: open their tab".into(),
        Bubble::Offline => "Offline: open Controls".into(),
        Bubble::Plugin(i) => format!("{}: open its plugin", s.plugins.list.get(i).map_or("Plugin", |p| p.name.as_str())),
        Bubble::Vpn => format!("{}: open Ripple", s.shown_vpn().map_or_else(|| "VPN".into(), |e| vpn_spoken(&e))),
        Bubble::Fps => s.fps.map_or_else(|| "Frame rate".into(), |r| format!("{}: open Ripple", r.spoken())),
        Bubble::CapsLock => "Caps Lock is on: open Ripple".into(),
    });
    glass(cfg, bubble, cfg.bg()).hit().absolute(x, y).size(w, h).center().radius(cfg.radius(h / 2.0))
        .border(1.0, fg.alpha(0.12 * fg.a))
        .box_shadow(Shadow { x: 0.0, y: 0.0, blur: 24.0, spread: 0.0, color: Color::BLACK.alpha(0.12), inset: false })
        .motion(cfg.spring(SPRING)).transition(Transition { removal: Effect { opacity: 0.0, ..enter.insertion }, ..enter })
        .hover(fg.alpha(0.1 * fg.a)).press_scale(0.95)
        .on_hover_change(move |s: &mut Island, hovered, tx| {
            s.bubble_hovered = hovered.then_some(kind);
            s.set_over(2, hovered, tx)
        })
        .on_press(move |s: &mut Island, tx: &mut Tx| s.open_bubble(kind, tx))
        .child(content)
}

/// Whether this system has Apple's Liquid Glass (macOS 26's `NSGlassEffectView`), which the
/// Glass setting needs. Elsewhere there is only blur, which is not Liquid Glass, so the setting
/// stays hidden and off.
pub fn liquid_glass() -> bool {
    #[cfg(target_os = "macos")]
    { crate::mac::liquid_glass() }
    #[cfg(not(target_os = "macos"))]
    { false }
}

/// `e` filled with `fill`, with Liquid Glass behind it when Glass is on. AppKit's glass replaces
/// the fill, which still draws wherever the glass can't (an opaque window, say). A clear fill (the
/// hidden Island) stays clear: glass would show where nothing should.
fn glass(cfg: &Config, e: El, fill: Color) -> El {
    let e = e.fill(fill);
    if cfg.glass && fill.a > 0.0 && liquid_glass() { e.system_material(SystemMaterial::Glass) } else { e }
}

fn border(s: &Island, radii: [f32; 4], hidden: bool) -> El {
    let cfg = &s.cfg;
    let ring = el().key("border").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).corners(radii).inert().a11y_hidden();
    if cfg.win95() {
        // A raised Windows 95 edge: light from the top left, shade to the bottom right.
        let grey = rune::color::hex("#808080").unwrap_or(Color::BLACK);
        return ring.border_sides([2.0, 0.0, 0.0, 2.0], Color::WHITE)
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).border_sides([0.0, 2.0, 2.0, 0.0], grey));
    }
    if !cfg.island_border { return ring }
    let state = if s.camera { Some(Alert::Camera) }
        else if s.microphone { Some(Alert::Microphone) }
        else if s.charging || s.alert() == Some(Alert::Charging) { Some(Alert::Charging) }
        else if s.low_battery() || s.alert() == Some(Alert::Battery) { Some(Alert::Battery) }
        else { s.alert().filter(|a| matches!(a, Alert::Bluetooth | Alert::BluetoothLow)) };
    let color = match state.and_then(Alert::color) {
        Some(color) => color,
        None if s.hiding() || hidden => return ring,
        None => cfg.text().alpha(0.3 * cfg.text().a),
    };
    ring.border(1.0, color)
}

/// The compact view between tracks: the time on the left, battery or weather on the right;
/// an alert takes both sides while it shows.
fn glance(s: &Island, fg: Color) -> El {
    let cfg = &s.cfg;
    let alert = s.alert();
    let style = s.cfg.font(16.0, 600.0).lh(16.0);
    let pad = if cfg.notch_mode { 12.0 } else { 16.0 };
    if let Some((level, percent)) = match alert {
        Some(Alert::Volume) => Some((Alert::Volume, s.volume)),
        Some(Alert::Brightness) => Some((Alert::Brightness, s.brightness)),
        _ => None,
    } {
        let percent = percent.unwrap_or(0);
        let glyph = if level == Alert::Volume && percent == 0 { &icons::VOLUME_X } else { level.icon() };
        let label = format!("{} {percent}%", if level == Alert::Volume { "Volume" } else { "Brightness" });
        let ring = el().key("ring").role("img").label(label).child(tabs::ring(24.0, f32::from(percent), fg, icon(glyph, 12.0).color(fg)));
        return row().key(level.key()).w_full().h_full().px(pad - 4.0).center_y().justify_end()
            .transition(Transition::blur_replace()).child(ring);
    }
    let color = alert.and_then(Alert::color).unwrap_or(fg);
    let left = match alert {
        // The screenshot itself, when it could be read.
        Some(Alert::Screenshot) if !cfg.presenting && let Some((_, Some(thumb))) = &s.screenshots.shown => el().key("thumb").a11y_hidden().size(30.0, 20.0)
            .radius(cfg.radius(4.0)).clip_rounded(cfg.radius(4.0)).pixels_fit(thumb, SurfaceFit::Fill),
        Some(alert) => icon(alert.icon(), 20.0).color(color),
        None => text(&s.time).key("time").font(style.features("'tnum' 1")).color(color),
    };
    let battery_color = if alert.is_none() && s.low_battery() { accent::low() } else { color };
    let percent = || text(s.percent_label()).key("percent").font(style.features("'tnum' 1")).color(battery_color);
    let battery = || if s.charging {
        row().key("battery").gap(2.0).center_y().child(icon(&icons::ZAP, 14.0).color(color)).child(percent())
    } else { percent() };
    let right = match alert {
        // A code goes before a meeting batched with it: it expires in minutes.
        Some(alert) if let Some(code) = s.reminder_code.as_deref().filter(|_| s.copyable()) => row().key("label").gap(8.0).center_y()
            .child(text(s.alert_label(alert)).font(style).color(color))
            .child(if cfg.presenting { alert_button(cfg, "copy-code", "Copy code".into(), "Copy") } else { alert_button(cfg, "copy-code", format!("Copy code {code}"), code) }.on_press(Island::copy_code)),
        Some(alert) if s.joinable() => row().key("label").gap(8.0).center_y()
            .child(text(s.alert_label(alert)).font(style).color(color))
            // The button shows the host: a shared event's link is someone else's, so the user sees where it goes.
            .child({
                let host = if cfg.presenting { "meeting" } else { crate::ics::link_host(s.reminder_link.as_deref().unwrap_or("")) };
                alert_button(cfg, "join", format!("Join {host}"), if cfg.presenting { "Join" } else { host }).on_press(Island::join)
            }),
        Some(alert) if !s.shown_actions().is_empty() => s.shown_actions().iter().enumerate().fold(
            row().key("label").gap(8.0).center_y().child(text(s.alert_label(alert)).font(style).color(color)),
            |r, (i, b)| {
                let r = if b.reply {
                    let input = rune::text_input(&s.reply, cfg.font(14.0, 400.0).lh(18.0)).key("notification-reply")
                        .single_line().label("Reply").w(148.0).color(fg).placeholder("Reply…", fg.alpha(0.6))
                        .on_edit(|s: &mut Island| &mut s.reply)
                        .on_submit(move |s: &mut Island, tx| s.act(i, tx));
                    r.child(el().w(168.0).h(26.0).radius(cfg.radius(13.0)).fill(fg.alpha(0.12)).center().child(input))
                } else { r };
                let send = sized_alert_button(cfg, ["action-0", "action-1"][i], b.label.clone(), &b.label, ACTION_MAX_W);
                r.child(send.on_press(move |s: &mut Island, tx: &mut Tx| s.act(i, tx)))
            }),
        Some(Alert::Match) if let Some(game) = &s.game => row().key("label").gap(8.0).center_y()
            .child(text(s.alert_label(Alert::Match)).font(style).color(color))
            .child(alert_button(cfg, "answer", format!("{} {}", game.action(), game.game), game.action()).on_press(Island::answer_match)),
        Some(Alert::Screenshot) => row().key("label").gap(8.0).center_y()
            .child(text(s.alert_label(Alert::Screenshot)).font(style).color(color))
            .child(alert_button(cfg, "open-screenshot", "Open screenshot".into(), "Open").press_on_return().on_press(Island::open_screenshot_alert)),
        Some(alert) => text(s.alert_label(alert)).key("label").font(style).color(color),
        // The first live activity takes the right side; the rest take bubbles.
        None if let Some(kind) = s.activities().first().filter(|k| **k != Bubble::CapsLock) => match kind {
            Bubble::Phone => tabs::phone_live(s).map_or_else(el, |l| l.view(style.features("'tnum' 1"))),
            Bubble::Pomodoro => tabs::pomodoro_live(&s.pomodoro, !cfg.presenting, style),
            Bubble::Download => s.download.map_or_else(el, |d| row().key("download").gap(6.0).center_y()
                .child(download_ring(s, d, 18.0))
                .child(text(d.label()).font(style.features("'tnum' 1")).color(download_color(s)).a11y_hidden())),
            Bubble::Build(key) => s.build_live(*key).map_or_else(el, |l| l.view(style.features("'tnum' 1"))),
            Bubble::Call => tabs::call_live(s).map_or_else(el, |l| l.view(style.features("'tnum' 1"))),
            Bubble::Agents => tabs::agents_live(s).map_or_else(el, |l| l.view(style)),
            Bubble::Offline => row().key("offline").gap(6.0).center_y()
                .child(icon(&icons::WIFI_OFF, 16.0).color(accent::red()))
                .child(text("Offline").font(style).color(accent::red())),
            Bubble::Plugin(i) => tabs::plugin_live(s, *i).map_or_else(el, |l| l.view(style)),
            Bubble::Vpn => s.shown_vpn().map_or_else(el, |exit| row().key("vpn").role("img").label(vpn_spoken(&exit)).gap(6.0).center_y()
                .child(icon(&icons::SHIELD, 14.0).color(accent::green()).a11y_hidden())
                .child(text(exit.label()).font(style.features("'tnum' 1")).color(fg).a11y_hidden())),
            Bubble::Fps => s.fps.map_or_else(el, |r| row().key("fps").role("img").label(r.spoken()).gap(6.0).center_y()
                .child(icon(&icons::GAUGE, 14.0).color(fg).a11y_hidden())
                .child(text(r.label()).font(style.features("'tnum' 1")).color(fg).a11y_hidden())),
            Bubble::CapsLock => el(),
        },
        None if cfg.standby && s.percent.is_some() => battery(),
        None => match s.weather.temp {
            Some(temp) => row().key("weather").gap(2.0).center_y()
                .child(icon(icons::weather(s.weather.code), 14.0).color(color))
                .child(text(format!("{temp}º")).font(style).color(color)),
            None => battery(),
        },
    };
    let row = row().key(alert.map_or("glance", Alert::key)).w_full().h_full().px(pad).center_y()
        .transition(Transition::blur_replace());
    // Mini notch centers the time when there is nothing to show beside it.
    if cfg.notch_mode && cfg.notch_mini && alert.is_none() && s.weather.temp.is_none() && s.percent.is_none() && s.live().is_none() {
        return row.justify_center().child(left);
    }
    row.justify_between().child(left).child(right)
}

/// A VPN read aloud, with its exit's country name, not its code, and IP.
fn vpn_spoken(exit: &crate::vpn::Exit) -> String {
    ["VPN", exit.country.as_str(), exit.ip.as_str()].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
}

/// A VPN's bubble: its exit's country code, or the shield while the lookup found none.
fn vpn_bubble(cfg: &Config, exit: &crate::vpn::Exit, h: f32) -> El {
    if exit.code.is_empty() { return icon(&icons::SHIELD, h * 0.45).color(accent::green()).a11y_hidden() }
    text(&exit.code).font(cfg.font(h * 0.34, 700.0)).color(accent::green()).a11y_hidden()
}

/// A green button at the alert's right end, labelled for screen readers with what it acts on.
fn alert_button(cfg: &Config, key: &'static str, label: String, shown: &str) -> El {
    sized_alert_button(cfg, key, label, shown, 130.0)
}

/// The widest a notification's button grows before its label is cut short, so two fit.
const ACTION_MAX_W: f32 = 80.0;

fn sized_alert_button(cfg: &Config, key: &'static str, label: String, shown: &str, max_w: f32) -> El {
    el().key(key).role("button").label(label).focusable(true).h(26.0).px(12.0).center()
        .radius(cfg.radius(13.0)).fill(accent::green()).hover(accent::green().alpha(0.8)).press_scale(0.96)
        .child(text(shown).font(cfg.font(12.0, 700.0)).color(Color::BLACK).max_w(max_w).truncate().a11y_hidden())
}

/// Blue while downloading; once done, the text colour (white on the default Island, readable on a light theme).
fn download_color(s: &Island) -> Color { if s.download_done.is_some() { s.cfg.text() } else { accent::blue() } }

/// A download's ring, filled to its share done, around a download arrow; a tick once it finishes.
fn download_ring(s: &Island, d: crate::downloads::Progress, size: f32) -> El {
    let (glyph, label) = if s.download_done.is_some() { (&icons::CHECK, "Download finished".to_string()) } else { (&icons::DOWNLOAD, format!("Downloading, {}", d.label())) };
    let color = download_color(s);
    el().role("img").label(label)
        // Keyed by state, so the arrow crossfades into the tick; pinned, so the two overlap while it does.
        .child(tabs::ring(size, d.percent(), color, el().key(if s.download_done.is_some() { "done" } else { "arrow" }).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).center()
            .transition(Transition::blur_replace()).child(icon(glyph, size * 0.55).color(color))))
}

/// Privacy icons at the compact Island's right end while the camera or microphone is in use,
/// once their alert has had its turn; both stack when both are on. Like the border, they show even when the Island hides.
fn capture_dot(s: &Island) -> Option<El> {
    let label = match (s.camera, s.microphone) {
        (true, true) => "Camera and microphone in use",
        (true, false) => "Camera in use",
        (false, true) => "Microphone in use",
        (false, false) => return None,
    };
    if matches!(s.alert(), Some(Alert::Camera | Alert::Microphone)) { return None }
    const SIZE: f32 = 9.0;
    const GAP: f32 = 2.0;
    let mut stack = col().key("capture-dot").role("img").label(label).inert().gap(GAP);
    for (alert, on) in [(Alert::Camera, s.camera), (Alert::Microphone, s.microphone)] {
        if let (true, Some(color)) = (on, alert.color()) { stack = stack.child(icon(alert.icon(), SIZE).color(color).a11y_hidden()) }
    }
    let h = if s.camera && s.microphone { 2.0 * SIZE + GAP } else { SIZE };
    Some(stack.pin(None, Some((s.size().1 - h) / 2.0), Some(4.0), None).transition(Transition::opacity()))
}

/// A crossed-out eye at the compact Island's left end while presenting, so the user sees that
/// private content is hidden. The track's cover and the mode's own alert already show it.
fn privacy_mark(s: &Island) -> Option<El> {
    let shown = s.shows_track() && s.alert().is_none() || matches!(s.alert(), Some(Alert::Privacy));
    if !s.cfg.presenting || shown { return None }
    const SIZE: f32 = 9.0;
    Some(el().key("privacy-mark").role("img").label("Private content is hidden").inert()
        // Clear of the time, which sits closer to the end in Notch Mode.
        .pin(Some(if s.cfg.notch_mode { 2.0 } else { 4.0 }), Some((s.size().1 - SIZE) / 2.0), None, None)
        .child(icon(crate::privacy::glyph(true), SIZE).color(accent::orange()).a11y_hidden()))
}

/// A clipped line; one wider than the `width` the caller gives it scrolls sideways as one
/// endless line: two copies, sliding left by one copy's width every `period` seconds.
/// It stops at its start under the pointer (WCAG 2.2.2).
pub fn marquee(s: &Island, key: &str, line: El, text_width: f32, width: f32, period: f64) -> El {
    let owned = key.to_string();
    // Always listening, so a leave still lands after the line turns short.
    let clip = el().key(key).clip_soft(0.0).on_hover_change(move |s: &mut Island, hovered, _| {
        if hovered { s.marquee_hovered = Some(owned.clone()) }
        else if s.marquee_hovered.as_deref() == Some(owned.as_str()) { s.marquee_hovered = None }
    });
    if text_width <= width { return clip.child(line) }
    if s.marquee_hovered.as_deref() == Some(key) { return clip.clip_fade(0.0, 0.0, 0.0, 15.0).child(line) }
    let strip = row().key("strip").absolute(0.0, 0.0)
        .child(el().pr(30.0).child(line.clone()))
        .child(el().pr(30.0).child(line.a11y_hidden()))
        .looping(LoopSpec::slide(period, [0.0, 0.0], [-0.5, 0.0]).easing(Easing::LINEAR));
    clip.clip_fade(0.0, 0.0, 15.0, 15.0).child(strip)
}

/// The compact now-playing line around its title: padding 2 × 9, cover 24, gaps 2 × 6, button 25.
const PLAYING_CHROME: f32 = 79.0;

/// The compact view while music plays: cover, a title that scrolls when it doesn't fit, and
/// a visualizer that turns into play/pause under the pointer.
fn now_playing(s: &Island, fg: Color) -> El {
    let Some(track) = s.shown_track() else { return el() };
    let (name, artist) = s.now_playing_text();
    let title = row().key("title")
        .child(text(&name).font(s.cfg.font(13.0, 600.0)).color(fg).single_line())
        .child(text(&artist).font(s.cfg.font(13.0, 400.0)).color(fg.alpha(0.7 * fg.a)).single_line());
    let width = estimate_width(&name, 13.0) + estimate_width(&artist, 13.0);
    let marquee = marquee(s, "marquee", title, width, s.size().0 - PLAYING_CHROME, 12.0).grow(1.0).min_w(0.0).h(18.0);

    let line = row().key(format!("playing-{}-{}", track.name, track.artist)).w_full().h_full().px(9.0).gap(6.0).center_y()
        .transition(Transition::blur_replace())
        .opacity(if !track.playing { 0.5 } else if s.hiding() { 0.6 } else { 1.0 })
        .child(cover(s, 24.0, 4.0, 14.0, 1.05))
        .child(marquee);
    let line = line.child(if s.hovered {
        el().key("play-pause").role("button").label(if track.playing { "Pause" } else { "Play" })
            .size(25.0, 24.0).center().transition(Transition::opacity())
            .child(icon(if track.playing { &icons::PAUSE } else { &icons::PLAY }, 15.0).color(Color::WHITE))
            .on_press(|s: &mut Island| control(s, MediaCommand::PlayPause))
    } else {
        visualizer(track.playing, s.metered.then_some(&s.meter), accent::pink())
    });
    let wrap = el().key("now-playing").w_full().h_full().child(line);
    let Some((position, length)) = track.progress else { return wrap };
    // A hairline along the bottom, inset past the capsule's curve; it glides between the 2 s polls.
    // Keyed by track, so a new track starts its own bar instead of sweeping back.
    let inset = s.size().1 / 2.0;
    wrap.child(
        el().key(format!("progress-{}-{}", track.name, track.artist)).inert().a11y_hidden()
            .pin(Some(inset), None, Some(inset), Some(3.0)).h(2.0).radius(1.0).fill(fg.alpha(0.15 * fg.a))
            .child(el().key("progress-done").h_full().w_frac(position as f32 / length as f32).radius(1.0).fill(fg.alpha(0.7 * fg.a))),
    )
}

/// A visualizer bar's pill height in points.
const PILL: f32 = 14.0;

/// The visualizer's bars, set off the UI thread from the audio output's level: no rebuild per reading.
#[derive(Clone)]
pub struct Meter {
    /// Each bar's pill offset: how far it sits below full, in points.
    bars: [Live<[f32; 2]>; 4],
    /// Music is playing, so the output is worth reading.
    playing: Arc<AtomicBool>,
}

impl Default for Meter {
    fn default() -> Self {
        let shown = [0.6, 0.9, 0.7, 0.5];
        Meter { bars: shown.map(|l| Live::new([0.0, PILL * (1.0 - l)])), playing: Arc::default() }
    }
}

impl Meter {
    /// Reads the output while music plays and moves the bars, calling `metered(true)` when readings
    /// start and `metered(false)` when they stop, so the bars never freeze on a stale level.
    /// Blocks for good; run it on its own thread.
    fn run(self, metered: impl Fn(bool)) {
        // Bar i shows the level from DELAY[i] readings ago (about 33 ms apart), so a beat ripples
        // out from the middle instead of moving all four bars as one.
        const DELAY: [usize; 4] = [2, 0, 1, 3];
        let (mut recent, mut reading) = ([0f32; 4], false);
        system::watch_output_level(|| self.playing.load(Ordering::Relaxed), |peak| {
            if let Some(peak) = peak {
                recent.rotate_right(1);
                recent[0] = bar_level(peak, recent[1]);
                for (bar, delay) in self.bars.iter().zip(DELAY) { bar.set([0.0, PILL * (1.0 - recent[delay])]); }
            }
            if peak.is_some() != reading { reading = peak.is_some(); metered(reading) }
        });
    }
}

/// A bar's share of its height (0.15 to 1) for a peak sample (0 to 1), given the last share:
/// loudness in decibels (-48 to 0), jumping up at once and falling at most 0.08 per reading.
fn bar_level(peak: f32, last: f32) -> f32 {
    let loud = ((20.0 * peak.max(1e-6).log10() + 48.0) / 48.0).clamp(0.0, 1.0);
    (0.15 + 0.85 * loud).max(last - 0.08)
}

/// Four bars that jump up and fall back while music plays, and rest low while it is paused. They
/// follow the output's level once it has been read (`meter`), else a canned motion.
pub fn visualizer(playing: bool, meter: Option<&Meter>, fg: Color) -> El {
    // (period, share hidden while paused) per bar; uneven periods keep the canned bars out of step.
    const BARS: [(f64, f32); 4] = [(0.62, 0.55), (0.81, 0.3), (0.53, 0.45), (0.94, 0.6)];
    let mut bars = row().key("visualizer").a11y_hidden().size(25.0, 24.0).gap(2.0).center()
        .transition(Transition::opacity());
    for (i, (period, rest)) in BARS.into_iter().enumerate() {
        let pill = el().key("pill").size(3.0, PILL).radius(1.5).fill(fg);
        let pill = match meter {
            _ if !playing => pill.absolute(0.0, PILL * rest),
            // A new key drops the looping animation when the first audio reading arrives.
            // Otherwise its offset keeps overriding the meter, even during silence.
            Some(m) => pill.key("metered-pill").live_offset(m.bars[i].smooth(Spring::new(0.08, 0.0))),
            // Each period the bar snaps full and falls 70% down its clip, the way a level meter decays.
            None => pill.looping(LoopSpec::slide(period, [0.0, 0.0], [0.0, 0.7]).easing(Easing::EASE_OUT)),
        };
        bars = bars.child(el().key(format!("bar-{i}")).size(3.0, PILL).clip_soft(0.0).child(pill));
    }
    bars
}

/// The track's cover, or a note when it has none, or a crossed-out eye while presenting. A press opens the player.
pub fn cover(s: &Island, size: f32, radius: f32, glyph: f32, hover_scale: f32) -> El {
    let source = s.track.as_ref().map(|t| t.source.clone()).unwrap_or_default();
    let open = move |_: &mut Island| {
        let source = source.clone();
        std::thread::spawn(move || system::open_music_player(&source));
    };
    match s.art.as_ref().filter(|i| !s.cfg.presenting && i.is_ready() && i.error().is_none()) {
        Some(image) => el().key("cover").role("button").label("Open player").focusable(true)
            .size(size, size).radius(radius).pixels_fit(image.pixels(), SurfaceFit::Fill)
            .scale(if s.art_hovered { hover_scale } else { 1.0 })
            .shadow(if s.art_hovered { 8.0 } else { 3.0 }, if s.art_hovered { 24.0 } else { 10.0 }, Color::BLACK.alpha(if s.art_hovered { 0.35 } else { 0.2 }))
            .on_hover_change(|s: &mut Island, hovered, _| s.art_hovered = hovered)
            .on_press(open),
        None => el().key("cover").size(size, size).radius(radius).fill(Color::WHITE.alpha(0.1)).center()
            .child(icon(if s.cfg.presenting { crate::privacy::glyph(true) } else { &icons::MUSIC }, glyph).color(s.cfg.text())),
    }
}

/// Media keys run a subprocess; never on the UI thread. Play/pause flips the shown state at once;
/// `poll_track` holds it until the player agrees, for up to 3 s.
pub fn control(s: &mut Island, command: MediaCommand) {
    if command == MediaCommand::PlayPause && let (Some(me), Some(track)) = (&s.me, &s.track) {
        let playing = !track.playing;
        let track = Track { playing, paused: !playing, ..track.clone() };
        me.update_if(move |s, tx| { s.expect_playing = Some((playing, tx.clock() + 3.0)); s.set_track(Some(track), tx) });
    }
    let player = s.track.as_ref().map(|t| t.player.clone()).unwrap_or_default();
    std::thread::spawn(move || system::media_control(command, &player));
}

/// Shows the next of the players playing (`Track::players`), and keeps to it while it plays, or is paused with nothing else playing.
pub fn next_player(s: &mut Island) {
    let Some(next) = s.track.as_ref().and_then(Track::next_player).map(str::to_string) else { return };
    s.save(|c| c.player = next.clone());
    let Some(me) = s.me.clone() else { return };
    std::thread::spawn(move || { let t = system::media(&next); me.update_if(move |s, tx| s.poll_track(t, tx)); });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_levels_take_over_from_the_looping_visualizer() {
        let meter = Meter::default();
        let mut rt = rune::Runtime::new(None::<Meter>, |m, _| visualizer(true, m.as_ref(), accent::pink()),
            (25.0, 24.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(1.0 / 60.0);
        rt.update(|m, _| *m = Some(meter.clone()));
        for offset in [12.0, 0.0] {
            for bar in &meter.bars { bar.set([0.0, offset]); }
            for _ in 0..40 { rt.frame(1.0 / 60.0); }
            let pills: Vec<_> = rt.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.ends_with("pill"))).collect();
            assert_eq!(pills.len(), 4);
            for pill in pills {
                assert!((pill.rect[1] - (5.0 + offset)).abs() < 0.5, "offset {offset}, rect {:?}", pill.rect);
            }
        }
    }

    #[test]
    fn bars_jump_with_the_level_and_fall_slowly() {
        // Silence rests at the floor; full scale fills the bar.
        assert_eq!(bar_level(0.0, 0.0), 0.15);
        assert_eq!(bar_level(1.0, 0.0), 1.0);
        // -24 dB is halfway up the loudness scale.
        assert!((bar_level(10f32.powf(-24.0 / 20.0), 0.0) - (0.15 + 0.85 * 0.5)).abs() < 1e-4);
        // After a peak, silence falls 0.08 a reading rather than dropping at once.
        assert!((bar_level(0.0, 1.0) - 0.92).abs() < 1e-6);
    }

    fn island(cfg: Config) -> Island {
        Island::new(Store::memory(cfg), Vec::new())
    }

    /// The Island's drawn height on each frame of the second and a half after it opens to Large,
    /// and the height it opens to.
    fn opening(bounce: bool, system_reduced_motion: bool) -> (Vec<f32>, f32) {
        let mut rt = rune::Runtime::new(island(Config { standby: false, bounce, ..Config::default() }), view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.set_system_reduced_motion(system_reduced_motion);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.update(|s, _| s.set_mode(Mode::Large));
        let heights = (0..90).map(|_| { rt.frame(1.0 / 60.0); rt.presented("island").unwrap().0[3] }).collect();
        (heights, rt.state.rect()[3])
    }

    #[test]
    fn bounce_off_opens_without_overshoot_and_reduced_motion_lands_at_once() {
        let tallest = |h: &[f32]| h.iter().copied().fold(0.0, f32::max);
        let (springy, large) = opening(true, false);
        assert!(tallest(&springy) > large + 1.0, "the default overshoots: {} past {large}", tallest(&springy));
        let (calm, large) = opening(false, false);
        assert!(tallest(&calm) <= large + 0.5, "no overshoot: {} past {large}", tallest(&calm));
        assert!(calm[2] < large - 1.0 && (calm[89] - large).abs() < 0.5, "still moves, and arrives: {calm:?}");
        // The OS asking to reduce motion wins over Bounce on: Rune lands the change at once.
        let (reduced, large) = opening(true, true);
        assert!((reduced[0] - large).abs() < 0.5 && tallest(&reduced) <= large + 0.5, "{reduced:?}");
    }

    #[test]
    fn hardware_readings_follow_the_visible_system_panel() {
        use crate::config::{Tile, Widget};
        let mut s = island(Config { dashboard: vec![Tile::new(Widget::Panel(Tab::System))], ..Config::default() });
        let (send, receive) = std::sync::mpsc::channel();
        s.hardware = Some(send);
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(receive.try_recv().is_err());
        rt.update(|s, _| { s.mode = Mode::Large; s.tab = Tab::System });
        rt.frame(0.016);
        assert_eq!(receive.try_recv(), Ok(Some(std::time::Duration::from_secs(2))));
        rt.update(|s, _| { s.tab = Tab::Overview; s.cfg.hardware_refresh = 0.5 });
        rt.frame(0.016);
        assert_eq!(receive.try_recv(), Ok(Some(std::time::Duration::from_millis(500))));
        rt.update(|s, _| s.mode = Mode::Quick);
        rt.frame(0.016);
        assert_eq!(receive.try_recv(), Ok(None));
    }

    #[test]
    fn a_queued_alert_knows_whose_words_it_has() {
        let own = |offer: fn(&mut Island)| {
            let mut s = Island::new(Store::memory(Config::default()), Vec::new());
            offer(&mut s);
            s.reminders.next(false).map(|a| a.own)
        };
        assert_eq!(own(|s| s.own_alert("Ripple v9 is out".into())), Some(true));
        assert_eq!(own(|s| s.script_alert("Payroll failed".into())), Some(false), "a script's text may be private");
        assert_eq!(own(|s| { s.own_alert("Ripple v9 is out".into()); s.script_alert("Payroll failed".into()) }), Some(false), "one private text makes the batch private");
    }

    #[test]
    fn an_offered_reminder_waits_for_quiet_hours_and_large_to_end() {
        let mut s = island(Config { standby: false, quiet_hours: true, quiet_from: 0, quiet_to: 24, ..Config::default() });
        s.script_alert("Deploy done".into());
        s.script_alert("Deploy done".into());
        // Offered at 1970: stale by the time it may show.
        s.offer(Reminder { source: Source::Script, id: "0".into(), title: "Old news".into(), own: false, link: None, code: None, actions: None, tab: None });
        s.poll(1.0, &mut Tx::default());
        assert!(!s.reminding(), "quiet");
        s.cfg.quiet_hours = false;
        s.set_mode(Mode::Large);
        s.poll(2.0, &mut Tx::default());
        assert!(!s.reminding(), "Large is open");
        s.set_mode(Mode::Still);
        s.poll(3.0, &mut Tx::default());
        assert_eq!((s.alert(), s.reminder.as_str()), (Some(Alert::Reminder), "2 alerts"));
    }

    #[test]
    fn a_mirrored_notification_with_a_code_offers_to_copy_it() {
        let notice = || crate::mirror::Notice { app: "Messages".into(), summary: "Bank".into(), body: "Your verification code is 482913".into(), update: false, actions: None };
        let mut s = island(Config { standby: false, ..Config::default() });
        s.mirror(notice());
        s.poll(1.0, &mut Tx::default());
        assert!(!s.reminding(), "mirroring is off until the user turns it on");
        s.cfg.mirror_notifications = true;
        s.mirror(crate::mirror::Notice { app: "Files".into(), summary: "Copying".into(), body: "40%".into(), update: true, actions: None });
        s.mirror(notice());
        s.poll(2.0, &mut Tx::default());
        assert_eq!((s.alert(), s.reminder.as_str(), s.reminder_code.as_deref(), s.has_button()), (Some(Alert::Reminder), "Bank", Some("482913"), true), "alone: an update without a code is no news");
        let mut tx = Tx::default();
        s.copy_code(&mut tx);
        assert_eq!((s.reminder.as_str(), s.copyable()), ("Copied", false), "copied once, then it says so");
        s.poll(30.0, &mut tx);
        assert_eq!(s.alert(), None, "and ends");
        s.script_alert("Login code: K7Q2P9".into());
        s.poll(31.0, &mut tx);
        assert_eq!(s.reminder_code.as_deref(), Some("K7Q2P9"), "a script's alert gets the button too");
        s.poll(60.0, &mut tx);
        assert_eq!((s.alert(), s.reminder_code.as_deref()), (None, None), "an ended reminder takes its code with it");
        s.show_reminder(crate::reminders::Alert::new("2 alerts".into(), Some("https://meet.example/x".into())).with_code(Some("482913".into())), 61.0);
        assert!(s.copyable(), "the code's button first");
        s.copy_code(&mut tx);
        assert_eq!((s.reminder.as_str(), s.copyable(), s.joinable()), ("2 alerts", false, true), "then the meeting's Join");
    }

    #[test]
    fn reply_text_belongs_to_one_alert_and_empty_replies_stay_open() {
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        let message = || crate::reminders::Alert::new("Ana".into(), None).with_actions(Some(crate::mirror::Actions::reply_example()));
        s.show_reminder(message(), 0.0);
        let mut tx = Tx::default();
        s.act(0, &mut tx);
        assert!(s.has_button());
        s.reply.insert("draft");
        s.show_reminder(message(), 1.0);
        assert_eq!(s.reply.text, "draft", "another alert waits for the draft");
        s.poll(25.0, &mut tx);
        assert!(s.reply.text.is_empty());
        assert!(!s.has_button());
        assert_eq!(s.reminder, "Not sent: reply copied", "an unsent draft outlives the alert");
        s.poll(26.0, &mut tx);
        assert_eq!(s.reminder, "Ana", "then the alert that waited");
    }

    #[test]
    fn another_button_keeps_the_typed_reply_on_the_clipboard() {
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        let actions = crate::mirror::Actions::for_app("org.example.Chat", &[("Reply", "app.reply"), ("Mark read", "app.mark-read")]);
        s.show_reminder(crate::reminders::Alert::new("Ana".into(), None).with_actions(actions), 0.0);
        s.reply.insert("On my way");
        let mut tx = Tx::default();
        let read = s.shown_actions().iter().position(|b| !b.reply).unwrap();
        s.act(read, &mut tx);
        assert!(s.reply.text.is_empty());
        assert_eq!(s.reminder, "Not sent: reply copied");
    }

    #[test]
    fn an_alert_waits_while_a_reply_is_typed() {
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        s.show_reminder(crate::reminders::Alert::new("Ana".into(), None).with_actions(Some(crate::mirror::Actions::reply_example())), 0.0);
        s.reply.insert("On my way");
        s.remind("Drink water".into(), 1.0);
        assert_eq!((s.reminder.as_str(), s.reply.text.as_str()), ("Ana", "On my way"));
    }

    #[test]
    fn an_alert_that_waits_for_a_draft_keeps_its_tab() {
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        s.show_reminder(crate::reminders::Alert::new("Ana".into(), None).with_actions(Some(crate::mirror::Actions::reply_example())), 0.0);
        s.reply.insert("On my way");
        s.show_reminder(crate::reminders::Alert { tab: Some(Tab::Clipboard), ..crate::reminders::Alert::new("Copied only".into(), None) }, 1.0);
        let mut tx = Tx::default();
        s.poll(25.0, &mut tx);
        s.poll(26.0, &mut tx);
        assert_eq!((s.reminder.as_str(), s.tab), ("Copied only", Tab::Clipboard));
    }

    #[test]
    fn a_draft_outlives_its_notification_closing_on_the_clipboard() {
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        let actions = crate::mirror::Actions::reply_example();
        s.show_reminder(crate::reminders::Alert::new("Ana".into(), None).with_actions(Some(actions.clone())), 0.0);
        s.reply.insert("On my way");
        actions.close();
        let mut tx = Tx::default();
        s.poll(1.0, &mut tx);
        assert!(!s.has_button());
        assert_eq!(s.reminder, "Already dismissed: reply copied");
    }

    #[test]
    fn a_reply_that_fails_to_send_is_kept_on_the_clipboard() {
        let mut s = island(Config { standby: false, ..Config::default() });
        let mut tx = Tx::default();
        s.unsent(crate::mirror::Unsent::Unreachable, Some("On my way".into()), &mut tx);
        s.poll(1.0, &mut tx);
        assert_eq!(s.reminder, "Not sent: reply copied");
    }

    #[test]
    fn a_mirrored_notification_retires_its_buttons_after_one_press() {
        let actions = || crate::mirror::Actions::for_app("org.example.Chat", &[("Reply", "app.reply"), ("Mark read", "app.mark-read"), ("Mute", "app.mute")]);
        let mut s = island(Config { standby: false, mirror_notifications: true, ..Config::default() });
        let before = s.size().0;
        s.mirror(crate::mirror::Notice { app: "Chat".into(), summary: "Ana".into(), body: "Lunch?".into(), update: false, actions: actions() });
        s.poll(1.0, &mut Tx::default());
        let labels: Vec<_> = s.shown_actions().iter().map(|b| b.label.as_str()).collect();
        assert_eq!((s.reminder.as_str(), labels), ("Ana", vec!["Reply", "Mark read"]), "two fit");
        assert!(s.size().0 > before, "the alert widens for them");
        let mut tx = Tx::default();
        s.act(1, &mut tx);
        assert!(!s.has_button(), "no second press");
        s.poll(30.0, &mut tx);
        assert_eq!(s.alert(), None, "and ends");
        s.mirror(crate::mirror::Notice { app: "Bank".into(), summary: "Bank".into(), body: "Your code is 482913".into(), update: false, actions: actions() });
        s.poll(31.0, &mut tx);
        assert!(s.copyable() && s.shown_actions().is_empty(), "a code's Copy goes first, alone");
        s.copy_code(&mut tx);
        assert_eq!(s.shown_actions().len(), 2, "then the notification's own buttons");
    }

    #[test]
    fn a_reminder_for_a_task_done_while_it_waited_never_shows() {
        let tasks = ["Ship it due:2020-01-01", "Water plants due:2020-01-01"].map(crate::config::Item::new).into();
        let mut s = island(Config { standby: false, tasks, ..Config::default() });
        s.set_mode(Mode::Large);
        s.large_by_hand = true;
        s.task_reminders();
        s.poll(1.0, &mut Tx::default());
        assert!(!s.reminding(), "Large is open");
        assert!(s.cfg.reminded_tasks.is_empty(), "not shown yet: a restart now reminds again");
        s.cfg.tasks.remove(0);
        s.large_by_hand = false;
        s.set_mode(Mode::Still);
        s.poll(2.0, &mut Tx::default());
        assert_eq!((s.alert(), s.reminder.as_str()), (Some(Alert::Reminder), "Water plants"));
        assert_eq!(s.cfg.reminded_tasks.len(), 1, "recorded once shown");
    }

    #[test]
    fn a_match_alerts_until_answered_or_gone() {
        use crate::games::{Match, Target};
        // League with no client: answering only fails to reach it, touching no window.
        let cs = Match { game: "League of Legends", target: Target::League(Default::default()) };
        let mut s = island(Config { standby: false, quiet_hours: true, quiet_from: 0, quiet_to: 24, ..Config::default() });
        assert!(s.set_game(Some(cs.clone())));
        assert_eq!((s.alert(), s.mode, s.has_button()), (Some(Alert::Match), Mode::Quick, true), "shows even in quiet hours");
        assert!(!s.set_game(Some(cs.clone())), "no change, no redraw");
        s.answer_match();
        assert_eq!((s.alert(), s.mode), (None, s.rest()));
        assert!(!s.set_game(Some(cs.clone())), "answered: hidden while the game still reports it");
        assert!(s.set_game(None) == false && s.set_game(Some(cs.clone())), "a new match after it went shows");
        assert!(s.set_game(None));
        assert_eq!((s.alert(), s.mode), (None, s.rest()));
    }

    #[test]
    fn the_hotkey_opens_large_and_closes_it_again() {
        assert!(Config::default().hotkey.parse::<Shortcut>().is_ok());
        assert!(Config::default().screenshot_hotkey.is_empty(), "the screenshot shortcut is off until set");
        let mut s = island(Config::default());
        let tx = &mut Tx::default();
        s.hotkey_with(None, tx);
        assert_eq!(s.mode, Mode::Large);
        s.hotkey_with(None, tx);
        assert_eq!(s.mode, s.rest());
        let mut s = island(Config { large_standby: true, ..Config::default() });
        s.hotkey_with(None, tx);
        assert!(s.large_open(), "resting in Large, the hotkey opens it by hand");
        s.hotkey_with(None, tx);
        assert!(s.mode == Mode::Large && !s.large_open(), "and lets it rest again");
    }

    #[test]
    fn water_reminders_come_within_the_set_hours_until_the_goal() {
        let cfg = Config { water_goal: 2, water_day: 100, water_count: 1, ..Config::default() };
        assert!(water_due(&cfg, (100, 9)) && water_due(&cfg, (100, 20)));
        assert!(!water_due(&cfg, (100, 8)) && !water_due(&cfg, (100, 21)), "outside 9 to 21");
        assert!(water_due(&cfg, (101, 12)), "a new day starts at 0");
        assert!(!water_due(&Config { water_count: 2, ..cfg }, (100, 12)), "the goal is met");
    }

    #[test]
    fn water_reminders_wait_for_the_hour_to_change() {
        let mut last = None;
        assert!(!hour_turned(&mut last, (100, 15)), "launching mid-hour only seeds the mark");
        assert!(!hour_turned(&mut last, (100, 15)), "the same hour stays quiet");
        assert!(hour_turned(&mut last, (100, 16)), "the next hour reminds");
        assert!(hour_turned(&mut last, (101, 16)), "a new day reminds");
        assert_eq!(last, Some((101, 16)));
    }

    #[test]
    fn switching_city_drops_the_old_citys_weather_even_when_it_answers_late() {
        let cfg = Config { location: "Paris".into(), locations: vec!["Paris".into(), "Tokyo".into()], ..Config::default() };
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        let (kick, asked) = std::sync::mpsc::channel();
        s.weather_kick = Some(kick);
        let weather = |temp| Weather { temp: Some(temp), sun: Some((0, 1)), ..Weather::default() };
        assert!(s.set_weather("Paris", weather(12)));
        s.weather_pick("Paris");
        assert!(s.weather == weather(12) && asked.try_recv().is_err(), "the city already shown");
        s.weather_pick("Tokyo");
        assert!(s.cfg.location == "Tokyo" && s.weather == Weather::default() && asked.try_recv().is_ok());
        assert!(!s.set_weather("Paris", weather(13)) && s.weather == Weather::default(), "Paris answers after the switch");
        assert!(s.set_weather("Tokyo", weather(9)) && s.weather == weather(9));
    }

    #[test]
    fn a_scheduled_profile_waits_for_an_open_island_to_close() {
        let mut cfg = Config { standby: true, ..Config::default() };
        cfg.add_profile("Day", 0);
        cfg.add_profile("Night", 0);
        cfg.standby = false;
        cfg.set_profile_at("Day", Some(0), 0);
        let mut s = Island::new(Store::memory(cfg), Vec::new());
        s.set_mode(Mode::Large);
        assert!(!s.scheduled_profile() && s.cfg.profile == "Night", "opened by hand");
        s.set_mode(Mode::Still);
        s.hovered = true;
        assert!(!s.scheduled_profile(), "under the pointer");
        s.hovered = false;
        // Picked in Settings a moment ago: saved, but the Island hasn't reloaded yet.
        let before = s.store.get();
        s.store.update(|c| c.pick_profile("Night", crate::profiles::now()));
        s.scheduled_profile();
        assert_eq!(s.cfg.profile, "Night", "the pick stands");
        s.store.update(|c| *c = before);
        s.reload();
        // A note typed but not yet flushed to the file.
        s.store.update_unsaved(|c| c.notes.push(crate::config::Item::new("typing")));
        assert!(s.scheduled_profile());
        assert_eq!((s.cfg.profile.as_str(), s.mode, s.cfg.notes.len()), ("Day", Mode::Quick, 1), "Day rests in standby");
        assert!(!s.scheduled_profile(), "once");
    }

    #[test]
    fn rain_alerts_come_once_within_the_hour_before() {
        assert!(!rain_due(10_000, 10_000 - 3601, None), "too early");
        assert!(rain_due(10_000, 10_000 - 3600, None));
        assert!(!rain_due(10_000, 10_000 - 1800, Some(10_000)), "once");
        assert!(!rain_due(10_000 + 3600, 10_000 + 1800, Some(10_000)), "the same rain, moved an hour");
        assert!(rain_due(10_000 + 4 * 3600, 10_000 + 3 * 3600, Some(10_000)), "a later rain");
        assert!(rain_due(10_000, 10_900, None), "held back by Large, still shown up to 15 minutes after it starts");
        assert!(!rain_due(10_000, 10_901, None), "too late");
        assert!(!rain_due(10_000 + 5400, 10_000 + 1800, Some(10_000)), "a pause in the same storm");
        let mut s = island(Config { hour12: false, ..Config::default() });
        s.weather.precip = Some((0, true));
        assert!(s.precip_label().starts_with("Snow at "));
    }

    #[test]
    fn a_full_overview_fits_a_short_display() {
        for mode in [Position::TopCenter, Position::BottomCenter] {
            let mut s = island(Config { position_mode: mode, ..Config::default() });
            s.cfg.dashboard = crate::config::Widget::OWN.into_iter().map(|w| crate::config::Tile::new(w).sized(4, 6)).collect();
            s.placement = Placement::of(&s.cfg, (853.0, 533.0));
            s.mode = Mode::Large;
            s.set_tab(Tab::Overview);
            let ([_, iy, _, ih], [_, dy, _, dh]) = (s.rect(), s.dock_rect().unwrap());
            let (top, bottom) = (iy.min(dy), (iy + ih).max(dy + dh));
            assert!(top >= 0.0 && bottom <= s.placement.visible_h, "{mode:?}: {top}..{bottom}");
        }
        // No room at all below the Island: it keeps to the Overview's usual size, its tiles shrunk to fit.
        let mut s = island(Config { position_mode: Position::Free, island_y: 500.0, ..Config::default() });
        s.placement = Placement::of(&s.cfg, (960.0, 540.0));
        s.mode = Mode::Large;
        s.set_tab(Tab::Overview);
        let h = s.size().1;
        assert!(h > 200.0 && h <= tabs::size(Tab::Overview).1, "{h}");
    }

    #[test]
    fn a_scaled_island_keeps_its_window_on_the_display() {
        for scale in [80.0, 110.0, 130.0, 150.0, 170.0, 180.0] {
            for mode in [Position::TopRight, Position::BottomRight, Position::BottomLeft, Position::Free] {
                let p = Placement::of(&Config { island_scale: scale, position_mode: mode, ..Config::default() }, (1920.0, 1080.0));
                let [x, y, w, h] = p.frame();
                assert!(x >= 0.0 && y >= 0.0 && x + w <= 1920.01 && y + h <= 1080.01, "{scale}% {mode:?}: {:?}", p.frame());
                assert!(w > 1918.0, "{scale}%: spans the display, {w}");
            }
        }
        let small = Placement::of(&Config { island_scale: 200.0, ..Config::default() }, (1366.0, 768.0));
        let [x, y, w, h] = small.frame();
        assert!(x >= 0.0 && y >= 0.0 && x + w <= 1366.01 && y + h <= 768.01, "a small display caps the zoom: {:?}", small.frame());
        let free = |scale| { let p = Placement::of(&Config { island_scale: scale, ..Config::default() }, (1920.0, 1080.0)); (p.window.1 + p.y) * p.zoom };
        assert_eq!(free(100.0), free(200.0), "free placement keeps the Island's top on the display");
        let s = island(Config { compact_opacity: 50.0, large_opacity: 25.0, ..Config::default() });
        assert_eq!(s.island_bg().a, 0.5);
    }

    #[test]
    fn breaks_fall_due_on_their_period_and_pause_while_full_screen() {
        let mut left = [None; 2];
        // `secs` one-second ticks, as the Island counts; the first break that falls due.
        let run = |left: &mut [Option<f64>; 2], secs: u32, paused: bool| (0..secs).find_map(|_| count_breaks(left, [true, true], 1.0, paused));
        assert_eq!(count_breaks(&mut left, [true, true], 0.0, false), None);
        assert_eq!(run(&mut left, 1199, false), None);
        assert_eq!(run(&mut left, 600, true), None, "paused");
        assert_eq!(run(&mut left, 1, false), Some(0));
        assert_eq!(left[0], Some(BREAKS[0]), "starts again");
        assert_eq!(run(&mut left, 2400, false), Some(0));
        assert_eq!(run(&mut left, 1200, false), Some(0), "both fall due at the hour: the eye break first");
        assert_eq!(count_breaks(&mut left, [true, true], 0.0, false), Some(1), "the hourly one comes next");
        assert_eq!(count_breaks(&mut left, [true, true], 3600.0, false), None, "waking from sleep starts both again");
        assert_eq!(left, [Some(BREAKS[0]), Some(BREAKS[1])]);
        assert_eq!(count_breaks(&mut left, [false, false], 5000.0, false), None);
        assert_eq!(left, [None, None]);
    }

    #[test]
    fn quiet_holds_back_downloads_but_not_low_battery() {
        let mut s = island(Config { quiet_fullscreen: true, ..Config::default() });
        let mut tx = Tx::default();
        assert!(!s.quiet());
        s.set_fullscreen(true);
        assert!(s.quiet(), "an app is full screen");
        let p = Some(crate::downloads::Progress { fraction: Some(0.5), count: 1, done: false });
        assert!(!s.set_download(p, &mut tx) && s.download.is_none());
        assert!(s.set_battery(Some((15, false)), &mut tx));
        assert_eq!(s.alert(), Some(Alert::Battery));
        s.set_fullscreen(false);
        assert!(s.set_download(p, &mut tx), "shows once it's no longer quiet");
    }

    #[test]
    fn a_report_that_opens_or_ends_an_alert_animates() {
        // shortcut: Tx has no motion getter, so this reads its Debug; upgrade if Rune adds one.
        let asked = |tx: &Tx| format!("{tx:?}").contains("asked_motion: true");
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        assert!(s.report(&mut tx, |s, tx| s.set_bluetooth(headset(None), tx)));
        assert!(asked(&tx), "the Island grows open for the alert");
        let mut tx = Tx::default();
        assert!(!s.report(&mut tx, |s, tx| s.set_bluetooth(headset(None), tx)));
        assert!(!asked(&tx), "nothing new, nothing moves");
        let mut tx = Tx::default();
        assert!(s.poll(1e9, &mut tx));
        assert!(asked(&tx), "the alert ending closes the Island on its spring");
    }

    #[test]
    fn ctrl_9_and_typing_a_name_reach_every_tab() {
        let mut s = island(Config::default());
        let key = |key| KeyEvent { key, mods: rune::Mods::default() };
        assert!(s.key(&key(Key::Command('9')), &mut Tx::default()));
        assert_eq!((s.mode, s.tab), (Mode::Large, *s.visible_tabs().last().unwrap()));
        let mut tx = Tx::default();
        for c in ["c", "a"] { assert!(s.dock_key(&key(Key::Text(c.into())), &mut tx)) }
        assert_eq!(s.tab, Tab::Calendar, "letters add up while typed together");
        assert!(s.dock_key(&key(Key::Text("x".into())), &mut tx), "no tab named so: the key is still the dock's");
        assert_eq!(s.tab, Tab::Calendar);
        assert!(!island(Config::default()).dock_key(&key(Key::Text(" ".into())), &mut Tx::default()), "a lone Space still presses the button");
        let tabs = Tab::ALL;
        assert_eq!(tab_named(&tabs, "agents"), Some(Tab::Agents), "a later word counts");
        assert_eq!(tab_named(&tabs, "w"), Some(Tab::Workflows));
        assert_eq!(tab_named(&tabs, "qa"), Some(Tab::Workflows));
        assert_eq!(tab_named(&tabs, "zz"), None);
    }

    #[test]
    fn resting_in_large_is_not_open_so_reminders_show_compact() {
        let mut s = island(Config { large_standby: true, ..Config::default() });
        assert!(!s.large_open(), "resting in Large is not open by hand");
        s.remind("Look away 20s".into(), 0.0);
        assert_eq!(s.mode, Mode::Quick, "the reminder shows compact");
        s.set_mode(Mode::Still);
        assert_eq!(s.mode, Mode::Large);
        assert!(!s.large_open(), "back at rest");
        s.hovered = true;
        assert!(s.large_open(), "under the pointer");
        s.hovered = false;
        let cmd1 = KeyEvent { key: Key::Command('1'), mods: rune::Mods::default() };
        assert!(s.key(&cmd1, &mut Tx::default()));
        assert!(s.large_open(), "Cmd+1 opens it by hand with the pointer away");
        let tab = s.tab;
        s.remind("Look away 20s".into(), 0.0);
        assert_eq!((s.mode, s.tab), (Mode::Large, tab), "the reminder waits");
        s.set_mode(Mode::Still);
        assert!(!s.large_open(), "resting clears it");
        let mut s = island(Config::default());
        s.set_mode(Mode::Large);
        assert!(s.large_open());
        s.set_mode(Mode::Quick);
        assert!(!s.large_open());
        let mut s = island(Config { large_standby: true, eye_breaks: true, ..Config::default() });
        s.key(&KeyEvent { key: Key::Command('1'), mods: rune::Mods::default() }, &mut Tx::default());
        s.set_fullscreen(true);
        s.set_fullscreen(false);
        assert!(s.large_open(), "a full screen app with no rule leaves a Large opened by hand alone");
        s.cfg.fullscreen = FullscreenRule::Standby;
        s.set_fullscreen(true);
        assert!(s.mode == Mode::Large && s.large_open(), "nor does one with a rule");
        s.remind("Look away 20s".into(), 0.0);
        s.poll(7.0, &mut Tx::default());
        assert!(!s.reminding() && s.mode == Mode::Large, "a reminder ending leaves it open too");
    }

    #[test]
    fn only_an_island_at_the_top_has_windows_kept_below_it() {
        let space = |cfg: Config, display| Placement::of(&cfg, display).space(&cfg);
        let at = |position_mode| space(Config { position_mode, ..Config::default() }, (1920.0, 1080.0));
        assert_eq!([at(Position::TopCenter), at(Position::TopLeft), at(Position::TopRight)], [Some(60.0), Some(55.0), Some(55.0)]);
        assert_eq!([at(Position::BottomCenter), at(Position::BottomLeft), at(Position::BottomRight)], [None; 3]);
        assert_eq!(space(Config { notch_mode: true, ..Config::default() }, (1920.0, 1080.0)), Some(34.0));
        let free = |island_y, display| space(Config { position_mode: Position::Free, island_y, ..Config::default() }, display);
        assert_eq!(free(10.0, (1920.0, 1080.0)), Some(50.0));
        assert_eq!([free(400.0, (1920.0, 1080.0)), free(400.0, (1024.0, 600.0))], [None; 2], "low, even where the window fills the display");
        let large = Config { island_scale: 150.0, position_mode: Position::TopCenter, ..Config::default() };
        assert_eq!(space(large.clone(), (2560.0, 1440.0)), Some(60.0 * large.zoom()), "as large as the Island is drawn");
    }

    #[test]
    fn a_display_that_comes_back_with_a_new_id_gets_the_island() {
        let screen = |id: u64, width: f32| Screen {
            name: "DP-1".into(), target: DisplayTarget::Id(rune::DisplayId::from_raw(id)), size: (width, 1080.0),
            scale: 1.0, origin: (0.0, 0.0), extent: (f64::from(width), 1080.0), position: (0, 0), primary: true,
        };
        let mut s = Island::new(Store::memory(Config { display: "DP-1".into(), ..Config::default() }), vec![screen(1, 1920.0)]);
        s.displays_changed(vec![]);
        assert_eq!(s.screen().target, DisplayTarget::Primary, "no display left: the compositor's choice");
        s.displays_changed(vec![screen(2, 2560.0)]);
        assert_eq!(s.screen().target, screen(2, 2560.0).target);
        assert_eq!(s.placement, Placement::of(&s.cfg, (2560.0, 1080.0)), "placed for the display there now");
    }

    #[test]
    fn a_layer_reserves_space_only_along_the_whole_top_edge() {
        let layer = |cfg| Island::new(Store::memory(cfg), vec![]).layer();
        let on = Config { reserve_space: true, overlap_panels: true, position_mode: Position::TopCenter, ..Config::default() };
        assert!(matches!(layer(on.clone()), (OverlayPlacement::Edge { edge: ScreenEdge::Top, .. }, ExclusiveZone::Reserve(60), true)));
        assert!(matches!(layer(Config { position_mode: Position::BottomCenter, ..on.clone() }), (OverlayPlacement::Rect { .. }, ExclusiveZone::Ignore, false)), "back to the panels setting");
        assert!(matches!(layer(Config { reserve_space: false, overlap_panels: false, ..on }), (OverlayPlacement::Rect { .. }, ExclusiveZone::Auto, false)));
    }

    #[test]
    fn the_window_stays_on_the_display_and_the_island_keeps_its_place() {
        let display = (1920.0, 1080.0);
        let at = |mode: Position| {
            let p = Placement::of(&Config { position_mode: mode, ..Config::default() }, display);
            let [x, y, w, h] = p.rect((140.0, 40.0));
            // The Island's rect on the display.
            (p.window.0 + x, p.window.1 + y, w, h, p.window)
        };
        assert_eq!(at(Position::TopLeft), (15.0, 15.0, 140.0, 40.0, (0.0, 0.0)));
        let (x, y, w, _, window) = at(Position::TopRight);
        assert_eq!((x + w, y, window.0), (1905.0, 15.0, 0.0));
        let (x, y, _, h, window) = at(Position::BottomLeft);
        assert_eq!((x, y + h, window.1), (15.0, 1035.0, 1035.0 + 30.0 - CANVAS.1));
        // An Island `max_w` wide stays in its window and on the display, whatever its anchor.
        for mode in [Position::TopLeft, Position::TopRight, Position::TopCenter, Position::Free] {
            let p = Placement::of(&Config { position_mode: mode, ..Config::default() }, display);
            let [x, _, w, _] = p.rect((p.max_w(), 40.0));
            assert!(x >= 0.0 && x + w <= p.visible_w, "{mode:?}: {x}..{}", x + w);
        }
        let (x, _, w, _, _) = at(Position::Free);
        assert_eq!(x + w / 2.0, 960.0);
        let notch = Placement::of(&Config { notch_mode: true, ..Config::default() }, display);
        assert_eq!((notch.window.1, notch.rect((210.0, 34.0))[1]), (0.0, 0.0));
    }

    #[test]
    fn the_island_rests_where_the_standby_settings_say() {
        assert_eq!(island(Config::default()).mode, Mode::Quick);
        assert_eq!(island(Config { standby: false, ..Config::default() }).mode, Mode::Still);
        assert_eq!(island(Config { standby: false, large_standby: true, ..Config::default() }).mode, Mode::Large);
        assert_eq!(island(Config { large_standby: true, ..Config::default() }).mode, Mode::Large);
        assert_eq!(island(Config { hide_inactive: true, ..Config::default() }).mode, Mode::Still);
        assert_eq!(island(Config { hide_inactive: true, large_standby: true, ..Config::default() }).mode, Mode::Still);
    }

    #[test]
    fn a_full_screen_app_applies_its_rule_to_a_resting_island() {
        let full = |rule: FullscreenRule, cfg: Config| { let mut s = island(Config { fullscreen: rule, ..cfg }); s.set_fullscreen(true); s };
        assert_eq!(full(FullscreenRule::NoChange, Config::default()).mode, Mode::Quick);
        assert_eq!(full(FullscreenRule::Still, Config::default()).mode, Mode::Still);
        assert_eq!(full(FullscreenRule::Standby, Config { standby: false, ..Config::default() }).mode, Mode::Quick);
        // The rule beats Hide when inactive, so the Island neither hides nor draws as hidden.
        let s = full(FullscreenRule::Standby, Config { hide_inactive: true, ..Config::default() });
        assert!(s.mode == Mode::Quick && !s.hiding());
        let mut s = full(FullscreenRule::Hidden, Config::default());
        assert!(s.mode == Mode::Still && s.hidden());
        s.set_fullscreen(false);
        assert!(s.mode == Mode::Quick && !s.hidden());
        // A hovered Island may have taken focus, so its reading is ignored.
        s.hovered = true;
        assert!(!s.set_fullscreen(true) && !s.fullscreen);
    }

    #[test]
    fn a_chosen_app_hides_the_island_with_its_track_and_activities() {
        let tx = &mut Tx::default();
        let mut s = island(Config { fullscreen: FullscreenRule::Standby, ..Config::default() });
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), tx);
        s.set_online(Some(false));
        s.set_online(Some(false));
        s.set_fullscreen(true);
        assert!(s.mode == Mode::Quick && !s.bubbles().is_empty());
        s.set_hide_app(true);
        assert!(s.hidden() && s.bubbles().is_empty(), "over the full screen rule");
        // An alert still shows, then it hides again.
        s.set_levels(Some(40), None, tx);
        s.set_levels(Some(70), None, tx);
        assert!(s.alert() == Some(Alert::Volume) && !s.hidden());
        s.poll(10.0, tx);
        assert!(s.hidden());
        // So does a hover, and what it holds is there.
        s.hover(true, tx);
        s.poll(11.0, tx);
        s.poll(11.0 + REVEAL_DWELL, tx);
        assert!(!s.hidden() && s.shows_track());
        s.hover(false, tx);
        s.poll(12.0, tx);
        assert!(s.hidden());
        s.set_hide_app(false);
        assert!(s.mode == Mode::Quick && !s.hidden() && !s.bubbles().is_empty());
        // An alert already up stays until it ends.
        s.set_levels(Some(40), None, tx);
        s.set_hide_app(true);
        assert!(s.alert() == Some(Alert::Volume) && !s.hidden());
        s.poll(20.0, tx);
        assert!(s.hidden());
        s.set_hide_app(false);
        // An open port always shows, alone.
        s.set_hide_app(true);
        let status = crate::transfer::Status { client: None, done: 0, progress: None, left: std::time::Duration::from_secs(65), end: None };
        s.shelf.phone = tabs::PhoneOpen::new(None, "http://192.168.1.7/x", 1, 0, status);
        assert!(!s.hidden() && !s.shows_track() && s.activities() == [Bubble::Phone] && s.live().as_deref() == Some("1:05"));
        s.shelf.phone = tabs::Phone::Closed;
        s.set_hide_app(false);
        // Opened by hand, Large stays.
        s.set_mode(Mode::Large);
        s.set_hide_app(true);
        assert_eq!(s.mode, Mode::Large);
    }

    #[test]
    fn closing_the_app_hidden_for_brings_the_island_back_when_the_island_gets_focus() {
        let tx = &mut Tx::default();
        let mut s = island(Config { hide_apps: vec![crate::config::QuickApp { name: "XTerm".into(), launch: "xterm".into() }], ..Config::default() });
        s.set_hide_app(true);
        assert!(s.hidden());
        // The app closed and the window manager handed focus to the Island, the only window left.
        s.window_focus(true, tx);
        s.set_hide_app(false);
        assert!(!s.hidden(), "no app is in front now");
        // Held open by hand, the Island keeps the reading it had.
        s.window_focus(false, tx);
        s.set_hide_app(true);
        s.set_mode(Mode::Large);
        s.window_focus(true, tx);
        s.set_hide_app(false);
        assert!(s.hide_app, "the focused-window check reads Ripple itself while it is used");
    }

    #[test]
    fn removing_the_last_app_to_hide_for_brings_the_island_back() {
        let mut s = island(Config { hide_apps: vec![crate::config::QuickApp { name: "Zoom".into(), launch: "zoom".into() }], ..Config::default() });
        s.set_hide_app(true);
        s.reload();
        assert!(s.hidden(), "another setting changed");
        s.store.update(|c| c.hide_apps.clear());
        s.reload();
        assert!(!s.hidden(), "no reading follows to say so");
    }

    #[test]
    fn a_hidden_island_tucks_into_the_top_and_slides_out_on_hover() {
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        let [_, top, _, h] = s.rect();
        assert_eq!(top + h, TUCK_LIP, "only the lip shows below the top edge");
        s.hover(true, &mut Tx::default());
        s.poll(0.0, &mut Tx::default());
        assert!(s.hidden(), "a pointer passing along the edge doesn't pull it out");
        s.poll(REVEAL_DWELL / 2.0, &mut Tx::default());
        assert!(s.hidden());
        s.poll(REVEAL_DWELL, &mut Tx::default());
        assert!(!s.hidden() && s.rect()[1] == s.placement.y, "back at its spot under the pointer");
        // The pointer stays on the lip's spot, now above the Island: the edge strip keeps it out.
        assert_eq!(s.edge_strip(), Some([s.rect()[0], 0.0, s.rect()[2], s.placement.y]));
        s.hover(false, &mut Tx::default());
        s.set_over(3, true, &mut Tx::default());
        s.poll(0.5, &mut Tx::default());
        assert!(!s.hidden(), "a pointer on the display's top edge keeps the Island out");
        s.set_over(3, false, &mut Tx::default());
        s.poll(0.6, &mut Tx::default());
        assert!(s.hidden() && s.edge_strip().is_none());
        // Resting takes the strip away under the pointer, which hears no leave: it stays tucked.
        s.set_over(3, true, &mut Tx::default());
        s.mode = Mode::Still;
        s.poll(0.7, &mut Tx::default());
        s.poll(0.7 + REVEAL_DWELL, &mut Tx::default());
        assert!(s.hidden() && !s.hovered);
        // Opened away from the pointer, clicks above the Island pass through.
        s.set_mode(Mode::Large);
        assert_eq!(s.edge_strip(), None);
        // Leaving before the dwell ends keeps it tucked.
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        s.hover(true, &mut Tx::default());
        s.poll(0.0, &mut Tx::default());
        s.hover(false, &mut Tx::default());
        s.poll(1.0, &mut Tx::default());
        assert!(s.hidden());
        // An Island that rests under the pointer tucks, then comes back out.
        s.hover(true, &mut Tx::default());
        s.poll(2.0, &mut Tx::default());
        s.poll(2.0 + REVEAL_DWELL, &mut Tx::default());
        assert!(!s.hidden());
        s.mode = Mode::Still;
        s.poll(3.0, &mut Tx::default());
        s.poll(3.0 + REVEAL_DWELL, &mut Tx::default());
        assert!(!s.hidden(), "still under the pointer, so it slides out again");

        // With info shown when idle, the hover first reveals the info; it doesn't open Large.
        let mut s = island(Config { hide_inactive: true, show_info_idle: true, ..Config::default() });
        s.hover(true, &mut Tx::default());
        s.poll(0.0, &mut Tx::default());
        s.poll(REVEAL_DWELL, &mut Tx::default());
        assert_eq!(s.mode, Mode::Quick);

        // Away from the display's top, a bottom or low Free Island hides in place.
        let s = island(Config { hide_inactive: true, position_mode: Position::BottomCenter, ..Config::default() });
        assert!(s.hidden() && s.rect()[1] + s.rect()[3] == s.placement.y);
        let s = island(Config { hide_inactive: true, position_mode: Position::Free, island_y: 200.0, ..Config::default() });
        assert!(s.hidden() && s.rect()[1] == s.placement.y);
    }

    #[test]
    fn the_safe_zone_keeps_the_island_open_until_the_pointer_leaves_it() {
        let mut s = island(Config { standby: false, ..Config::default() });
        assert!(s.safe_zones().is_empty(), "resting, clicks around it pass through");
        s.hover(true, &mut Tx::default());
        assert_eq!(s.mode, Mode::Quick);
        let [x, y, w, h] = s.safe_zones()[0].rect;
        let [ix, iy, iw, ih] = s.rect();
        let m = s.cfg.safe_zone;
        assert!(x <= ix - m && y <= iy - m && x + w >= ix + iw + m && y + h >= iy + ih + m);
        // Just past the Island's edge, still in the zone.
        s.set_over(4, true, &mut Tx::default());
        s.hover(false, &mut Tx::default());
        s.poll(1.0, &mut Tx::default());
        assert_eq!(s.mode, Mode::Quick);
        s.set_over(4, false, &mut Tx::default());
        s.poll(1.1, &mut Tx::default());
        assert!(s.mode == Mode::Still && s.safe_zones().is_empty());
        // A press beside the open Island closes it, and the zone goes with it.
        s.set_mode(Mode::Large);
        s.hover(true, &mut Tx::default());
        s.set_over(4, true, &mut Tx::default());
        s.hover(false, &mut Tx::default());
        s.close(&mut Tx::default());
        s.poll(2.0, &mut Tx::default());
        assert!(s.mode == Mode::Still && !s.hovered);
        // Set to 0, there is none.
        s.cfg.safe_zone = 0.0;
        s.hover(true, &mut Tx::default());
        assert!(s.safe_zones().is_empty());
    }

    #[test]
    fn large_can_stay_open_after_the_pointer_leaves() {
        let mut s = island(Config { standby: false, close_on_leave: false, ..Config::default() });
        s.hover(true, &mut Tx::default());
        s.toggle(&mut Tx::default());
        s.hover(false, &mut Tx::default());
        s.poll(1.0, &mut Tx::default());
        s.poll(60.0, &mut Tx::default());
        assert_eq!(s.mode, Mode::Large);
        s.reload();
        assert_eq!(s.mode, Mode::Large, "a settings change keeps it open");
        s.toggle(&mut Tx::default());
        s.poll(61.0, &mut Tx::default());
        assert_eq!(s.mode, Mode::Quick, "a click closes it");
        // Quick, the hover's glance, still closes on leaving.
        s.hover(true, &mut Tx::default());
        s.hover(false, &mut Tx::default());
        s.poll(62.0, &mut Tx::default());
        assert_eq!(s.mode, Mode::Still);
    }

    #[test]
    fn the_color_picker_stays_open_through_a_pick() {
        let mut s = island(Config { standby: false, ..Config::default() });
        s.hover(true, &mut Tx::default());
        s.toggle(&mut Tx::default());
        s.colors.picking = true;
        s.hover(false, &mut Tx::default());
        s.poll(0.0, &mut Tx::default());
        assert_eq!(s.mode, Mode::Large, "the pick takes the pointer away");
        s.colors.picking = false;
        // Tx::default()'s clock stays at 0, so a close 3s later reads as 3.
        s.pick_ended(&mut Tx::default());
        assert_eq!((s.mode, s.close_at), (Mode::Large, Some(3.0)), "the picked colour shows, then closes if left alone");
        s.hover(true, &mut Tx::default());
        assert_eq!(s.close_at, None, "coming back keeps it open");
    }

    #[test]
    fn playing_holds_large_open_until_the_script_ends() {
        let mut s = island(Config { prompter_text: "one two three".into(), prompter_speed: 60, standby: false, ..Config::default() });
        let tx = &mut Tx::default();
        s.hover(true, tx);
        s.toggle(tx);
        s.set_tab(Tab::Teleprompter);
        s.prompter_toggle(tx);
        s.hover(false, tx);
        s.poll(1.0, tx);
        assert_eq!(s.mode, Mode::Large, "the pointer left");
        s.window_focus(false, tx);
        s.reload();
        s.set_capture(Some(true), None, tx);
        s.poll(2.0, tx);
        assert_eq!(s.mode, Mode::Large, "another window took focus, settings changed, the camera came on");
        s.poll(3.1, tx);
        assert_eq!((s.prompting(), s.prompter.at, s.mode), (false, 1.0, Mode::Large));
        // Tx::default()'s clock stays at 0, so a close 3s later reads as 3.
        assert_eq!(s.close_at, Some(3.0), "then it closes if left alone");
    }

    #[test]
    fn hide_when_inactive_still_shows_a_playing_track() {
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        assert!(s.hidden());
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut Tx::default());
        assert!(s.mode == Mode::Still && !s.hidden());
    }

    #[test]
    fn lyrics_run_on_between_polls() {
        let mut s = island(Config { lyrics: true, ..Config::default() });
        let mut tx = Tx::default();
        s.set_track(Some(Track { name: "Song".into(), playing: true, progress: Some((10, 200)), ..Default::default() }), &mut tx);
        s.lyrics = Some(crate::net::parse_lrc("[00:10.00]First\n[00:11.50]Second"));
        let at = tx.clock();
        assert!(!s.run_lyrics(at + 1.0, &mut tx));
        assert!(s.run_lyrics(at + 1.6, &mut tx));
        assert_eq!(s.lyric_ms, 11_600);
        // A late poll holds at 3 s past the last one.
        s.run_lyrics(at + 60.0, &mut tx);
        assert_eq!(s.lyric_ms, 13_000);
        // A poll that rounds down behind the run-on position keeps the line; a seek back moves it.
        let at_pos = |p| Some(Track { name: "Song".into(), playing: true, progress: Some((p, 200)), ..Default::default() });
        s.set_track(at_pos(12), &mut tx);
        assert!(!s.run_lyrics(tx.clock(), &mut tx));
        assert_eq!(s.lyric_ms, 13_000);
        s.set_track(at_pos(5), &mut tx);
        assert_eq!(s.lyric_ms, 5_000);
        // A poll that repeats the position stops the run-on until the position moves again.
        s.run_lyrics(tx.clock() + 2.0, &mut tx);
        assert!(s.set_track(at_pos(5), &mut tx));
        s.run_lyrics(tx.clock() + 2.0, &mut tx);
        assert_eq!(s.lyric_ms, 5_000);
    }

    #[test]
    fn a_play_pause_click_holds_until_the_player_agrees() {
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        let song = |playing| Some(Track { name: "Song".into(), playing, paused: !playing, ..Default::default() });
        s.set_track(song(true), &mut tx);
        // The click shows paused; a poll that still says playing is ignored.
        s.expect_playing = Some((false, 3.0));
        s.set_track(song(false), &mut tx);
        assert!(!s.poll_track(song(true), &mut tx));
        assert!(!s.playing());
        // Another track, or the player agreeing, ends the hold.
        assert!(s.poll_track(Some(Track { name: "Other".into(), playing: true, ..Default::default() }), &mut tx));
        assert_eq!(s.expect_playing, None);
        // Past the deadline the player wins.
        s.set_track(song(false), &mut tx);
        s.expect_playing = Some((false, -1.0));
        assert!(s.poll_track(song(true), &mut tx));
        assert!(s.playing());
    }

    #[test]
    fn timed_alerts_rank_and_end_in_turn() {
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        s.set_capture(Some(true), Some(true), &mut tx);
        assert_eq!(s.alert(), Some(Alert::Camera), "camera and microphone take turns");
        s.show_reminder(crate::reminders::Alert::new("Standup".into(), Some("https://meet.example/x".into())), 0.0);
        s.show_alert(Alert::Charging, 1.0, &[]);
        assert_eq!(s.alert(), Some(Alert::Charging), "charging goes over the reminder, the reminder over the camera");
        s.poll(3.5, &mut tx);
        assert_eq!(s.alert(), Some(Alert::Reminder), "the charging alert ended; the event's 30 s go on");
        assert!(s.capturing(), "the camera's turn ended and the microphone's began");
        s.poll(31.0, &mut tx);
        assert_eq!((s.alert(), s.reminder_link.as_deref()), (None, None), "an ended reminder takes its link with it");
    }

    fn headset(battery: Option<u8>) -> Vec<crate::bluetooth::Device> {
        vec![crate::bluetooth::Device { address: "AA:BB:CC:DD:EE:FF".into(), name: "WH-1000XM4".into(), battery, link: crate::bluetooth::Link::Steady }]
    }

    #[test]
    fn a_bluetooth_device_running_low_alerts_unless_turned_off() {
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        assert!(s.set_bluetooth(headset(Some(60)), &mut tx));
        s.poll(10.0, &mut tx);
        assert!(s.set_bluetooth(headset(Some(40)), &mut tx), "the System tab shows the new level");
        assert_eq!(s.alert(), None);
        assert!(s.set_bluetooth(headset(Some(20)), &mut tx));
        assert_eq!((s.alert(), s.alert_label(Alert::BluetoothLow).as_str()), (Some(Alert::BluetoothLow), "WH-1000XM4 20%"));
        s.poll(20.0, &mut tx);
        assert!(!s.set_bluetooth(headset(Some(20)), &mut tx));
        assert_eq!(s.alert(), None, "once per level");

        let mut s = island(Config { battery_alerts: false, ..Config::default() });
        assert!(s.set_bluetooth(headset(Some(8)), &mut tx));
        assert_eq!(s.alert(), Some(Alert::Bluetooth), "only that it connected");
        s.poll(30.0, &mut tx);
        s.cfg.battery_alerts = true;
        assert!(s.set_bluetooth(headset(Some(8)), &mut tx));
        assert_eq!(s.alert(), Some(Alert::BluetoothLow), "still low when the alerts are turned on");
        s.poll(40.0, &mut tx);
        s.cfg.battery_alerts = false;
        s.set_bluetooth(headset(Some(100)), &mut tx);
        s.cfg.battery_alerts = true;
        s.set_bluetooth(headset(Some(18)), &mut tx);
        assert_eq!(s.alert(), Some(Alert::BluetoothLow), "charged while the alerts were off");
    }

    #[test]
    fn bluetooth_alerts_on_connect_and_on_a_disconnect_seen_twice() {
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        assert!(s.set_bluetooth(headset(None), &mut tx));
        assert_eq!((s.alert(), s.alert_label(Alert::Bluetooth).as_str()), (Some(Alert::Bluetooth), "Connected"));
        s.poll(10.0, &mut tx);
        // One failed poll, then the device again: no alert.
        assert!(!s.set_bluetooth(Vec::new(), &mut tx));
        assert!(!s.set_bluetooth(headset(None), &mut tx));
        assert_eq!(s.alert(), None);
        assert!(!s.set_bluetooth(Vec::new(), &mut tx));
        assert!(s.set_bluetooth(Vec::new(), &mut tx));
        assert_eq!((s.alert(), s.alert_label(Alert::Bluetooth).as_str()), (Some(Alert::Bluetooth), "Disconnected"));
    }

    #[test]
    fn a_mouse_that_sleeps_and_wakes_shows_no_alert() {
        use crate::bluetooth::{Device, Link};
        let mouse = |link, battery| Device { address: "EB302F55D471".into(), name: "Mouse".into(), battery: Some(battery), link };
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        let mut now = 0.0;
        // What one poll shows, the alert before it long gone.
        let mut poll = |devices: Vec<Device>| {
            now += 10.0;
            s.poll(now, &mut tx);
            s.set_bluetooth(devices, &mut tx);
            s.alert().map(|a| s.alert_label(a))
        };
        let shown = |label: &str| Some(label.to_string());
        assert_eq!(poll(vec![mouse(Link::Asleep, 60)]), None, "paired, but not used yet");
        assert_eq!(poll(vec![mouse(Link::Steady, 60)]), shown("Connected"), "being paired");
        for _ in 0..3 { assert_eq!(poll(vec![mouse(Link::Awake, 60)]), None, "known as a mouse since") }
        assert_eq!(poll(vec![mouse(Link::Awake, 18)]), shown("Mouse 18%"));
        for _ in 0..3 {
            for link in [Link::Asleep, Link::Asleep, Link::Asleep, Link::Awake] { assert_eq!(poll(vec![mouse(link, 18)]), None, "{link:?}") }
        }
        // A headset comes and goes beside it, whether the mouse is asleep or awake.
        for link in [Link::Asleep, Link::Awake] {
            assert_eq!(poll([headset(None), vec![mouse(link, 18)]].concat()), shown("Connected"), "{link:?}");
            assert_eq!(poll(vec![mouse(link, 18)]), None, "one miss");
            assert_eq!(poll(vec![mouse(link, 18)]), shown("Disconnected"), "{link:?}");
        }
        // Unpaired, or Bluetooth turned off, then back.
        assert_eq!(poll(Vec::new()), None, "one miss");
        assert_eq!(poll(Vec::new()), shown("Disconnected"));
        assert_eq!(poll(vec![mouse(Link::Asleep, 18)]), None, "paired again, still asleep");
        assert_eq!(poll(vec![mouse(Link::Awake, 18)]), shown("Connected"), "and its 18% was already shown");
        // Both change in one poll: the alert is the headset's.
        assert_eq!(poll(Vec::new()), None, "one miss");
        assert_eq!(poll(headset(None)), shown("Connected"), "as the mouse leaves");
        assert_eq!(poll(Vec::new()), None, "one miss");
        assert_eq!(poll(vec![mouse(Link::Awake, 18)]), shown("Disconnected"), "as the mouse connects");
    }

    #[test]
    fn offline_shows_from_the_second_poll_until_back_online() {
        let mut s = island(Config::default());
        assert!(!s.set_online(Some(false)), "one offline poll alone shows nothing");
        assert!(s.set_online(Some(false)));
        assert_eq!((s.activities(), s.live().as_deref()), (vec![Bubble::Offline], Some("Offline")));
        assert!(s.set_online(None));
        assert!(s.activities().is_empty(), "an unknown state hides it");
        s.set_online(Some(false));
        s.set_online(Some(false));
        assert!(s.set_online(Some(true)));
        assert!(s.activities().is_empty());
    }

    #[test]
    fn levels_ring_on_a_change_and_caps_lock_stays_until_off() {
        let mut s = island(Config { standby: false, ..Config::default() });
        let mut tx = Tx::default();
        // The first reading only sets the level.
        assert!(!s.set_levels(Some(40), Some(50), &mut tx));
        assert_eq!(s.alert(), None);
        assert!(!s.set_levels(None, None, &mut tx));
        assert!(s.set_levels(Some(45), Some(50), &mut tx));
        assert_eq!((s.alert(), s.mode), (Some(Alert::Volume), Mode::Quick));
        assert!(s.poll(10.0, &mut tx));
        assert_eq!((s.alert(), s.mode), (None, Mode::Still));
        assert!(s.set_caps_lock(true));
        assert_eq!((s.alert(), s.mode), (Some(Alert::CapsLock), Mode::Quick));
        // A playing track shows over it.
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        assert_eq!(s.alert(), None);
        s.set_track(None, &mut tx);
        assert!(s.set_caps_lock(false));
        assert_eq!((s.alert(), s.mode), (None, Mode::Still));
    }

    #[test]
    fn extra_live_activities_take_bubbles_beside_the_island() {
        let mut s = island(Config::default());
        let mut tx = Tx::default();
        s.set_caps_lock(true);
        assert!(s.bubbles().is_empty());
        assert_eq!(s.alert(), Some(Alert::CapsLock));
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        s.pomodoro.ends = Some(crate::date::wall() + 60.0);
        assert_eq!(s.alert(), None);
        let [x, _, w, h] = s.rect();
        let bubbles = s.bubbles();
        assert_eq!(bubbles.iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Pomodoro, Bubble::CapsLock]);
        // Centred: the first goes right, the next left.
        assert_eq!(bubbles[0].1[0], x + w + BUBBLE_GAP);
        assert_eq!(bubbles[1].1[0], x - BUBBLE_GAP - h);
        s.open_bubble(Bubble::Pomodoro, &mut tx);
        assert_eq!((s.mode, s.tab), (Mode::Large, Tab::Pomodoro));
        assert!(s.bubbles().is_empty());

        // Against the left edge, both go right.
        let mut s = island(Config { position_mode: Position::TopLeft, ..Config::default() });
        s.set_caps_lock(true);
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        s.pomodoro.ends = Some(crate::date::wall() + 60.0);
        let [x, _, w, h] = s.rect();
        assert_eq!(s.bubbles().iter().map(|b| b.1[0]).collect::<Vec<_>>(), [x + w + BUBBLE_GAP, x + w + 2.0 * BUBBLE_GAP + h]);

        // Near the window's left edge, a centred Island's second bubble goes right too.
        let mut s = island(Config { island_x: 0.0, ..Config::default() });
        s.set_caps_lock(true);
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        s.pomodoro.ends = Some(crate::date::wall() + 60.0);
        assert!(s.bubbles().iter().all(|b| b.1[0] >= 0.0 && b.1[0] + b.1[2] <= s.placement.canvas_w));

        // A bubble that goes away under the pointer lets go of the hover.
        s.bubble_hovered = Some(Bubble::CapsLock);
        s.set_over(2, true, &mut tx);
        s.set_caps_lock(false);
        s.poll(1.0, &mut tx);
        assert!(!s.hovered);

        // With info shown when idle, hovering a bubble still leaves the Island compact.
        let mut s = island(Config { show_info_idle: true, ..Config::default() });
        s.pomodoro.ends = Some(crate::date::wall() + 60.0);
        s.set_caps_lock(true);
        s.bubble_hovered = Some(Bubble::CapsLock);
        s.set_over(2, true, &mut tx);
        assert_ne!(s.mode, Mode::Large);
        assert_eq!(s.bubbles().len(), 1);
    }

    #[test]
    fn pressing_the_call_timer_opens_its_controls() {
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        s.calls_set(Some(crate::calls::App::Zoom), None, std::time::Instant::now());
        assert!(!s.hidden());
        assert_eq!(s.activities(), [Bubble::Call]);
        s.toggle(&mut Tx::default());
        assert_eq!((s.mode, s.tab), (Mode::Large, Tab::Call));
        s.calls_set(None, None, std::time::Instant::now());
        assert!(s.activities().is_empty());
    }

    #[test]
    fn a_discord_call_and_working_agents_are_live_activities() {
        let mut s = island(Config { hide_inactive: true, discord_id: "1".into(), discord_secret: "s".into(), ..Config::default() });
        let mut tx = Tx::default();
        assert!(s.hidden());
        let member = |speaking| crate::discord::Member { id: "1".into(), name: "Ada".into(), avatar: None, speaking, muted: false, deafened: false };
        let call = |speaking, mute| Ok(crate::discord::Voice { channel: Some(crate::discord::Channel { id: "c".into(), name: "General".into(), members: vec![member(speaking)] }), mute, deaf: false });
        s.discord_set(call(false, false));
        assert!(!s.hidden(), "a call shows even when the Island hides");
        assert!(s.live().unwrap().ends_with(" · General"));
        let since = s.discord.since;
        s.discord_set(call(true, false));
        assert!(s.live().unwrap().ends_with(" · Ada"), "the speaker shows");
        assert_eq!(s.discord.since, since);
        assert_eq!(tabs::call_live(&s).map(|l| l.key), Some("call-speaking"));
        s.discord_set(call(true, true));
        assert_eq!(tabs::call_live(&s).map(|l| l.key), Some("call-muted"));
        s.discord_set(Ok(crate::discord::Voice { deaf: true, ..call(true, true).unwrap() }));
        assert_eq!(tabs::call_live(&s).map(|l| l.key), Some("call-deaf"));

        let session = |key: &str, working| crate::agents::Session { key: key.into(), agent: "claude".into(), working, ..Default::default() };
        s.agents.sessions = vec![session("a", false)];
        assert_eq!(s.activities(), [Bubble::Call], "an idle agent isn't live");
        s.agents.sessions = vec![session("a", true), session("b", true)];
        assert_eq!(s.activities(), [Bubble::Call, Bubble::Agents]);
        assert_eq!(tabs::agents_live(&s).map(|l| l.label).as_deref(), Some("2 agents"));
        s.agents.requests = vec![crate::agents::Request { key: "r".into(), session: "a".into(), ..Default::default() }];
        assert_eq!(tabs::agents_live(&s).map(|l| l.label).as_deref(), Some("Needs you"));
        // The call takes the glance, the agents a bubble; a press on it opens their tab.
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Agents]);
        s.open_bubble(Bubble::Agents, &mut tx);
        assert_eq!((s.mode, s.tab), (Mode::Large, Tab::Agents));

        // Leaving the call ends it.
        s.discord_set(Ok(crate::discord::Voice { channel: None, mute: false, deaf: false }));
        assert_eq!(s.activities(), [Bubble::Agents]);
        // A hidden tab stops the polls that would end its activity, so the activity goes with it.
        s.cfg.hidden_tabs.push(Tab::Agents);
        assert!(s.activities().is_empty());
        assert_eq!(tabs::clip("Carol", 3), "Ca…");
        assert_eq!(tabs::clip("Ünïcødé", 0), "…");
    }

    #[test]
    fn builds_are_live_activities_until_quiet() {
        use crate::builds::{Build, State};
        let mut s = island(Config { hide_inactive: true, quiet_fullscreen: true, ..Config::default() });
        let mut tx = Tx::default();
        assert!(s.set_builds(vec![Build::new(7, "App", State::Running(Some(42)))]));
        assert!(!s.set_builds(s.builds.clone()), "no change, no redraw");
        assert!(!s.hidden(), "a build shows even when the Island hides");
        assert_eq!((s.activities(), s.live().as_deref()), (vec![Bubble::Build(7)], Some("42% · App")));
        s.set_builds(vec![Build::new(7, "App", State::Failed), Build::new(9, "Site", State::Running(None))]);
        assert_eq!(s.live().as_deref(), Some("Failed · App"));
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Build(9)], "each build has its own activity");
        s.set_fullscreen(true);
        assert!(s.activities().is_empty(), "quiet holds builds back, as it does downloads");
        s.set_fullscreen(false);
        s.open_bubble(Bubble::Build(9), &mut tx);
        assert_eq!(s.mode, Mode::Large);
        s.set_mode(Mode::Still);
        assert!(s.set_builds(Vec::new()) && s.hidden());
    }

    #[test]
    fn plugins_show_live_activities() {
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        let mut tx = Tx::default();
        let mut p = crate::plugins::Plugin::load("timer.lua".into(), None, include_str!("../plugins/example.lua"), None);
        s.plugins.list = vec![crate::plugins::Plugin::load("other.lua".into(), None, "return { view = function() return '' end }", None)];
        assert!(s.hidden());
        p.press_key("start");
        s.plugins.list.push(p);
        assert_eq!(s.activities(), [Bubble::Plugin(1)]);
        assert!(!s.hidden(), "a plugin's activity shows even when the Island hides");
        assert!(s.live().is_some_and(|l| l.contains(':')), "the timer's time takes the glance");
        // Beside a track it takes a bubble, and a press opens its plugin.
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Plugin(1)]);
        s.open_bubble(Bubble::Plugin(1), &mut tx);
        assert_eq!((s.mode, s.tab, s.plugins.open), (Mode::Large, Tab::Plugins, 1));
        // A hidden Plugins tab stops their ticks, so their activities go with it.
        s.cfg.hidden_tabs.push(Tab::Plugins);
        assert!(s.activities().is_empty());
    }

    #[test]
    fn a_screenshot_can_be_opened_with_the_keyboard_or_assistive_action() {
        use rune::accesskit::Action;

        for key in [None, Some(Key::Enter), Some(Key::Text(" ".into()))] {
            let mut s = island(Config { screenshot_alerts: true, ..Config::default() });
            // The opener refuses executable paths, so activation never launches a desktop app.
            s.screenshot_saved("Screenshot.exe".into(), std::time::SystemTime::now(), None, &mut Tx::default());
            let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
            rt.set_full_keyboard_access(true);
            rt.frame(0.0);
            assert!(rt.a11y_json().contains("Open screenshot"));
            assert!(rt.accessibility_action("open-screenshot", Action::Focus, None));
            rt.frame(0.0);
            match key {
                Some(key) => { rt.key(KeyEvent { key, mods: rune::Mods::default() }); }
                None => assert!(rt.accessibility_action("open-screenshot", Action::Click, None)),
            }
            rt.frame(0.0);
            assert!(rt.state.screenshots.shown.is_none());
            assert_eq!((rt.state.alert(), rt.state.mode), (None, rt.state.rest()));
        }
    }

    #[test]
    fn a_screenshot_waits_behind_a_camera_alert() {
        let mut s = island(Config { screenshot_alerts: true, ..Config::default() });
        let mut tx = Tx::default();
        s.show_alert(Alert::Camera, 3.0, &[]);
        assert!(s.screenshot_saved("Screenshot.png".into(), std::time::SystemTime::now(), None, &mut tx));
        assert_eq!(s.alert(), Some(Alert::Camera));
    }

    #[test]
    fn a_saved_screenshot_alerts_and_a_click_opens_it() {
        assert_eq!(Config::default().screenshot_alerts, cfg!(not(target_os = "macos")), "off on macOS only, where watching the Desktop asks for permission");
        let mut s = island(Config { hide_inactive: true, screenshot_alerts: true, ..Config::default() });
        let mut tx = Tx::default();
        let shot = std::env::temp_dir().join("ripple-no-such-folder").join("Screenshot.png");
        let now = std::time::SystemTime::now();
        assert!(s.screenshot_saved(shot.clone(), now, None, &mut tx));
        assert_eq!((s.alert(), s.alert_label(Alert::Screenshot).as_str(), s.mode), (Some(Alert::Screenshot), "Screenshot", Mode::Quick));
        assert!(!s.hidden(), "it shows even when the Island hides");
        assert_eq!(s.take_screenshot_alert().as_ref(), Some(&shot));
        assert_eq!((s.alert(), s.mode), (None, Mode::Still), "opened, the alert ends rather than Large opening");
        assert!(s.take_screenshot_alert().is_none(), "nothing left to open: a click opens Large again");

        // Unopened, it ends by itself.
        s.screenshot_saved(shot.clone(), now, None, &mut tx);
        s.poll(5.0, &mut tx);
        assert_eq!((s.alert(), s.mode), (None, Mode::Still));
        assert!(s.take_screenshot_alert().is_none());

        // Ripple's own Screen Text capture, which the Snipping Tool may save too, shows none.
        s.screenshots.taking();
        s.screenshots.taken(true);
        assert_eq!(s.screenshot_saved(shot.clone(), std::time::SystemTime::now(), None, &mut tx), !cfg!(windows));
        s.screenshots.taking();
        s.screenshots.taken(false);
        assert!(s.screenshot_saved(shot.clone(), std::time::SystemTime::now(), None, &mut tx), "canceled or failed captures never suppress an alert");
        // Nor does one while the user is in Large, or with the alerts off.
        let mut s = island(Config { screenshot_alerts: true, ..Config::default() });
        s.open_by_hand(Tab::Overview);
        assert!(s.large_open() && !s.screenshot_saved(shot.clone(), now, None, &mut tx));
        let mut s = island(Config { screenshot_alerts: false, ..Config::default() });
        assert!(!s.screenshot_saved(shot, now, None, &mut tx));
    }

    #[test]
    fn fps_alone_keeps_foreground_monitoring_awake_on_supported_platforms() {
        let mut cfg = Config::default();
        cfg.screen_time = false;
        cfg.hide_apps.clear();
        assert!(!needs_front(&cfg));
        cfg.fps_counter = true;
        assert_eq!(needs_front(&cfg), cfg!(any(windows, target_os = "linux")));
        cfg.fps_counter = false;
        assert!(!needs_front(&cfg));
    }

    #[test]
    fn the_fps_counter_shows_the_games_rate_within_the_full_screen_rules() {
        use crate::fps::Rate;
        let rate = Some(Rate { fps: 144, low: Some(97) });
        assert!(!Config::default().fps_counter, "off until the user turns it on");
        let mut s = island(Config::default());
        assert!(!s.set_fps(rate), "off: a stray reading shows nothing");
        s.cfg.fps_counter = true;
        assert!(s.set_fps(rate) && !s.set_fps(rate));
        assert_eq!(s.live().as_deref(), Some("144 fps · 1% 97"));
        // Beside a track it takes a bubble.
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut Tx::default());
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Fps]);
        // A full screen game the Island hides for stays clear of it.
        s.cfg.fullscreen = FullscreenRule::Hidden;
        s.set_fullscreen(true);
        assert!(s.activities().is_empty());
        s.cfg.fullscreen = FullscreenRule::NoChange;
        assert_eq!(s.activities(), [Bubble::Fps]);
        // Quiet hours hold it back, as they do downloads.
        s.cfg.quiet_hours = true;
        (s.cfg.quiet_from, s.cfg.quiet_to) = (0, 24);
        assert!(s.activities().is_empty());
        s.cfg.quiet_hours = false;
        assert!(s.set_fps(None) && s.activities().is_empty(), "the game stopped presenting");
    }

    #[test]
    fn a_vpn_alerts_with_its_country_then_shows_its_exit_as_a_live_activity() {
        assert!(!Config::default().vpn_alerts, "off until the user opts in: it sends the exit IP to a lookup");
        let mut s = island(Config { hide_inactive: true, vpn_alerts: true, ..Config::default() });
        let mut tx = Tx::default();
        let exit = |code: &str, country: &str| Some(crate::vpn::Exit { ip: "185.65.135.1".into(), country: country.into(), code: code.into() });
        assert!(s.set_vpn(exit("SE", "Sweden"), &mut tx));
        assert!(!s.set_vpn(exit("SE", "Sweden"), &mut tx), "no change, no alert");
        assert_eq!((s.alert(), s.alert_label(Alert::Vpn), s.mode), (Some(Alert::Vpn), "Sweden".into(), Mode::Quick));
        s.poll(4.0, &mut tx);
        assert_eq!((s.alert(), s.mode), (None, Mode::Still));
        assert!(!s.hidden(), "a VPN shows even when the Island hides");
        assert_eq!(s.live().as_deref(), Some("SE 185.65.135.1"));
        // Beside a track it takes a bubble.
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Vpn]);
        // Another exit alerts again; dropping says so and ends the activity.
        assert!(s.set_vpn(exit("NL", "The Netherlands of a long name"), &mut tx));
        assert_eq!(s.alert_label(Alert::Vpn), "The Netherla…");
        assert!(s.set_vpn(None, &mut tx));
        assert_eq!((s.alert(), s.activities()), (Some(Alert::VpnOff), vec![]));

        // Off in Settings: no alert, no activity.
        let mut s = island(Config::default());
        assert!(!s.set_vpn(exit("SE", "Sweden"), &mut tx));
        assert_eq!((s.alert(), s.activities()), (None, vec![]));
    }

    #[test]
    fn a_download_shows_in_the_glance_or_beside_a_track() {
        let mut s = island(Config { hide_inactive: true, ..Config::default() });
        let mut tx = Tx::default();
        assert!(s.hidden());
        let p = |fraction, done| Some(crate::downloads::Progress { fraction, count: 1, done });
        assert!(s.set_download(p(Some(0.5), false), &mut tx));
        assert!(!s.set_download(s.download, &mut tx), "no change, no redraw");
        assert!(s.set_download(None, &mut tx) && s.download.is_none(), "gone with no file: cancelled, no tick");
        assert!(!s.set_download(p(Some(1.0), true), &mut tx), "a finish the Island never saw running stays quiet");
        s.set_download(p(Some(0.95), false), &mut tx);
        assert!(!s.hidden(), "a download shows even when the Island hides");
        assert!(s.bubbles().is_empty());
        s.set_track(Some(Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
        assert_eq!(s.bubbles().iter().map(|b| b.0).collect::<Vec<_>>(), [Bubble::Download]);
        // Finished, its file there: it stays full, with its tick, until the moment is up.
        assert!(s.set_download(p(Some(1.0), true), &mut tx));
        assert_eq!((s.download.map(|d| d.percent()), s.download_done.is_some()), (Some(100.0), true));
        assert!(!s.set_download(None, &mut tx));
        s.poll(DOWNLOAD_DONE + 1.0, &mut tx);
        assert_eq!((s.download, s.download_done), (None, None));
        assert!(s.bubbles().is_empty());
        // A download with no known percent just goes.
        s.set_download(p(None, false), &mut tx);
        s.set_download(None, &mut tx);
        assert_eq!(s.download, None);
    }

    #[test]
    fn notch_mode_sizes_around_the_notch() {
        let mut s = island(Config { standby: false, ..Config::default() });
        s.mode = Mode::Large;
        // Short enough that the display's height doesn't cap it.
        s.cfg.dashboard.truncate(1);
        let large = s.size();
        // Notch Mode's Large Island grows by what the notch hides.
        s.cfg.notch_mode = true;
        assert!(s.size().0 == large.0 && s.size().1 > large.1);
        // The compact notch glance fits its wider half on each side of the notch.
        s.mode = Mode::Quick;
        s.time = "9:41".into();
        s.percent = Some(100);
        let quick = s.size().0;
        s.show_alert(Alert::Microphone, 1.0, &[]);
        assert!(s.size().0 > quick, "a longer alert label widens it");
        s.cfg.notch_auto_size = false;
        let fixed = s.size().0;
        s.timed.clear();
        assert_eq!(s.size().0, fixed, "without auto size the width stays put");
        // Mini notch keeps the notch height but drops the notch gap and the Large inset.
        s.cfg.notch_mini = true;
        assert_eq!(s.size().1, island(Config { notch_mode: true, ..Config::default() }).size().1);
        s.mode = Mode::Large;
        assert_eq!(s.size(), large);
    }

    #[test]
    fn the_dock_fits_the_canvas_with_every_tab_visible() {
        let t3 = crate::config::T3Device { name: "t".into(), url: "u".into(), token: "t".into(), detected: false };
        let mut s = island(Config { hidden_tabs: Vec::new(), t3_devices: vec![t3], discord_id: "1".into(), discord_secret: "s".into(), obsidian_vault: "/vault".into(), ..Config::default() });
        s.mode = Mode::Large;
        s.calls_set(Some(crate::calls::App::Zoom), None, std::time::Instant::now());
        assert_eq!(s.visible_tabs().len(), Tab::ALL.len());
        let [x, _, w, _] = s.dock_rect().unwrap();
        assert!(x >= 4.0 && x + w <= s.placement.canvas_w - 4.0, "dock spans {x}..{}", x + w);
    }

    #[test]
    fn crossing_from_the_island_to_its_dock_keeps_it_large() {
        let mut s = island(Config { standby: false, ..Config::default() });
        let mut tx = Tx::default();
        s.hover(true, &mut tx);
        s.toggle(&mut tx);
        assert!(s.dock_rect().is_some());
        // Leaving the Island and entering the dock arrive together, in either order.
        s.hover(false, &mut tx);
        s.hover_dock(true, &mut tx);
        s.poll(0.0, &mut tx);
        assert_eq!(s.mode, Mode::Large);
        s.hover_dock(false, &mut tx);
        s.poll(0.1, &mut tx);
        assert_eq!(s.mode, Mode::Still);
        assert!(s.dock_rect().is_none());
        // Under the Island at the top of the display, over it at the bottom.
        s.mode = Mode::Large;
        let ([_, iy, _, ih], [_, dy, _, dh]) = (s.rect(), s.dock_rect().unwrap());
        assert_eq!(dy, iy + ih);
        s.placement = Placement::of(&Config { position_mode: Position::BottomCenter, ..Config::default() }, (1920.0, 1080.0));
        let ([_, iy, _, _], [_, dy, _, dh2]) = (s.rect(), s.dock_rect().unwrap());
        assert_eq!((dy + dh2, dh2), (iy, dh));
    }

    #[test]
    fn a_file_drag_opens_the_shelf_and_a_drop_stashes_it() {
        let s = island(Config { standby: false, shelf: vec!["/b".into()], ..Config::default() });
        let [left, top, w, h] = s.rect();
        let at = Some((left + w / 2.0, top + h / 2.0));
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        rt.drag_files(vec!["/a".into(), "/b".into()], at);
        rt.frame(1.0 / 60.0);
        assert_eq!((rt.state.mode, rt.state.tab, rt.state.shelf.dropping), (Mode::Large, Tab::Shelf, true));
        rt.drop_files(vec!["/a".into(), "/b".into()], at);
        rt.frame(2.0 / 60.0);
        assert_eq!((rt.state.mode, rt.state.shelf.dropping), (Mode::Large, false));
        assert_eq!(rt.state.store.get().shelf, [std::path::PathBuf::from("/a"), "/b".into()]);
        // A drag that leaves without dropping lets the Island rest.
        rt.drag_files(vec!["/c".into()], at);
        rt.frame(3.0 / 60.0);
        rt.drag_files_leave();
        rt.frame(4.0 / 60.0);
        assert_eq!(rt.state.mode, Mode::Still);
    }

    #[test]
    fn a_drop_forgets_the_sync_record_only_of_files_new_to_the_shelf() {
        let rec = |p: &str| crate::config::ShelfSynced { remote: format!("Ripple Shelf/{p}"), path: p.into(), ..Default::default() };
        let mut sync = crate::config::SyncSettings::default();
        sync.shelf.record = vec![rec("/on"), rec("/off")];
        let mut s = island(Config { standby: false, shelf: vec!["/on".into()], sync, ..Config::default() });
        // /on moves up and stays paired, so an edit goes over its copy; /off, back on, is a new file.
        s.drop_files(&["/off".into(), "/on".into()], &mut Tx::default());
        assert_eq!(s.cfg.shelf, [std::path::PathBuf::from("/off"), "/on".into()]);
        assert_eq!(s.cfg.sync.shelf.record, [rec("/on")]);
    }

    #[test]
    fn a_desktop_drag_opens_the_shelf_until_it_ends_elsewhere() {
        let mut s = island(Config { standby: false, ..Config::default() });
        s.desktop_drag(true);
        assert_eq!((s.mode, s.tab), (Mode::Large, Tab::Shelf));
        // Passing over the Island and off again keeps it open while the drag goes on.
        s.drop_hover(true, &mut Tx::default());
        s.drop_hover(false, &mut Tx::default());
        assert_eq!(s.mode, Mode::Large);
        s.desktop_drag(false);
        assert_eq!(s.mode, Mode::Still);
        // Ending over the Island, even under the pointer, waits for the drop, then a leave rests it.
        s.desktop_drag(true);
        s.hover(true, &mut Tx::default());
        s.drop_hover(true, &mut Tx::default());
        s.desktop_drag(false);
        assert_eq!(s.mode, Mode::Large);
        s.hover(false, &mut Tx::default());
        s.drop_hover(false, &mut Tx::default());
        assert_eq!(s.mode, Mode::Still);
        // A drop on the Shelf keeps it open after the drag ends.
        s.desktop_drag(true);
        s.drop_files(&["/a".into()], &mut Tx::default());
        s.desktop_drag(false);
        assert_eq!(s.mode, Mode::Large);
        // A hidden Shelf doesn't open.
        let mut s = island(Config { standby: false, hidden_tabs: vec![Tab::Shelf], ..Config::default() });
        s.desktop_drag(true);
        assert_eq!(s.mode, Mode::Still);
    }

    #[test]
    fn tabs_with_nothing_to_show_stay_out_of_the_dock() {
        let mut s = island(Config { hidden_tabs: Vec::new(), default_tab: Tab::Limits, ..Config::default() });
        assert!(!s.visible_tabs().contains(&Tab::T3), "T3 Code waits for a device");
        assert_eq!(s.first_tab(), Tab::Limits, "AI Limits shows until a look finds no agent");
        s.limits.usage = Some(Vec::new());
        assert!(!s.visible_tabs().contains(&Tab::Limits));
        assert_eq!(s.first_tab(), s.cfg.tab_order[0], "a hidden starred tab falls back to the first one shown");
    }

    #[test]
    fn large_opens_on_the_starred_tab_unless_turned_off() {
        let mut s = island(Config { default_tab: Tab::Search, ..Config::default() });
        s.tab = Tab::Assistant;
        s.set_mode(Mode::Large);
        assert_eq!(s.tab, Tab::Search);
        s.cfg.open_default_tab = false;
        s.set_mode(Mode::Quick);
        s.tab = Tab::Assistant;
        s.set_mode(Mode::Large);
        assert_eq!(s.tab, Tab::Assistant);
    }

    #[test]
    fn tabs_move_within_the_visible_ones() {
        let mut s = island(Config { hidden_tabs: vec![Tab::Search], default_tab: Tab::Overview, ..Config::default() });
        assert_eq!(s.tab, Tab::Overview);
        s.move_tab(-1);
        assert_eq!(s.tab, Tab::Overview);
        s.move_tab(1);
        assert_eq!(s.tab, Tab::Workflows);
    }

    #[test]
    fn arrows_switch_tabs_even_while_typing_in_the_search_field() {
        let mut s = island(Config { default_tab: Tab::Search, ..Config::default() });
        s.mode = Mode::Large;
        s.finder.field.focused = true;
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        rt.key(KeyEvent { key: Key::Text("a".into()), mods: rune::Mods::default() });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.finder.field.text, "a");
        rt.key(KeyEvent { key: Key::Right, mods: rune::Mods::default() });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.tab, Tab::Workflows);
    }

    #[test]
    fn one_long_swipe_changes_tab_once_and_a_new_one_again() {
        // Workflows scrolls, and a scroll view takes a wheel before the Island's handler, so skip
        // it: the swipe is about the gesture, not about which tab happens to have a scroller.
        let mut s = island(Config { hidden_tabs: vec![Tab::Workflows], default_tab: Tab::Overview, ..Config::default() });
        s.mode = Mode::Large;
        let [left, top, w, _] = s.rect();
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let swipe = |rt: &mut rune::Runtime<Island>| for i in 0..90 {
            let phase = match i { 0 => rune::GesturePhase::Began, 89 => rune::GesturePhase::Ended, _ => rune::GesturePhase::Moved };
            rt.wheel_event(WheelEvent::new(-10.0, 0.0).at(left + w / 2.0, top + 10.0).precise(true).phase(phase));
            rt.frame(1.0 / 60.0);
        };
        // 1.5 s of fingers and momentum outlasts any fixed lock.
        swipe(&mut rt);
        assert_eq!(rt.state.tab, Tab::Search);
        rt.frame(0.3);
        swipe(&mut rt);
        assert_eq!(rt.state.tab, Tab::Assistant);
    }

    #[test]
    fn a_pause_within_one_swipe_does_not_change_tab_again() {
        let mut s = island(Config { hidden_tabs: vec![Tab::Workflows], default_tab: Tab::Overview, ..Config::default() });
        s.mode = Mode::Large;
        let [left, top, w, _] = s.rect();
        let at = |phase| WheelEvent::new(-10.0, 0.0).at(left + w / 2.0, top + 10.0).precise(true).phase(phase);
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        rt.wheel_event(at(rune::GesturePhase::Began));
        rt.frame(1.0 / 60.0);
        for _ in 0..5 {
            rt.wheel_event(at(rune::GesturePhase::Moved));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tab, Tab::Search);
        // The fingers stay down through the pause, so this is still one swipe.
        for _ in 0..20 { rt.frame(1.0 / 60.0); }
        for _ in 0..6 {
            rt.wheel_event(at(rune::GesturePhase::Moved));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.tab, Tab::Search);
    }

    #[test]
    fn the_wheel_scrolls_a_long_task_list() {
        let mut s = island(Config { tasks: (0..30).map(|i| crate::config::Item::new(format!("task {i}"))).collect(), ..Config::default() });
        s.mode = Mode::Large;
        s.set_tab(Tab::Tasks);
        let [left, top, w, h] = s.rect();
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        let first = format!("task-{}", rt.state.cfg.tasks[0].key);
        let before = rt.find(&first).unwrap().1;
        rt.wheel(left + w / 2.0, top + h / 2.0, -200.0);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let after = rt.find(&first).unwrap().1;
        assert!(after < before - 50.0, "task-0 stayed at {before} -> {after}");
    }

    #[test]
    fn a_swipe_over_a_scrolling_list_changes_tab() {
        let mut s = island(Config { tasks: (0..30).map(|i| crate::config::Item::new(format!("task {i}"))).collect(), ..Config::default() });
        s.mode = Mode::Large;
        s.set_tab(Tab::Tasks);
        let before = s.tab;
        let [left, top, w, h] = s.rect();
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        for _ in 0..60 { rt.frame(1.0 / 60.0); }
        for i in 0..10 {
            let phase = match i { 0 => rune::GesturePhase::Began, 9 => rune::GesturePhase::Ended, _ => rune::GesturePhase::Moved };
            rt.wheel_event(WheelEvent::new(-10.0, 0.0).at(left + w / 2.0, top + h / 2.0).precise(true).phase(phase));
            rt.frame(1.0 / 60.0);
        }
        assert_ne!(rt.state.tab, before);
    }

    #[test]
    fn choosing_from_a_t3_select_keeps_large_open() {
        let s = island(Config {
            standby: false,
            t3_devices: vec![crate::config::T3Device { name: "Laptop".into(), url: "http://127.0.0.1:3773".into(), token: "t".into(), detected: false }],
            ..Config::default()
        });
        let size = (s.placement.canvas_w, CANVAS.1);
        let mut rt = rune::Runtime::new(s, view, size, rune::Env { system_dark: true, scale: 1.0 });
        let mut t = 0.0;
        let mut step = |rt: &mut rune::Runtime<Island>, n: usize| for _ in 0..n {
            t += 1.0 / 60.0;
            rt.update(|s, tx| { s.poll(t, tx); });
            rt.frame(1.0 / 60.0);
        };
        let click = |rt: &mut rune::Runtime<Island>, step: &mut dyn FnMut(&mut rune::Runtime<Island>, usize), (x, y): (f32, f32)| {
            rt.pointer_move(x, y);
            step(rt, 2);
            rt.pointer_down(x, y);
            step(rt, 1);
            rt.pointer_up(x, y);
            step(rt, 30);
        };
        let [left, top, w, h] = rt.state.rect();
        rt.pointer_move(left + w / 2.0, top + h / 2.0);
        step(&mut rt, 2);
        let open_t3 = |rt: &mut rune::Runtime<Island>| rt.update(|s, _| {
            s.set_mode(Mode::Large);
            s.set_tab(Tab::T3);
            // Entering the tab starts a load; this stands in for its answer.
            s.t3.data = Some(crate::t3::Loaded {
                favorites: (0..12).map(|i| crate::t3::Favorite { instance_id: "claude".into(), model: format!("m{i}"), label: format!("Model {i}") }).collect(),
                runtime_mode: "full-access".into(),
                links: Vec::new(),
            });
        });
        open_t3(&mut rt);
        step(&mut rt, 60);
        let trigger = rt.find("t3-model-trigger").unwrap();
        click(&mut rt, &mut step, trigger);
        assert_eq!(rt.state.open_select, Some("model"));
        // The pointer stays over the Island after the menu closes: the Island stays open.
        let option = rt.find("option1").unwrap();
        click(&mut rt, &mut step, option);
        step(&mut rt, 300);
        assert_eq!((rt.state.open_select, rt.state.mode, rt.state.hovered), (None, Mode::Large, true));
        assert_eq!(rt.state.cfg.t3_model, "claude/m1");
        // Part of an option outside the Island: the pointer gets back to the Island before it rests.
        click(&mut rt, &mut step, trigger);
        let [lx, ly, lw, lh] = rt.state.rect();
        let option = (lx - 10.0, rt.find("option6").unwrap().1);
        assert!(rt.element_at(option.0, option.1).is_some_and(|p| p.path().contains("/option6")), "the menu hangs outside the Island");
        click(&mut rt, &mut step, option);
        assert_eq!(rt.state.cfg.t3_model, "claude/m6");
        rt.pointer_move(lx + lw / 2.0, ly + lh / 2.0);
        step(&mut rt, 300);
        assert_eq!((rt.state.mode, rt.state.hovered), (Mode::Large, true));
        // Leaving the Island before its hover returns lets it rest too.
        click(&mut rt, &mut step, trigger);
        let option = rt.find("option0").unwrap();
        click(&mut rt, &mut step, option);
        rt.pointer_move(lx + lw + 100.0, ly + lh / 2.0);
        step(&mut rt, 300);
        assert_eq!((rt.state.mode, rt.state.hovered), (Mode::Still, false));
        rt.pointer_move(left + w / 2.0, top + h / 2.0);
        step(&mut rt, 2);
        open_t3(&mut rt);
        step(&mut rt, 60);
        // A press outside the Island closes the menu, and the Island rests.
        click(&mut rt, &mut step, trigger);
        assert_eq!(rt.state.open_select, Some("model"));
        let outside = (lx + lw + 100.0, ly + lh / 2.0);
        let takes_click = |rt: &rune::Runtime<Island>| rt.hit_regions().iter().any(|&[l, t, r, b]| {
            (l..r).contains(&outside.0) && (t..b).contains(&outside.1)
        });
        assert!(takes_click(&rt), "outside press {outside:?} missing from overlay regions {:?}", rt.hit_regions());
        click(&mut rt, &mut step, outside);
        step(&mut rt, 120);
        assert_eq!((rt.state.open_select, rt.state.mode), (None, Mode::Still));
        assert!(!takes_click(&rt), "the overlay becomes click-through again");
    }

    #[test]
    fn the_shelf_menu_converts_from_a_submenu_and_keeps_large_open() {
        let mut s = island(Config { standby: false, shelf: vec!["/a.png".into()], ..Config::default() });
        (s.mode, s.tab) = (Mode::Large, Tab::Shelf);
        let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        let mut t = 0.0;
        let mut step = |rt: &mut rune::Runtime<Island>, n: usize| for _ in 0..n {
            t += 1.0 / 60.0;
            rt.update(|s, tx| { s.poll(t, tx); });
            rt.frame(1.0 / 60.0);
        };
        step(&mut rt, 60);
        let (x, y) = rt.find("shelf-/a.png").unwrap();
        rt.pointer_move(x, y);
        step(&mut rt, 2);
        rt.update(|s, _| { s.shelf.menu = Some(("/a.png".into(), rune::PointerPress { x, y })); s.open_select = Some("shelf") });
        step(&mut rt, 30);
        let row = |rt: &rune::Runtime<Island>, label: &str| {
            let e = rt.elements().into_iter().find(|e| e.label.as_deref() == Some(label) || e.text.as_deref() == Some(label)).unwrap_or_else(|| panic!("no {label}"));
            (e.rect[0] + e.rect[2] / 2.0, e.rect[1] + e.rect[3] / 2.0)
        };
        // Resting on the row opens the submenu; moving to another row closes it.
        let convert = row(&rt, "Convert To");
        rt.pointer_move(convert.0, convert.1);
        step(&mut rt, 60);
        assert_eq!(rt.state.open_select, Some(tabs::SHELF_CONVERT));
        let rename = row(&rt, "Rename…");
        rt.pointer_move(rename.0, rename.1);
        step(&mut rt, 60);
        assert_eq!(rt.state.open_select, Some("shelf"));
        rt.pointer_move(convert.0, convert.1);
        step(&mut rt, 60);
        // With the submenu open, a row of the menu that hangs outside the Island still counts as near it.
        let remove = row(&rt, "Remove from Shelf");
        let [_, top, _, h] = rt.state.rect();
        assert!(remove.1 > top + h, "the row hangs outside the Island");
        rt.update(|s, _| s.near_menu = false);
        rt.pointer_move(remove.0, remove.1);
        step(&mut rt, 1);
        assert_eq!((rt.state.open_select, rt.state.near_menu), (Some(tabs::SHELF_CONVERT), true));
        rt.pointer_move(convert.0, convert.1);
        step(&mut rt, 60);
        let jpeg = row(&rt, "JPEG");
        rt.pointer_move(jpeg.0, jpeg.1);
        step(&mut rt, 2);
        rt.pointer_down(jpeg.0, jpeg.1);
        step(&mut rt, 1);
        rt.pointer_up(jpeg.0, jpeg.1);
        step(&mut rt, 60);
        assert_eq!((rt.state.open_select, rt.state.mode), (None, Mode::Large));
    }

    #[test]
    fn glass_is_liquid_glass_or_nothing() {
        let materials = |glass: bool, mode: Mode| {
            let mut s = island(Config { glass, ..Config::default() });
            s.mode = mode;
            let mut rt = rune::Runtime::new(s, view, CANVAS, rune::Env { system_dark: true, scale: 1.0 });
            rt.frame(0.0);
            let fill = rt.elements().iter().find(|e| e.key.as_deref() == Some("island")).map(|e| e.fill.a);
            assert_eq!(fill, Some(1.0), "the Island colour stays as the fallback");
            rt.system_materials().len()
        };
        assert_eq!(materials(false, Mode::Large), 0, "off");
        assert_eq!(materials(true, Mode::Large) > 0, liquid_glass());
        assert_eq!(materials(true, Mode::Quick) > 0, liquid_glass());
    }
}
