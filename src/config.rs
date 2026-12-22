//! Everything the user can change, saved as one JSON value in Rune's prefs file
//! (`~/.config/Ripple/prefs.json`, `%APPDATA%\Ripple`, `~/Library/Application Support/Ripple`).

use std::sync::{Arc, Mutex};

use rune::{Color, Spring};
use rune::prefs::Prefs;
use rune::tok::{Family, TextStyle};
use rune_kit::syntax::{Syntax, SyntaxTheme};
use rune_kit::{Kit, PaletteSeed};
use serde::{Deserialize, Deserializer, Serialize};


/// Declares `Tab` and `Tab::ALL` from one list, in the default order.
macro_rules! tabs {
    ($($tab:ident = $id:literal),* $(,)?) => {
        /// Large Mode's tabs. The numbers are what `prefs.json` stores: never reuse one (3 was
        /// Now Playing, 7 was Settings).
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
        #[serde(into = "u8", try_from = "u8")]
        pub enum Tab { $($tab = $id),* }

        impl Tab {
            pub const ALL: [Tab; [$($id),*].len()] = [$(Tab::$tab),*];
        }
    };
}

tabs! {
    Overview = 2,
    Search = 0,
    Workflows = 1,
    Assistant = 4,
    Clipboard = 5,
    Tasks = 6,
    T3 = 8,
    Agents = 22,
    Notes = 9,
    Obsidian = 37,
    Stremflix = 10,
    Shelf = 11,
    System = 12,
    Calendar = 13,
    Limits = 14,
    Pomodoro = 16,
    Calculator = 17,
    Habits = 18,
    ScreenTime = 28,
    Stocks = 20,
    Discord = 25,
    Clocks = 21,
    Controls = 23,
    Colors = 24,
    ScreenText = 26,
    Translate = 27,
    Teleprompter = 29,
    Call = 36,
    Plugins = 15,
    Weather = 19,
}

impl Tab {

    pub fn name(self) -> &'static str {
        match self {
            Tab::Search => "Search",
            Tab::Workflows => "Workflows & QA",
            Tab::Overview => "Overview",
            Tab::Weather => "Weather",
            Tab::Assistant => "AI Assistant",
            Tab::Clipboard => "Clipboard",
            Tab::Tasks => "Tasks",
            Tab::T3 => "T3 Code",
            Tab::Agents => "Coding Agents",
            Tab::Notes => "Notes",
            Tab::Obsidian => "Obsidian",
            Tab::Stremflix => "Stremflix",
            Tab::Shelf => "Shelf",
            Tab::System => "System",
            Tab::Calendar => "Calendar",
            Tab::Limits => "AI Limits",
            Tab::Plugins => "Plugins",
            Tab::Pomodoro => "Pomodoro",
            Tab::Calculator => "Calculator",
            Tab::Habits => "Habits",
            Tab::ScreenTime => "Screen Time",
            Tab::Stocks => "Stocks",
            Tab::Discord => "Discord",
            Tab::Clocks => "World Clocks",
            Tab::Controls => "Controls",
            Tab::Colors => "Color Picker",
            Tab::ScreenText => "Screen Text",
            Tab::Translate => "Translate",
            Tab::Teleprompter => "Teleprompter",
            Tab::Call => "Call",
        }
    }
}

impl From<Tab> for u8 {
    fn from(tab: Tab) -> u8 { tab as u8 }
}

impl TryFrom<u8> for Tab {
    type Error = String;
    fn try_from(id: u8) -> Result<Tab, String> {
        Tab::ALL.into_iter().find(|t| *t as u8 == id).ok_or_else(|| format!("no tab {id}"))
    }
}

/// A setting stepped between two ends.
pub struct Steps { min: u16, max: u16, by: u16 }

pub const PROMPTER_SPEED: Steps = Steps { min: 40, max: 400, by: 10 };
pub const PROMPTER_SIZE: Steps = Steps { min: 16, max: 60, by: 4 };

impl Steps {
    /// `from` moved by `steps`, within the ends.
    pub fn step(&self, from: u16, steps: i32) -> u16 { (i32::from(from) + steps * i32::from(self.by)).clamp(self.min.into(), self.max.into()) as u16 }
}

/// A saved list of tab ids, without the ones this version no longer has.
fn known_tabs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Tab>, D::Error> {
    Ok(Vec::<u8>::deserialize(d)?.into_iter().filter_map(|id| Tab::try_from(id).ok()).collect())
}

fn known_tab<'de, D: Deserializer<'de>>(d: D) -> Result<Tab, D::Error> {
    Ok(Tab::try_from(u8::deserialize(d)?).unwrap_or(Config::default().default_tab))
}

/// Declares `Widget`, its names and `Widget::OWN` from one list, in the order the Overview's
/// edit drawer offers them.
macro_rules! widgets {
    ($($(#[$doc:meta])* $widget:ident = $name:literal),* $(,)?) => {
        /// What an Overview tile shows: a widget made for the dashboard, or a tab's own panel.
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
        #[serde(rename_all = "kebab-case")]
        pub enum Widget {
            $($(#[$doc])* $widget,)*
            Panel(Tab),
        }

        impl Widget {
            /// The widgets made for the dashboard, panels aside.
            pub const OWN: [Widget; [$($name),*].len()] = [$(Widget::$widget),*];

            pub fn name(self) -> &'static str {
                match self {
                    $(Widget::$widget => $name,)*
                    Widget::Panel(tab) => tab.name(),
                }
            }
        }
    };
}

widgets! {
    Clock = "Clock",
    Media = "Now Playing",
    Weather = "Weather",
    Battery = "Battery",
    /// Today's events and the tasks left.
    Today = "Today",
    /// Today as one timeline: the share gone, and its timed events and due tasks.
    Day = "Day Progress",
    /// A quote, a new one each day.
    Quote = "Quote of the Day",
    /// Glasses of water drunk today, against a goal.
    Water = "Water",
    /// GitHub and LeetCode contribution graphs, with streaks.
    Contributions = "Contributions",
    /// The Discord voice channel the user is in: who is there and who is speaking.
    Voice = "Discord Voice",
}

/// One Overview tile: its widget and its size in grid cells.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Tile {
    pub widget: Widget,
    /// Columns, of `Tile::COLS`.
    pub w: u8,
    /// Rows, up to `Tile::ROWS`.
    pub h: u8,
}

impl Tile {
    pub const COLS: u8 = 4;
    pub const ROWS: u8 = 6;

    /// Panels open full width and tall: they were drawn for the whole Island.
    pub fn new(widget: Widget) -> Tile {
        let (w, h) = match widget { Widget::Media => (4, 3), Widget::Panel(_) | Widget::Contributions => (4, 4), Widget::Quote => (4, 2), Widget::Day => (4, 2), _ => (2, 2) };
        Tile { widget, w, h }
    }

    pub fn sized(self, w: i32, h: i32) -> Tile {
        Tile { w: w.clamp(1, Tile::COLS.into()) as u8, h: h.clamp(1, Tile::ROWS.into()) as u8, ..self }
    }
}

/// A saved dashboard, without the tiles this version can't read (a removed tab's panel).
fn known_tiles<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Tile>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(tiles) => tiles.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
        _ => Config::default().dashboard,
    })
}

/// (value, label, Island colour, text colour). A theme is a preset for the two colours; they
/// stay editable afterwards.
pub const THEMES: [(&str, &str, &str, &str); 3] = [
    ("none", "Default", "#000000", "#FFFFFF"),
    ("sleek-black", "Sleek Black", "rgba(0, 0, 0, 0.64)", "rgba(255, 255, 255)"),
    ("win95", "Windows 95", "rgba(195, 195, 195)", "rgba(0, 0, 0)"),
];

/// An OpenAI-compatible chat completions service.
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub url: &'static str,
    pub model: &'static str,
    /// Empty for a server that takes no key (Ollama, LM Studio).
    pub key_hint: &'static str,
}

pub const PROVIDERS: [Provider; 5] = [
    Provider { id: "groq", label: "Groq", url: "https://api.groq.com/openai/v1", model: "llama-3.3-70b-versatile", key_hint: "gsk_..." },
    Provider { id: "openrouter", label: "OpenRouter", url: "https://openrouter.ai/api/v1", model: "meta-llama/llama-3.3-70b-instruct", key_hint: "sk-or-..." },
    Provider { id: "gemini", label: "Google Gemini", url: "https://generativelanguage.googleapis.com/v1beta/openai", model: "gemini-4-hydrogen", key_hint: "From Google AI Studio" },
    Provider { id: "ollama", label: "Ollama", url: "http://localhost:11434/v1", model: "llama3.2", key_hint: "" },
    Provider { id: "lmstudio", label: "LM Studio", url: "http://localhost:1234/v1", model: "local-model", key_hint: "" },
];

pub const SEARCH_ENGINES: [(&str, &str, &str); 5] = [
    ("google", "Google", "https://www.google.com/search?q="),
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q="),
    ("brave", "Brave Search", "https://search.brave.com/search?q="),
    ("bing", "Bing", "https://www.bing.com/search?q="),
    ("startpage", "Startpage", "https://www.startpage.com/do/search?q="),
];

/// A setting that is one of a fixed set: each value's id (what `prefs.json` stores) and label,
/// in the order Settings lists them. An unknown id reads as the default, so one bad value
/// doesn't refuse the whole file.
macro_rules! choice {
    ($(#[$doc:meta])* $name:ident, default $default:ident { $($(#[$vdoc:meta])* $variant:ident = $id:literal, $label:literal);* $(;)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum $name { $($(#[$vdoc])* $variant),* }

        impl $name {
            pub const ALL: [$name; [$($id),*].len()] = [$($name::$variant),*];
            pub fn id(self) -> &'static str { match self { $($name::$variant => $id),* } }
            pub fn label(self) -> &'static str { match self { $($name::$variant => $label),* } }
        }

        impl Default for $name {
            fn default() -> $name { $name::$default }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.serialize_str(self.id()) }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<$name, D::Error> {
                let id = String::deserialize(d)?;
                Ok($name::ALL.into_iter().find(|v| v.id() == id).unwrap_or_default())
            }
        }
    };
}

choice! {
    /// Where the Island sits on its display.
    Position, default Free {
        TopLeft = "top-left", "Top left";
        TopCenter = "top-center", "Top center";
        TopRight = "top-right", "Top right";
        BottomLeft = "bottom-left", "Bottom left";
        BottomCenter = "bottom-center", "Bottom center";
        BottomRight = "bottom-right", "Bottom right";
        Free = "free", "Free placement";
    }
}

choice! {
    /// What a resting Island does while an app is full screen.
    FullscreenRule, default NoChange {
        NoChange = "none", "No change";
        /// Rest in Quick.
        Standby = "standby", "Standby mode";
        /// Hide when inactive.
        Hidden = "hidden", "Hidden mode";
        /// Standby off: rest in Still.
        Still = "still", "Standby mode off";
    }
}

choice! {
    WeatherUnit, default Fahrenheit {
        Fahrenheit = "f", "Fahrenheit (°F)";
        Celsius = "c", "Celsius (°C)";
    }
}

choice! {
    /// A language Translate translates into; its label also names it to the model.
    Language, default English {
        Arabic = "ar", "Arabic";
        Chinese = "zh", "Chinese (Simplified)";
        Dutch = "nl", "Dutch";
        English = "en", "English";
        French = "fr", "French";
        German = "de", "German";
        Hindi = "hi", "Hindi";
        Italian = "it", "Italian";
        Japanese = "ja", "Japanese";
        Korean = "ko", "Korean";
        Polish = "pl", "Polish";
        Portuguese = "pt", "Portuguese";
        Russian = "ru", "Russian";
        Spanish = "es", "Spanish";
        Turkish = "tr", "Turkish";
        Ukrainian = "uk", "Ukrainian";
    }
}

/// An OAuth token for the user's Discord app, renewed with `refresh` before `expires` (Unix ms).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct DiscordToken {
    pub access: String,
    pub refresh: String,
    pub expires: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuickApp {
    pub name: String,
    pub launch: String,
}

/// A name without case and punctuation, to compare spellings ("Google Chrome", `google-chrome`).
pub fn plain(name: &str) -> String { name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() }

impl QuickApp {
    /// Whether its launch string passes the program arguments.
    pub fn has_args(&self) -> bool { !crate::command::parse_command(self.launch.trim()).1.is_empty() }

    /// Whether a window with these names (`platform::Front`) is this app's: one is the
    /// app's name or its program's, in any case and punctuation ("Google Chrome", `google-chrome`).
    pub fn owns(&self, window: &[String]) -> bool {
        let (program, args) = crate::command::parse_command(&self.launch);
        // With arguments the program may be another app's: a browser's web app, a game through Steam.
        let program = if args.is_empty() { program.rsplit('\\').next().unwrap_or_default() } else { "" };
        let ours = [self.name.as_str(), program].map(|n| { let n = n.to_lowercase(); plain(n.strip_suffix(".exe").unwrap_or(&n)) });
        window.iter().any(|name| {
            // A reverse-DNS class (org.gnome.Nautilus) also goes by its last part.
            let last = name.rsplit('.').next().filter(|_| !name.contains(char::is_whitespace)).unwrap_or_default();
            // A title often ends in the app's name: "film.mkv - VLC media player", "Chat | Microsoft Teams".
            let title = [" - ", " – ", " — ", " | "].iter().fold(name.as_str(), |t, sep| t.rsplit(sep).next().unwrap_or(t));
            [name, last, title].map(plain).iter().any(|n| !n.is_empty() && ours.contains(n))
        })
    }
}

/// A quick app on the Workflows tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Launcher {
    #[serde(flatten)]
    pub app: QuickApp,
    /// The title it shows under, with the others that have it; empty for none.
    #[serde(default)]
    pub group: String,
    /// The system-wide shortcut that opens it; empty for none.
    #[serde(default)]
    pub hotkey: String,
}

impl From<QuickApp> for Launcher {
    fn from(app: QuickApp) -> Launcher { Launcher { app, group: String::new(), hotkey: String::new() } }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub name: String,
    pub urls: Vec<String>,
}

/// A daily habit and the days it was done, as days since 1970-01-01, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Habit {
    pub name: String,
    pub done: Vec<i64>,
}

/// One T3 server (local or remote); `token` comes from `t3 auth session issue` on that machine.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(from = "SavedT3Device")]
pub struct T3Device {
    pub name: String,
    pub url: String,
    pub token: String,
    /// Found on this machine by `t3::detect_local`: the one whose loopback peer is checked
    /// where the OS can't say who owns a port, and whose removal turns detection off.
    pub detected: bool,
}

/// A device as saved, which may predate `detected`.
#[derive(Deserialize)]
struct SavedT3Device {
    name: String,
    url: String,
    token: String,
    #[serde(default)]
    detected: Option<bool>,
}

impl From<SavedT3Device> for T3Device {
    fn from(d: SavedT3Device) -> T3Device {
        // Saved before devices said they were detected: the detected one had this name.
        let detected = d.detected.unwrap_or(d.name == crate::t3::LOCAL_NAME);
        T3Device { name: d.name, url: d.url, token: d.token, detected }
    }
}

impl T3Device {
    pub fn label(&self) -> &str {
        if self.name.is_empty() { &self.url } else { &self.name }
    }
}

/// A note, a task or an event, and what the server had for it at the last sync.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "ItemFile")]
pub struct Item {
    pub text: String,
    /// Tells items apart while a sync runs in the background.
    pub key: u64,
    pub remote: Option<Remote>,
}

/// The remote identifier, ETag and text at the last sync.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Remote {
    pub id: String,
    pub etag: String,
    pub text: String,
}

/// Notes and tasks were plain strings before Nextcloud sync.
#[derive(Deserialize)]
#[serde(untagged)]
enum ItemFile {
    Text(String),
    Item { text: String, #[serde(default)] key: u64, #[serde(default)] remote: Option<Remote> },
}

impl From<ItemFile> for Item {
    fn from(f: ItemFile) -> Item {
        match f {
            ItemFile::Text(text) => Item::new(text),
            ItemFile::Item { text, key, remote } => Item { key: if key == 0 { Item::new_key() } else { key }, text, remote },
        }
    }
}

impl Item {
    pub fn new(text: impl Into<String>) -> Item { Item { text: text.into(), key: Item::new_key(), remote: None } }

    fn new_key() -> u64 {
        getrandom::u64().ok().filter(|k| *k != 0)
            .unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64 | 1))
    }
}

/// A pinned clipboard item: a text, or an image saved as `clipboard/<name>` beside prefs.json.
/// Pins were plain texts before images could be pinned.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Pin {
    Text(String),
    Image { image: String },
}

/// The Nextcloud account Notes, Tasks, Calendar events and the Shelf sync with.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Nextcloud {
    /// The server, e.g. `https://cloud.example.com`; empty turns sync off.
    pub url: String,
    pub user: String,
    /// An app password, from Nextcloud's Settings → Security.
    pub password: String,
    /// The Tasks list's name; empty picks the first list that holds tasks.
    pub list: String,
    /// The calendar Calendar events sync with; empty picks the first that holds events.
    pub calendar: String,
    /// The Nextcloud Files folder the Shelf syncs with; empty means `Ripple Shelf`.
    pub shelf_folder: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Account {
    Nextcloud(Nextcloud),
    Google(crate::sync::google::Google),
}

/// Account slots are stable. Slot zero is the original Nextcloud account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Binding {
    pub account: usize,
    pub synced_with: String,
    pub pending: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShelfBinding {
    pub account: usize,
    pub synced_with: String,
    // Records absent from the local Shelf are pending removals.
    pub record: Vec<ShelfSynced>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSettings {
    pub notes: Binding,
    pub tasks: Binding,
    pub calendar: Binding,
    pub shelf: ShelfBinding,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct LegacySync {
    #[serde(flatten)]
    credentials: Nextcloud,
    synced_with: String,
    deleted_notes: Vec<String>,
    done_tasks: Vec<String>,
    deleted_events: Vec<String>,
    shelf_record: Vec<ShelfSynced>,
}

/// Keep ordinary Shelf paths as JSON strings. A non-Unicode path needs its native bytes
/// or UTF-16 units: replacing characters can point at a different file.
mod saved_path {
    use std::borrow::Cow;
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Saved<'a> {
        Text(Cow<'a, str>),
        Native(Cow<'a, OsStr>),
    }

    impl<'a> Saved<'a> {
        fn of(path: &'a Path) -> Self {
            match path.to_str() {
                Some(text) => Self::Text(text.into()),
                None => Self::Native(path.as_os_str().into()),
            }
        }

        fn path(self) -> PathBuf {
            match self {
                Self::Text(text) => text.into_owned().into(),
                Self::Native(name) => name.into_owned().into(),
            }
        }
    }

    pub fn serialize<S: Serializer>(path: &Path, s: S) -> Result<S::Ok, S::Error> { Saved::of(path).serialize(s) }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> { Saved::deserialize(d).map(Saved::path) }

    pub mod list {
        use super::*;

        pub fn serialize<S: Serializer>(paths: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(paths.iter().map(|p| Saved::of(p)))
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
            Ok(Vec::<Saved>::deserialize(d)?.into_iter().map(Saved::path).collect())
        }
    }
}

/// A Shelf file and the remote file it synced with.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShelfSynced {
    /// Opaque file ID for stores that allow several files at the same path.
    pub id: String,
    /// Nextcloud path or Drive display name. Drive names need not be unique.
    pub remote: String,
    #[serde(with = "saved_path")]
    pub path: std::path::PathBuf,
    /// The Shelf file's size and modified time (ms since 1970) when it last synced; others mean it changed since.
    pub size: u64,
    pub modified: u64,
    /// The Nextcloud ETag or Drive MD5 checksum at the last sync. A different value means it changed
    /// there since. Empty (records saved before ETags were kept): a size there other than `size` means it changed.
    pub etag: String,
}

impl Nextcloud {
    pub fn account(&self) -> String { format!("{}@{}", self.user.trim(), self.url.trim().trim_end_matches('/')) }
    pub fn enabled(&self) -> bool { !self.url.trim().is_empty() && !self.user.trim().is_empty() }
    /// The Shelf folder's path in Nextcloud Files; `.` and `..` parts are dropped, so it never names the root.
    pub fn shelf_folder(&self) -> String {
        let f = self.shelf_folder.split('/').map(str::trim).filter(|p| !matches!(*p, "" | "." | "..")).collect::<Vec<_>>().join("/");
        if f.is_empty() { "Ripple Shelf".into() } else { f }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(deserialize_with = "known_tabs")]
    pub tab_order: Vec<Tab>,
    #[serde(deserialize_with = "known_tabs")]
    pub hidden_tabs: Vec<Tab>,
    #[serde(deserialize_with = "known_tab")]
    pub default_tab: Tab,
    /// Large Mode opens on the starred tab each time, not the last one used.
    pub open_default_tab: bool,
    /// The Overview tab's tiles, in order.
    #[serde(deserialize_with = "known_tiles")]
    pub dashboard: Vec<Tile>,
    /// Seconds Large Mode stays open after the pointer leaves, once its tab was changed.
    pub tab_linger: f32,
    /// Large Mode closes once the pointer leaves the Island. Off, it stays open until a click or the shortcut closes it.
    pub close_on_leave: bool,
    /// Points around the open Island the pointer may cross without leaving it.
    pub safe_zone: f32,
    pub battery_alerts: bool,
    /// An alert when a VPN connects or drops, and its exit country and IP as a live activity. Off by
    /// default: it sends the exit IP to a lookup service, so the user opts in.
    pub vpn_alerts: bool,
    /// The user's own service for a VPN's exit IP and country; empty for ipinfo.io, which also
    /// stands in when this one fails (Settings says so).
    pub vpn_lookup: String,
    /// An alert when the OS's own tool saves a screenshot; a click opens it. Off by default on
    /// macOS only: watching its screenshot folder (the Desktop) asks for permission there.
    pub screenshot_alerts: bool,
    /// The game in front's frames per second and 1% low as a live activity (Windows, Linux X11).
    /// Off by default: on Windows it runs a trace session, which takes extra rights.
    pub fps_counter: bool,
    /// Other apps' desktop notifications shown as alerts, a code in one with a Copy button (Linux).
    pub mirror_notifications: bool,
    /// 20-20-20: every 20 minutes, look 20 feet away for 20 seconds.
    pub eye_breaks: bool,
    /// A reminder to get up once an hour.
    pub hourly_breaks: bool,
    /// Seconds between readings while System is open, including its Overview panel.
    pub hardware_refresh: f32,
    pub island_border: bool,
    /// The Island, its dock and bubbles are Liquid Glass. macOS 26 only (`island::liquid_glass`).
    pub glass: bool,
    /// The Island and its panels overshoot and settle as they open, close and change. Off, they
    /// take as long and stop without overshoot (`Config::spring`).
    pub bounce: bool,
    /// The Island's size, in percent (80-200).
    pub island_scale: f32,
    /// The Island colour's opacity in percent, compact and open (Large).
    pub compact_opacity: f32,
    pub large_opacity: f32,
    pub standby: bool,
    pub large_standby: bool,
    pub hide_inactive: bool,
    /// While one of these apps has focus the resting Island hides, a track and live activities too.
    pub hide_apps: Vec<QuickApp>,
    /// Count the time each app is in front (`screentime`). Off until asked for: it is a record of the user's day.
    pub screen_time: bool,
    /// Keep the Island out of screenshots, recordings and screen sharing (Windows and macOS).
    pub hide_from_capture: bool,
    /// Presentation privacy (`privacy`): what is private shows as hidden until this is off again.
    pub presenting: bool,
    /// Quiet hours: from `quiet_from` until `quiet_to` (hours, 0-24, past midnight when `to` is
    /// earlier) non-urgent alerts wait. Low battery still shows.
    pub quiet_hours: bool,
    pub quiet_from: u32,
    pub quiet_to: u32,
    /// Non-urgent alerts also wait while an app is full screen.
    pub quiet_fullscreen: bool,
    /// Once a day, an alert when GitHub has a newer release.
    pub update_check: bool,
    /// The day (days since 1970) the update check last ran.
    pub update_day: i64,
    pub fullscreen: FullscreenRule,
    /// Wayland layer-shell: sit over panels (KDE Plasma) instead of below them.
    pub overlap_panels: bool,
    /// Keep the resting Island's height free at the display's top, so maximized windows stay below it.
    pub reserve_space: bool,
    pub show_info_idle: bool,
    pub hour12: bool,
    pub weather_unit: WeatherUnit,
    /// The city whose weather shows, one of `locations`; empty while there are none.
    pub location: String,
    /// The saved cities, as typed, in the order added.
    pub locations: Vec<String>,
    /// An alert about an hour before rain or snow starts at the location.
    pub rain_alerts: bool,
    /// Synced lyrics under the Overview player, looked up on LRCLIB by title and artist.
    pub lyrics: bool,
    /// The media player the Island shows while it plays, or is paused with nothing else playing (`Track::player`), chosen
    /// when several play; empty for the first one playing.
    pub player: String,
    /// World Clocks: the cities shown, as typed (Open-Meteo looks each one up).
    pub world_clocks: Vec<String>,
    pub theme: String,
    /// Switch between `day_theme` and `night_theme` at sunrise and sunset at the weather location.
    pub auto_theme: bool,
    pub day_theme: String,
    pub night_theme: String,
    pub bg_color: String,
    pub text_color: String,
    pub bg_image: String,
    pub search_engine: String,
    pub auto_launch: bool,
    /// The system-wide shortcut that opens Large Mode, as Rune spells it (`ctrl+alt+space`); empty turns it off.
    pub hotkey: String,
    /// The system-wide shortcut that takes a screenshot; empty (the default) turns it off.
    pub screenshot_hotkey: String,
    /// The system-wide shortcut that turns presentation privacy on or off; empty (the default) turns it off.
    pub presenting_hotkey: String,
    pub position_mode: Position,
    pub notch_mode: bool,
    /// Notch Mode: shrink the compact Island to fit its content instead of a fixed width.
    pub notch_auto_size: bool,
    /// Notch Mode without a physical notch: the notch look, sized like the floating Island.
    pub notch_mini: bool,
    /// Free placement: the Island's centre, in percent of the display's width.
    pub island_x: f32,
    /// Free placement: points from the display's top.
    pub island_y: f32,
    /// A display's name; empty means the primary display.
    pub display: String,
    pub quick_apps: Vec<Launcher>,
    pub workflows: Vec<Workflow>,
    pub tasks: Vec<Item>,
    pub habits: Vec<Habit>,
    /// Water: glasses a day.
    pub water_goal: u32,
    /// Water: the day counted (days since 1970) and its glasses; another day starts at 0.
    pub water_day: i64,
    pub water_count: u32,
    /// Water: a reminder each hour from `water_from` until `water_to` (hours, 0-24) while short of the goal.
    pub water_reminders: bool,
    pub water_from: u32,
    pub water_to: u32,
    /// Pomodoro: how long a focus phase and a break last, in minutes.
    pub pomodoro_focus: u32,
    pub pomodoro_break: u32,
    /// Pomodoro: minutes of the break after every fourth round; 0 keeps it as long as the others.
    pub pomodoro_long_break: u32,
    /// A chime when a Pomodoro phase or the timer ends, except while it's quiet.
    pub timer_sound: bool,
    /// Contributions: the GitHub and LeetCode user names whose graphs show; empty leaves one out.
    pub github_user: String,
    pub leetcode_user: String,
    /// Each note's first line is its title.
    pub notes: Vec<Item>,
    /// Calendar events; each one's text is `YYYY-MM-DD title` (`ics::event_day`).
    pub events: Vec<Item>,
    /// Calendar: minutes before a timed event that its alert shows; 0 turns alerts off.
    pub event_alert_minutes: u32,
    /// Calendar: ICS links (Google, Outlook, iCloud) shown read-only beside the events.
    pub calendar_feeds: Vec<String>,
    pub google_client: crate::sync::google::DesktopClient,
    pub accounts: Vec<Account>,
    pub sync: SyncSettings,
    #[serde(rename = "nextcloud", skip_serializing)]
    pub legacy_sync: Option<LegacySync>,
    /// Teleprompter: the script, its words a minute and its text size in points.
    pub prompter_text: String,
    pub prompter_speed: u16,
    pub prompter_size: u16,
    /// Notes pinned to the top of the list, by key.
    pub pinned_notes: Vec<u64>,
    /// Clipboard items pinned to the top; they outlive the history's limit and restarts.
    pub clipboard_pins: Vec<Pin>,
    /// The Calculator's tape, (sum, answer), newest first.
    pub calc_tape: Vec<(String, String)>,
    /// Task reminders already shown, as `key@YYYY-MM-DDTHH:MM`, so a missed one shows once later.
    pub reminded_tasks: Vec<String>,
    /// Calendar events already alerted, as `start-minute title` (`tabs::calendar::due_events`).
    pub alerted_events: Vec<String>,
    /// Files dropped on the Island, newest first.
    #[serde(with = "saved_path::list")]
    pub shelf: Vec<std::path::PathBuf>,
    /// Shelf: folders whose new files join it.
    #[serde(with = "saved_path::list")]
    pub shelf_folders: Vec<std::path::PathBuf>,
    /// Shelf: the files on it that came from a tracked folder, or were made from one that did.
    /// Nextcloud leaves them alone. One that left the Shelf may linger here (Undo can bring it back).
    #[serde(with = "saved_path::list")]
    pub shelf_tracked: Vec<std::path::PathBuf>,
    /// Obsidian: the vault's folder; empty for none.
    #[serde(with = "saved_path")]
    pub obsidian_vault: std::path::PathBuf,
    pub ai_provider: String,
    pub ai_model: String,
    /// The provider's API base, for a server elsewhere; empty means the provider's own `url`.
    pub ai_url: String,
    pub api_keys: std::collections::BTreeMap<String, String>,
    /// Older settings had one key for whichever provider was selected.
    #[serde(rename = "api_key", skip_serializing)]
    pub legacy_api_key: String,
    /// Translate: the language texts are translated into.
    pub translate_to: Language,
    pub t3_devices: Vec<T3Device>,
    /// AI Limits: more Claude Code or Codex config folders, one per account.
    pub agent_dirs: Vec<String>,
    /// AI Limits: CLIProxyAPI's auth folder; empty means its default, `~/.cli-proxy-api`.
    pub cliproxy_dir: String,
    pub t3_device: usize,
    /// "" = the device itself, otherwise the id of one of its linked environments.
    pub t3_env: String,
    pub t3_project: String,
    pub t3_model: String,
    pub t3_worktree: bool,
    /// The local T3 Code was added once; a device the user removes stays removed.
    pub t3_detected: bool,
    /// The first launch opens the instructions page once.
    pub new_user: bool,
    /// Stocks: the watchlist's tickers, as Yahoo Finance spells them.
    pub stocks: Vec<String>,
    /// Stocks: the Sure server the portfolio comes from; empty means `https://app.sure.am`.
    pub sure_url: String,
    /// Stocks: a Sure API key (Settings → API Keys, Read Only); empty turns the portfolio off.
    pub sure_key: String,
    /// Stocks: the currency every account is converted to before the totals.
    pub stocks_currency: String,
    /// Discord: the user's own Discord app (Developer Portal), as Discord lets only its testers use RPC; empty turns it off.
    pub discord_id: String,
    pub discord_secret: String,
    /// Discord: the token the app was granted, renewed as it nears expiry.
    pub discord_token: Option<DiscordToken>,
    /// Calls and meetings: a live activity with the call's length and the controls that work for its
    /// app, found from which app records the microphone (`calls.rs`).
    pub call_controls: bool,
    /// Named sets of some of these settings (`profiles.rs`), in the order added.
    pub profiles: Vec<crate::profiles::Profile>,
    /// The profile in use, by name; empty while there are none.
    pub profile: String,
    /// The scheduled start last followed, in minutes since 1970 on the user's clock.
    pub profile_start: i64,
}

impl Default for Config {
    fn default() -> Self {
        let app = |n: &str| Launcher::from(QuickApp { name: n.into(), launch: n.into() });
        Config {
            tab_order: Tab::ALL.into(),
            hidden_tabs: vec![Tab::Stremflix],
            default_tab: Tab::Overview,
            open_default_tab: true,
            dashboard: [Widget::Clock, Widget::Weather, Widget::Media, Widget::Today, Widget::Battery, Widget::Quote].map(Tile::new).into(),
            tab_linger: 1.0,
            close_on_leave: true,
            safe_zone: 16.0,
            battery_alerts: true,
            vpn_alerts: false,
            screenshot_alerts: !cfg!(target_os = "macos"),
            fps_counter: false,
            vpn_lookup: String::new(),
            mirror_notifications: false,
            eye_breaks: false,
            hourly_breaks: false,
            hardware_refresh: 2.0,
            island_border: false,
            glass: false,
            bounce: true,
            island_scale: 100.0,
            compact_opacity: 100.0,
            large_opacity: 100.0,
            standby: true,
            large_standby: false,
            hide_inactive: false,
            hide_apps: Vec::new(),
            screen_time: false,
            hide_from_capture: false,
            presenting: false,
            quiet_hours: false,
            quiet_from: 22,
            quiet_to: 7,
            quiet_fullscreen: false,
            update_check: true,
            update_day: 0,
            fullscreen: FullscreenRule::NoChange,
            overlap_panels: false,
            reserve_space: false,
            show_info_idle: false,
            hour12: true,
            weather_unit: WeatherUnit::Fahrenheit,
            location: String::new(),
            locations: Vec::new(),
            rain_alerts: true,
            // Off until asked for: it sends each track's title and artist to lrclib.net.
            lyrics: false,
            player: String::new(),
            world_clocks: ["London", "New York", "Tokyo"].map(Into::into).into(),
            theme: "none".into(),
            auto_theme: false,
            day_theme: "none".into(),
            night_theme: "sleek-black".into(),
            bg_color: "#000000".into(),
            text_color: "#FFFFFF".into(),
            bg_image: "none".into(),
            search_engine: "google".into(),
            auto_launch: false,
            hotkey: "ctrl+alt+space".into(),
            screenshot_hotkey: String::new(),
            presenting_hotkey: String::new(),
            position_mode: Position::Free,
            notch_mode: false,
            notch_auto_size: true,
            notch_mini: false,
            island_x: 50.0,
            island_y: 20.0,
            display: String::new(),
            quick_apps: ["Notes", "Spotify", "Calculator", "Terminal"].map(app).into(),
            workflows: Vec::new(),
            tasks: Vec::new(),
            habits: Vec::new(),
            water_goal: 8,
            water_day: 0,
            water_count: 0,
            water_reminders: true,
            water_from: 9,
            water_to: 21,
            pomodoro_focus: 25,
            pomodoro_break: 5,
            pomodoro_long_break: 0,
            timer_sound: true,
            github_user: String::new(),
            leetcode_user: String::new(),
            notes: Vec::new(),
            events: Vec::new(),
            event_alert_minutes: 10,
            calendar_feeds: Vec::new(),
            google_client: Default::default(),
            accounts: vec![Account::Nextcloud(Nextcloud::default())],
            sync: Default::default(),
            legacy_sync: None,
            prompter_text: String::new(),
            prompter_speed: 140,
            prompter_size: 28,
            pinned_notes: Vec::new(),
            clipboard_pins: Vec::new(),
            calc_tape: Vec::new(),
            reminded_tasks: Vec::new(),
            alerted_events: Vec::new(),
            shelf: Vec::new(),
            shelf_folders: Vec::new(),
            shelf_tracked: Vec::new(),
            obsidian_vault: Default::default(),
            ai_provider: "groq".into(),
            ai_model: PROVIDERS[0].model.into(),
            ai_url: String::new(),
            api_keys: Default::default(),
            legacy_api_key: String::new(),
            translate_to: Language::default(),
            t3_devices: Vec::new(),
            agent_dirs: Vec::new(),
            cliproxy_dir: String::new(),
            t3_device: 0,
            t3_env: String::new(),
            t3_project: String::new(),
            t3_model: String::new(),
            t3_worktree: false,
            t3_detected: false,
            new_user: true,
            stocks: Vec::new(),
            sure_url: String::new(),
            sure_key: String::new(),
            stocks_currency: "USD".into(),
            discord_id: String::new(),
            discord_secret: String::new(),
            discord_token: None,
            call_controls: true,
            profiles: Vec::new(),
            profile: String::new(),
            profile_start: 0,
        }
    }
}

impl Config {
    /// The compact Island's height. Mini notch keeps the notch height.
    pub fn compact_h(&self) -> f32 { if self.notch_mode { 34.0 } else { 40.0 } }

    #[cfg(test)]
    pub fn nc(&self) -> &Nextcloud {
        let Account::Nextcloud(nc) = &self.accounts[0] else { unreachable!("slot zero is Nextcloud") };
        nc
    }

    pub fn nc_mut(&mut self) -> &mut Nextcloud {
        let Account::Nextcloud(nc) = &mut self.accounts[0] else { unreachable!("slot zero is Nextcloud") };
        nc
    }

    /// Repairs what a hand-edited or older file can get wrong.
    pub fn normalized(mut self) -> Self {
        if let Some(old) = self.legacy_sync.take() {
            self.accounts = vec![Account::Nextcloud(old.credentials)];
            let binding = |pending| Binding { account: 0, synced_with: old.synced_with.clone(), pending };
            self.sync = SyncSettings {
                notes: binding(old.deleted_notes),
                tasks: binding(old.done_tasks),
                calendar: binding(old.deleted_events),
                shelf: ShelfBinding { account: 0, synced_with: old.synced_with, record: old.shelf_record },
            };
        }
        if !matches!(self.accounts.first(), Some(Account::Nextcloud(_))) {
            self.accounts.insert(0, Account::Nextcloud(Default::default()));
        }
        // Keep pending removals across upgrades. Drive verifies the saved folder
        // before applying these older records to the configured client.
        for account in &self.accounts {
            if let Account::Google(g) = account && g.service == crate::sync::google::Service::Drive
                && self.sync.shelf.synced_with == format!("google:{}", g.subject) {
                self.sync.shelf.synced_with = g.identity();
            }
        }
        let mut seen = Vec::new();
        self.tab_order.retain(|t| !seen.contains(t) && { seen.push(*t); true });
        // Tabs added after the order was saved go at the end.
        for t in Tab::ALL {
            if !self.tab_order.contains(&t) { self.tab_order.push(t) }
        }
        let mut seen = Vec::new();
        self.dashboard.retain(|t| t.widget != Widget::Panel(Tab::Overview) && !seen.contains(&t.widget) && { seen.push(t.widget); true });
        for t in &mut self.dashboard { *t = t.sized(t.w.into(), t.h.into()) }
        if self.hidden_tabs.len() >= Tab::ALL.len() { self.hidden_tabs.clear() }
        self.island_x = self.island_x.clamp(0.0, 100.0);
        self.island_y = self.island_y.clamp(0.0, 1000.0);
        self.tab_linger = self.tab_linger.clamp(0.0, 10.0);
        self.safe_zone = self.safe_zone.clamp(0.0, 60.0);
        self.hardware_refresh = if self.hardware_refresh.is_finite() { self.hardware_refresh.clamp(0.5, 5.0) } else { 2.0 };
        self.island_scale = if self.island_scale.is_finite() { self.island_scale.clamp(80.0, 200.0) } else { 100.0 };
        for o in [&mut self.compact_opacity, &mut self.large_opacity] { *o = if o.is_finite() { o.clamp(10.0, 100.0) } else { 100.0 } }
        // A file from before `locations` has only the one city.
        self.location = self.location.trim().into();
        if !self.location.is_empty() && !self.locations.contains(&self.location) { self.locations.insert(0, self.location.clone()) }
        if self.location.is_empty() { self.location = self.locations.first().cloned().unwrap_or_default() }
        self.prompter_speed = PROMPTER_SPEED.step(self.prompter_speed, 0);
        self.prompter_size = PROMPTER_SIZE.step(self.prompter_size, 0);
        self.pomodoro_focus = self.pomodoro_focus.clamp(1, 120);
        self.pomodoro_break = self.pomodoro_break.clamp(1, 60);
        self.pomodoro_long_break = self.pomodoro_long_break.min(60);
        if !SEARCH_ENGINES.iter().any(|e| e.0 == self.search_engine) { self.search_engine = "google".into() }
        if !PROVIDERS.iter().any(|p| p.id == self.ai_provider) { self.ai_provider = PROVIDERS[0].id.into() }
        if !self.legacy_api_key.is_empty() {
            self.api_keys.entry(self.ai_provider.clone()).or_insert(std::mem::take(&mut self.legacy_api_key));
        }
        self.tidy_profiles();
        self
    }

    /// Saves a city, unless it already is, and shows its weather.
    pub fn add_location(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() { return }
        let saved = self.locations.iter().find(|l| l.to_lowercase() == name.to_lowercase()).cloned();
        self.location = saved.unwrap_or_else(|| { self.locations.push(name.into()); name.into() });
    }

    /// Forgets a city; the first one left shows in its place.
    pub fn remove_location(&mut self, name: &str) {
        self.locations.retain(|l| l != name);
        if self.location == name { self.location = self.locations.first().cloned().unwrap_or_default() }
    }

    /// The quick apps by group: those without one first, then each group where its first app stands.
    pub fn app_groups(&self) -> Vec<(&str, Vec<&QuickApp>)> {
        let mut groups = vec![("", Vec::new())];
        for a in &self.quick_apps {
            let title = a.group.trim();
            match groups.iter_mut().find(|g| g.0 == title) { Some(g) => g.1.push(&a.app), None => groups.push((title, vec![&a.app])) }
        }
        groups.retain(|g| !g.1.is_empty());
        groups
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tab_order.len() || to >= self.tab_order.len() { return }
        let id = self.tab_order.remove(from);
        self.tab_order.insert(to, id);
    }

    /// Hiding the last visible tab is refused.
    pub fn toggle_tab(&mut self, tab: Tab) {
        if let Some(i) = self.hidden_tabs.iter().position(|t| *t == tab) {
            self.hidden_tabs.remove(i);
        } else if self.hidden_tabs.len() + 1 < Tab::ALL.len() {
            self.hidden_tabs.push(tab);
        }
    }

    pub fn set_theme(&mut self, theme: &str) {
        let (_, _, bg, text) = THEMES.iter().find(|t| t.0 == theme).unwrap_or(&THEMES[0]);
        self.theme = theme.into();
        self.bg_color = (*bg).into();
        self.text_color = (*text).into();
    }

    /// The theme the sun asks for at `now` (Unix seconds): the day theme from sunrise until
    /// sunset, the night theme otherwise. None while off or with no sun times.
    pub fn sun_theme(&self, sun: Option<(i64, i64)>, now: i64) -> Option<&str> {
        let (rise, set) = sun.filter(|_| self.auto_theme)?;
        // Times a day or more old (the weather hasn't refreshed since a wake) move on by whole
        // days: tomorrow's sunrise is within minutes of today's.
        let days = (now - rise).div_euclid(86_400).max(0);
        let (rise, set) = (rise + days * 86_400, set + days * 86_400);
        Some(if (rise..set).contains(&now) { &self.day_theme } else { &self.night_theme })
    }
    /// The Island's zoom: 1 at 100%.
    pub fn on_dashboard(&self, widget: Widget) -> bool { self.dashboard.iter().any(|t| t.widget == widget) }

    pub fn zoom(&self) -> f32 { self.island_scale / 100.0 }

    pub fn win95(&self) -> bool { self.theme == "win95" }

    /// The spring the Island and its panels move on: `spring` as designed, or, with Bounce off,
    /// one as long that settles without overshoot. The system's reduce-motion setting needs
    /// nothing here: Rune reads it on every OS and lands this motion at once.
    pub fn spring(&self, spring: Spring) -> Spring {
        if self.bounce { spring } else { Spring { bounce: 0.0, ..spring } }
    }

    pub fn bg(&self) -> Color { parse_color(&self.bg_color).unwrap_or(Color::BLACK) }
    pub fn text(&self) -> Color { parse_color(&self.text_color).unwrap_or(Color::WHITE) }

    /// A corner radius in this theme: Windows 95 has none.
    pub fn radius(&self, r: f32) -> f32 { if self.win95() { 0.0 } else { r } }

    pub fn font(&self, size: f32, weight: f32) -> TextStyle {
        let style = TextStyle::new(size, weight);
        if self.win95() { style.family(Family::Named("W95FA")) } else { style }
    }

    /// rune-kit's components (selects, fields) in the theme's two colours.
    pub fn kit(&self) -> Kit {
        let (bg, fg) = (self.bg().alpha(1.0), self.text().alpha(1.0));
        let mut kit = Kit::from_palette(PaletteSeed { bg, fg, accent: fg });
        kit.radius.md = 10.0;
        // The accent is the text colour, so an on switch's knob (and a radio's dot) needs the background to show.
        kit.c.knob_on = bg;
        kit
    }

    /// The colours of code in this theme, over `fill` on the Island's own: rune-kit's, each moved towards
    /// the text colour until it reads (WCAG AA), as the user picks both colours freely.
    pub fn syntax(&self, fill: Color) -> SyntaxTheme {
        use Syntax::*;
        let (bg, fg) = (over(fill, self.bg()), self.text().alpha(1.0));
        [Keyword, String, Number, Comment, Type, Function, Property, Punctuation, Inserted, Deleted, Parameter, Heading, Link, Operator, Regex, Attribute, Variable].into_iter()
            .fold(SyntaxTheme::from_kit(&self.kit()), |theme, kind| {
                let color = theme.color(kind);
                let mut steps = (0..=10).map(|i| color.mix(fg, i as f32 / 10.0));
                theme.with(kind, steps.find(|c| contrast(*c, bg) >= 4.5).unwrap_or(fg))
            })
    }

    /// Quiet hours cover `hour` (0-23).
    pub fn quiet_at(&self, hour: u32) -> bool {
        let (from, to) = (self.quiet_from, self.quiet_to);
        self.quiet_hours && if from <= to { (from..to).contains(&hour) } else { hour >= from || hour < to }
    }

    pub fn stocks_currency(&self) -> String {
        let c = self.stocks_currency.trim().to_uppercase();
        if c.is_empty() { "USD".into() } else { c }
    }

    pub fn water(&self, day: i64) -> u32 { if self.water_day == day { self.water_count } else { 0 } }

    pub fn provider(&self) -> &'static Provider {
        PROVIDERS.iter().find(|p| p.id == self.ai_provider).unwrap_or(&PROVIDERS[0])
    }

    pub fn api_key(&self) -> &str {
        if self.provider().key_hint.is_empty() { return "" }
        self.api_keys.get(&self.ai_provider).map_or("", |key| key.trim())
    }

    pub fn set_api_key(&mut self, key: &str) {
        if key.trim().is_empty() {
            self.api_keys.remove(&self.ai_provider);
        } else {
            self.api_keys.insert(self.ai_provider.clone(), key.into());
        }
    }

    /// The chat completions base: the one set in Settings, else the provider's.
    pub fn ai_url(&self) -> String {
        let url = self.ai_url.trim().trim_end_matches('/');
        if url.is_empty() { self.provider().url.into() } else { url.into() }
    }

    pub fn search_engine(&self) -> (&'static str, &'static str) {
        let e = SEARCH_ENGINES.iter().find(|e| e.0 == self.search_engine).unwrap_or(&SEARCH_ENGINES[0]);
        (e.1, e.2)
    }
}

/// `top` painted on `bottom`, blended in sRGB as the windows are.
fn over(top: Color, bottom: Color) -> Color {
    use rune::color::{srgb_decode, srgb_encode};
    let blend = |t: f32, b: f32| srgb_decode(srgb_encode(t) * top.a + srgb_encode(b) * (1.0 - top.a));
    Color { r: blend(top.r, bottom.r), g: blend(top.g, bottom.g), b: blend(top.b, bottom.b), a: 1.0 }
}

/// WCAG's contrast ratio of two opaque colours, 1 to 21.
fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (a.luminance(), b.luminance());
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// CSS colours as the settings fields take them: `#rgb`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`.
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    let srgb = |r: f32, g: f32, b: f32, a: f32| Color {
        r: rune::color::srgb_decode(r / 255.0),
        g: rune::color::srgb_decode(g / 255.0),
        b: rune::color::srgb_decode(b / 255.0),
        a: a.clamp(0.0, 1.0),
    };
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() { return None }
        let wide: String = match hex.len() {
            3 | 4 => hex.chars().flat_map(|c| [c, c]).collect(),
            6 | 8 => hex.into(),
            _ => return None,
        };
        let byte = |i: usize| u8::from_str_radix(&wide[i..i + 2], 16).ok().map(f32::from);
        let a = if wide.len() == 8 { byte(6)? / 255.0 } else { 1.0 };
        return Some(srgb(byte(0)?, byte(2)?, byte(4)?, a));
    }
    let lower = s.to_ascii_lowercase();
    let body = lower.strip_prefix("rgba").or_else(|| lower.strip_prefix("rgb"))?.trim().strip_prefix('(')?.strip_suffix(')')?;
    let parts: Vec<f32> = body.split([',', '/', ' ']).filter(|p| !p.is_empty()).map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    match parts[..] {
        [r, g, b] => Some(srgb(r, g, b, 1.0)),
        [r, g, b, a] => Some(srgb(r, g, b, a)),
        _ => None,
    }
}

/// The settings as Settings → Export writes them: prefs.json's own shape.
pub fn export(cfg: &Config) -> String {
    let mut cfg = cfg.clone();
    cfg.google_client.secret.clear();
    for account in &mut cfg.accounts {
        if let Account::Google(g) = account { g.redact() }
    }
    serde_json::to_string_pretty(&serde_json::json!({ "settings": cfg })).unwrap_or_default()
}

/// An exported file's settings, checked whole before they replace the current ones: a file that
/// isn't one, or holds a value this version can't read, is refused and nothing changes.
pub fn import(text: &str) -> Result<Config, String> {
    let file: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("Not a settings file: {e}"))?;
    let settings = file.get("settings").filter(|v| v.is_object()).ok_or("Not a Ripple settings file")?;
    serde_json::from_value::<Config>(settings.clone()).map(Config::normalized).map_err(|e| format!("Settings this version can't read: {e}"))
}

/// The saved settings. Settings this version can't read (a hand edit, a newer version's) are
/// copied to `prefs.json.bad` first, as the next save replaces them with the defaults.
fn saved(prefs: &Prefs) -> Config {
    if let Some(cfg) = prefs.get::<Config>("settings") { return cfg }
    if prefs.contains("settings") && let Some(path) = prefs.path() {
        let mut bad = path.as_os_str().to_owned();
        bad.push(".bad");
        if let Err(e) = std::fs::copy(path, &bad) { eprintln!("Ripple: could not back up unreadable settings: {e}") }
    }
    Config::default()
}

struct Inner {
    cfg: Config,
    prefs: Prefs,
}

/// The one copy of the settings, shared by the Island and the Settings window.
#[derive(Clone)]
pub struct Store(Arc<Mutex<Inner>>);

impl Store {
    /// Headless runs (snapshots, tests) keep nothing on disk.
    pub fn open() -> Store {
        let prefs = if rune::is_headless() { Prefs::memory() } else { Prefs::open(crate::paths::APP_ID) };
        Store(Arc::new(Mutex::new(Inner { cfg: saved(&prefs).normalized(), prefs })))
    }

    #[cfg(test)]
    pub fn memory(cfg: Config) -> Store {
        Store(Arc::new(Mutex::new(Inner { cfg: cfg.normalized(), prefs: Prefs::memory() })))
    }

    pub fn get(&self) -> Config {
        self.0.lock().unwrap().cfg.clone()
    }

    /// Changes the settings, saves them and returns them. A failed save keeps the change in memory.
    pub fn update(&self, f: impl FnOnce(&mut Config)) -> Config {
        let mut inner = self.0.lock().unwrap();
        f(&mut inner.cfg);
        let Inner { cfg, prefs } = &mut *inner;
        if let Err(e) = prefs.set("settings", cfg) { eprintln!("Ripple: {e}") }
        // The file holds the AI keys and T3 tokens: the folder is the user's alone, as Electron's was.
        #[cfg(unix)]
        if let Some(dir) = prefs.path().and_then(|p| p.parent()) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        inner.cfg.clone()
    }

    /// Changes the settings in memory only, for edits made per keystroke; `flush` or the next
    /// `update` saves them, so each key doesn't rewrite the file and wait for the disk.
    pub fn update_unsaved(&self, f: impl FnOnce(&mut Config)) -> Config {
        let mut inner = self.0.lock().unwrap();
        f(&mut inner.cfg);
        inner.cfg.clone()
    }

    pub fn flush(&self) { self.update(|_| {}); }

    /// Where Rune keeps this app's files, for the T3 token cache and the app cache.
    pub fn dir(&self) -> Option<std::path::PathBuf> {
        self.0.lock().unwrap().prefs.path().and_then(|p| p.parent()).map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_paths_save_as_text_and_others_in_the_os_form() {
        #[cfg(unix)]
        let odd = <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(vec![0xff]);
        #[cfg(windows)]
        let odd = <std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&[0xd800]);
        let mut cfg = Config { shelf: vec!["a b.txt".into(), odd.clone().into()], shelf_folders: vec![odd.clone().into()],
            shelf_tracked: vec![odd.clone().into()], ..Config::default() };
        cfg.sync.shelf.record.push(ShelfSynced { path: odd.into(), ..Default::default() });
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["shelf"][0], "a b.txt", "a Unicode path stays text");
        assert_eq!(import(&export(&cfg)), Ok(cfg));
    }

    #[test]
    fn code_reads_in_every_theme() {
        let own = [("#FFFFFF", "#1A1A1A"), ("#2B2B2B", "#E0E0E0"), ("#808080", "#000000"), ("#FFF1CC", "#553300"), ("#103050", "#FFFFFF")];
        for (bg, text) in THEMES.iter().map(|t| (t.2, t.3)).chain(own) {
            let cfg = Config { bg_color: bg.into(), text_color: text.into(), ..Config::default() };
            let fill = cfg.text().alpha(0.09);
            let theme = cfg.syntax(fill);
            for kind in [Syntax::Comment, Syntax::Keyword, Syntax::String, Syntax::Number, Syntax::Type, Syntax::Function, Syntax::Property, Syntax::Punctuation, Syntax::Operator, Syntax::Variable] {
                let ratio = contrast(theme.color(kind), over(fill, cfg.bg()));
                assert!(ratio >= 4.5, "{kind:?} on {bg}: {ratio}");
            }
            // On mid grey nothing but the text colour reads.
            assert!(bg == "#808080" || theme.color(Syntax::Keyword) != theme.color(Syntax::String), "still told apart on {bg}");
        }
        assert_eq!(contrast(Color::WHITE, Color::BLACK).round(), 21.0);
    }

    #[test]
    fn colours_parse_as_css_writes_them() {
        assert_eq!(parse_color("#000"), Some(Color::BLACK));
        assert_eq!(parse_color("#FFFFFF"), Some(Color::WHITE));
        assert_eq!(parse_color("rgba(0, 0, 0, 0.64)").map(|c| c.a), Some(0.64));
        assert_eq!(parse_color("rgba(255, 255, 255)"), Some(Color::WHITE));
        assert_eq!(parse_color("#ffffff80").map(|c| (c.a * 255.0).round()), Some(128.0));
        assert_eq!(parse_color("rgb(0 0 0 / 0.5)").map(|c| c.a), Some(0.5));
        assert_eq!(parse_color("blue"), None);
        assert_eq!(parse_color("#12"), None);
    }

    #[test]
    fn saved_orders_drop_retired_tabs_and_gain_new_ones() {
        use Tab::*;
        let cfg = serde_json::from_str::<Config>(r#"{"tab_order": [7, 0, 3, 2], "hidden_tabs": [3, 0], "default_tab": 7}"#).unwrap().normalized();
        let rest = Tab::ALL.into_iter().filter(|t| ![Search, Overview].contains(t));
        assert_eq!(cfg.tab_order, [Search, Overview].into_iter().chain(rest).collect::<Vec<_>>(), "saved tabs keep their order; new ones follow in the default order");
        assert_eq!((cfg.hidden_tabs.as_slice(), cfg.default_tab), ([Search].as_slice(), Overview));
    }

    #[test]
    fn saved_dashboards_drop_unknown_and_repeated_tiles() {
        let cfg = serde_json::from_str::<Config>(r#"{"dashboard": [{"widget": "clock", "w": 2, "h": 2}, {"widget": {"panel": 99}, "w": 4, "h": 4}, {"widget": {"panel": 6}, "w": 9, "h": 0}, {"widget": "clock", "w": 1, "h": 1}, {"widget": {"panel": 2}, "w": 4, "h": 4}, {"widget": "gone", "w": 1, "h": 1}]}"#).unwrap().normalized();
        assert_eq!(cfg.dashboard, [Tile { widget: Widget::Clock, w: 2, h: 2 }, Tile { widget: Widget::Panel(Tab::Tasks), w: 4, h: 1 }]);
        assert_eq!(serde_json::from_str::<Config>(r#"{"dashboard": null}"#).unwrap().dashboard, Config::default().dashboard);
    }

    #[test]
    fn an_app_owns_windows_by_its_name_or_its_program() {
        let owns = |name: &str, launch: &str, window: &[&str]| QuickApp { name: name.into(), launch: launch.into() }.owns(&window.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert!(owns("Google Chrome", "/usr/bin/google-chrome-stable", &["google-chrome", "Google-chrome"]), "by name");
        assert!(owns("Google Chrome", r"C:\Program Files\Google\Chrome\Application\chrome.exe", &["chrome", "New Tab - Google Chrome"]), "by program");
        assert!(owns("Files", "nautilus", &["org.gnome.Nautilus"]) && owns("code.exe", "code.exe", &["Code"]));
        assert!(!owns("YouTube", "/usr/bin/google-chrome --app-id=x", &["google-chrome"]), "a web app isn't its whole browser");
        assert!(owns("YouTube", "/usr/bin/google-chrome --app-id=x", &["google-chrome", "YouTube"]), "but its title names it");
        assert!(owns("VLC media player", "/usr/bin/vlc --started-from-file", &["vlc", "film.mkv - VLC media player"]), "by the end of a title");
        assert!(owns("Microsoft Teams", r"shell:AppsFolder\MSTeams_8wekyb3d8bbwe!MSTeams", &["ms-teams", "Chat | Microsoft Teams"]));
        assert!(owns("WINWORD.EXE", "WINWORD.EXE", &["WINWORD"]));
        assert!(!owns("Code", "code", &["Xcode", "How to code"]) && !owns("!", "!", &["", "?"]) && !owns("Code", "code", &[]));
    }

    #[test]
    fn the_one_saved_city_carries_over_and_more_join_it() {
        let cfg = |json: &str| serde_json::from_str::<Config>(json).unwrap().normalized();
        let mut c = cfg(r#"{"location": "Paris, France "}"#);
        assert_eq!((c.location.as_str(), c.locations.as_slice()), ("Paris, France", ["Paris, France".to_string()].as_slice()), "saved before there was a list");
        c.add_location(" Tokyo ");
        c.add_location("  ");
        assert_eq!((c.location.as_str(), c.locations.len()), ("Tokyo", 2), "a new city shows at once");
        c.add_location("paris, france");
        assert_eq!((c.location.as_str(), c.locations.len()), ("Paris, France", 2), "a saved one is picked, not repeated");
        c.remove_location("Tokyo");
        assert_eq!(c.location, "Paris, France");
        c.add_location("Oslo");
        c.remove_location("Oslo");
        assert_eq!(c.location, "Paris, France", "the first one left takes over");
        c.remove_location("Paris, France");
        assert!(c.location.is_empty() && c.locations.is_empty());
        assert_eq!(cfg(r#"{"locations": ["Oslo"]}"#).location, "Oslo");
        assert!(cfg("{}").locations.is_empty());
    }

    #[test]
    fn quick_apps_group_by_title_and_old_files_have_none() {
        let cfg = import(r#"{"settings": {"quick_apps": [{"name": "Mail", "launch": "mail", "group": "Work"}, {"name": "Notes", "launch": "notes"}, {"name": "Steam", "launch": "steam", "group": "Play"}, {"name": "Code", "launch": "code", "group": " Work "}]}}"#).unwrap();
        let names = cfg.app_groups().into_iter().map(|(g, apps)| (g, apps.iter().map(|a| a.name.as_str()).collect())).collect::<Vec<(&str, Vec<&str>)>>();
        assert_eq!(names, [("", vec!["Notes"]), ("Work", vec!["Mail", "Code"]), ("Play", vec!["Steam"])]);
        assert_eq!(cfg.quick_apps[1], Launcher::from(QuickApp { name: "Notes".into(), launch: "notes".into() }));
        let file = export(&cfg);
        assert_eq!(import(&file), Ok(cfg), "{file}");
        assert!(Config { quick_apps: Vec::new(), ..Config::default() }.app_groups().is_empty());
    }

    #[test]
    fn the_last_visible_tab_cannot_be_hidden() {
        let mut cfg = Config { hidden_tabs: Vec::new(), ..Config::default() };
        for t in Tab::ALL { cfg.toggle_tab(t) }
        assert!(!cfg.hidden_tabs.contains(&Tab::Weather) && cfg.hidden_tabs.len() == Tab::ALL.len() - 1);
        cfg.toggle_tab(Tab::Search);
        assert!(!cfg.hidden_tabs.contains(&Tab::Search));
    }

    #[cfg(unix)]
    #[test]
    fn the_settings_folder_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ripple-prefs-{}", std::process::id()));
        let store = Store(Arc::new(Mutex::new(Inner { cfg: Config::default(), prefs: Prefs::at(dir.join("prefs.json")) })));
        store.update(|c| c.set_api_key("secret"));
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn unsaved_changes_reach_the_file_on_flush() {
        let dir = std::env::temp_dir().join(format!("ripple-flush-{}", std::process::id()));
        let file = dir.join("prefs.json");
        let store = Store(Arc::new(Mutex::new(Inner { cfg: Config::default(), prefs: Prefs::at(&file) })));
        store.update_unsaved(|c| c.notes.push(Item::new("typed")));
        let before = std::fs::read_to_string(&file).unwrap_or_default();
        store.flush();
        let after = std::fs::read_to_string(&file).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!before.contains("typed") && after.contains("typed"));
    }

    #[test]
    fn unreadable_settings_are_backed_up_before_defaults_replace_them() {
        let dir = std::env::temp_dir().join(format!("ripple-bad-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("prefs.json");
        std::fs::write(&file, r#"{"settings": {"island_x": "50", "notes": ["keep me"]}}"#).unwrap();
        let cfg = saved(&Prefs::at(&file));
        let backup = std::fs::read_to_string(dir.join("prefs.json.bad")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(cfg, Config::default());
        assert!(backup.contains("keep me"));
    }

    #[test]
    fn the_sun_picks_the_day_or_night_theme() {
        let cfg = Config { auto_theme: true, ..Config::default() };
        let sun = Some((1000, 2000));
        assert_eq!(cfg.sun_theme(sun, 999), Some("sleek-black"));
        assert_eq!(cfg.sun_theme(sun, 1000), Some("none"));
        assert_eq!(cfg.sun_theme(sun, 2000), Some("sleek-black"));
        assert_eq!(cfg.sun_theme(None, 1500), None);
        assert_eq!(cfg.sun_theme(sun, 86_400 + 1500), Some("none"), "yesterday's times still say it's day");
        assert_eq!(cfg.sun_theme(sun, 86_400 + 999), Some("sleek-black"));
        assert_eq!(Config::default().sun_theme(sun, 1500), None, "off");
    }

    #[test]
    fn legacy_sync_migrates_once_and_account_changes_are_independent() {
        let mut cfg = import(r#"{"settings":{"nextcloud":{"url":"https://cloud","user":"me","password":"pw","list":"Work","synced_with":"me@https://cloud","deleted_notes":["1"],"done_tasks":["2"],"deleted_events":["3"],"shelf_record":[{"remote":"Shelf/a"}]}}}"#).unwrap();
        assert_eq!(cfg.nc().list, "Work");
        assert_eq!(cfg.nc().password, "pw");
        assert_eq!(cfg.sync.tasks.pending, ["2"]);
        crate::sync::adopt(&mut cfg, crate::sync::Kind::Tasks, "another");
        assert!(cfg.sync.tasks.pending.is_empty());
        assert_eq!(cfg.sync.notes.pending, ["1"]);
        assert_eq!(cfg.sync.calendar.pending, ["3"]);
        assert_eq!(cfg.sync.shelf.synced_with, cfg.nc().account());
        assert_eq!(cfg.sync.shelf.record[0].remote, "Shelf/a");
        let saved = export(&cfg);
        assert!(!saved.contains("\"nextcloud\""));
        assert_eq!(import(&saved).unwrap(), cfg);
    }

    #[test]
    fn imports_take_only_whole_readable_settings_files() {
        let cfg = Config { notes: vec![Item::new("kept")], stocks_currency: "EUR".into(), ..Config::default() };
        assert_eq!(import(&export(&cfg)), Ok(cfg));
        assert!(import("not json").is_err());
        assert!(import(r#"{"island_x": 50}"#).is_err(), "no settings key");
        assert!(import(r#"{"settings": []}"#).is_err());
        assert!(import(r#"{"settings": {"island_x": "50"}}"#).is_err(), "a wrong type refuses the whole file");
        assert_eq!(import(r#"{"settings": {"standby": false}}"#).map(|c| c.standby), Ok(false), "missing fields take defaults");
    }

    #[test]
    fn a_t3_device_saved_before_the_detected_flag_is_known_by_its_name() {
        let cfg = import(r#"{"settings": {"t3_devices": [{"name": "This computer", "url": "u", "token": "t"}, {"name": "Laptop", "url": "v", "token": "t"}, {"name": "This computer", "url": "w", "token": "t", "detected": false}]}}"#).unwrap();
        assert_eq!(cfg.t3_devices.iter().map(|d| d.detected).collect::<Vec<_>>(), [true, false, false], "a saved flag wins over the name");
    }

    #[test]
    fn choices_keep_their_saved_ids_and_an_unknown_one_reads_as_the_default() {
        let cfg: Config = serde_json::from_str(r#"{"position_mode": "bottom-right", "fullscreen": "hidden", "weather_unit": "c"}"#).unwrap();
        assert_eq!((cfg.position_mode, cfg.fullscreen, cfg.weather_unit), (Position::BottomRight, FullscreenRule::Hidden, WeatherUnit::Celsius));
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!((&saved["position_mode"], &saved["fullscreen"], &saved["weather_unit"]), (&"bottom-right".into(), &"hidden".into(), &"c".into()));
        let cfg: Config = serde_json::from_str(r#"{"position_mode": "middle", "standby": false}"#).unwrap();
        assert_eq!((cfg.position_mode, cfg.standby), (Position::Free, false), "the rest of the file still loads");
    }

    #[test]
    fn quiet_hours_wrap_past_midnight() {
        let cfg = Config { quiet_hours: true, quiet_from: 22, quiet_to: 7, ..Config::default() };
        assert!(cfg.quiet_at(22) && cfg.quiet_at(0) && cfg.quiet_at(6));
        assert!(!cfg.quiet_at(7) && !cfg.quiet_at(21));
        let day = Config { quiet_from: 9, quiet_to: 17, ..cfg.clone() };
        assert!(day.quiet_at(9) && day.quiet_at(16) && !day.quiet_at(17) && !day.quiet_at(3));
        assert!(!Config { quiet_hours: false, ..cfg }.quiet_at(23), "off");
    }

    #[test]
    fn a_set_base_url_replaces_the_providers_own() {
        let cfg = Config { ai_provider: "ollama".into(), ..Config::default() };
        assert_eq!(cfg.ai_url(), "http://localhost:11434/v1");
        assert!(cfg.provider().key_hint.is_empty(), "Ollama takes no key");
        let gemini = Config { ai_provider: "gemini".into(), ..Config::default() }.normalized();
        assert_eq!(gemini.ai_url(), "https://generativelanguage.googleapis.com/v1beta/openai", "Google's OpenAI-compatible base");
        assert!(!gemini.provider().key_hint.is_empty(), "Gemini takes a key");
        assert_eq!(Config { ai_url: " http://gpu-box:11434/v1/ ".into(), ..cfg }.ai_url(), "http://gpu-box:11434/v1");
    }

    #[test]
    fn old_files_fill_missing_fields_with_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"standby": false}"#).unwrap();
        assert_eq!(cfg.hardware_refresh, 2.0);
        assert_eq!(Config { hardware_refresh: 0.0, ..cfg.clone() }.normalized().hardware_refresh, 0.5);
        assert_eq!(Config { hardware_refresh: 10.0, ..cfg.clone() }.normalized().hardware_refresh, 5.0);
        assert!(!cfg.standby && cfg.battery_alerts && cfg.default_tab == Tab::Overview);
        assert!(serde_json::to_string(&Config::default()).unwrap().contains(r#""default_tab":2"#), "tabs save as their numbers");
    }

    #[test]
    fn clipboard_pins_load_old_texts_and_new_images() {
        let cfg: Config = serde_json::from_str(r#"{"clipboard_pins": ["old", {"image": "ab.png"}]}"#).unwrap();
        assert_eq!(cfg.clipboard_pins, [Pin::Text("old".into()), Pin::Image { image: "ab.png".into() }]);
        assert_eq!(serde_json::from_str::<Config>(&serde_json::to_string(&cfg).unwrap()).unwrap().clipboard_pins, cfg.clipboard_pins);
    }

    #[test]
    fn plain_string_notes_load_as_items_and_items_round_trip() {
        let cfg: Config = serde_json::from_str(r#"{"notes": ["Old"], "tasks": [{"text": "T", "key": 7}]}"#).unwrap();
        assert_eq!((cfg.notes[0].text.as_str(), cfg.notes[0].remote.is_none()), ("Old", true));
        assert_ne!(cfg.notes[0].key, 0);
        assert_eq!((cfg.tasks[0].text.as_str(), cfg.tasks[0].key), ("T", 7));
        let again: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(again, cfg);
    }
}
