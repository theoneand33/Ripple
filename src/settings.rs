//! The Settings window. Every change saves at once and the Island picks it up.

mod accounts;
pub(crate) use accounts::Target;

use std::cell::RefCell;
use std::path::PathBuf;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use rune::{Color, Cursor, Cx, Drag, El, FileDialogOptions, FileDialogResult, Phase, ScrollSpec, Shortcut, ShortcutError, TextEdit, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, IconButton, Kit, RadioGroup, RadioItem, Select, ShortcutRecorder, ShortcutRecorderState, Switch, TextArea, TextInput};

use crate::config::{Config, FullscreenRule, Position, WeatherUnit, PROVIDERS, QuickApp, SEARCH_ENGINES, Store, T3Device, THEMES, Tab, Workflow};
use crate::icons;
use crate::hotkeys::{self, Hotkey};
use crate::island::{self, Host};
use crate::platform::Screen;
use crate::system::{self, AudioAccess};
use crate::tabs;

/// A sidebar entry: the app-wide pages, then one per tab that has settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page { General, Tabs, Appearance, Features, Tab(Tab) }

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Tabs => "Tabs",
            Page::Appearance => "Appearance",
            Page::Features => "Features",
            Page::Tab(tab) => tab.name(),
        }
    }

    fn icon(self) -> &'static rune::Icon {
        match self {
            Page::General => &icons::SETTINGS,
            Page::Tabs => &icons::LIST,
            Page::Appearance => &icons::MONITOR,
            Page::Features => &icons::ZAP,
            Page::Tab(tab) => tabs::icon_of(tab),
        }
    }
}

/// A field that names an app to add: typed, or picked from the installed ones.
#[derive(Default)]
pub struct AppField {
    pub edit: TextEdit,
    /// The suggestion picked for `edit`, with its own launch target.
    picked: Option<QuickApp>,
}

impl AppField {
    fn suggestions(&self, installed: &[QuickApp]) -> Vec<QuickApp> {
        let q = self.edit.text.trim().to_lowercase();
        if q.chars().count() < 2 || self.picked.is_some() { return Vec::new() }
        installed.iter().filter(|a| a.name.to_lowercase().contains(&q)).take(8).cloned().collect()
    }

    /// The app it names, leaving it empty.
    fn take(&mut self) -> Option<QuickApp> {
        let name = self.edit.text.trim().to_string();
        if name.is_empty() { return None }
        self.edit.clear();
        Some(self.picked.take().unwrap_or(QuickApp { launch: name.clone(), name }))
    }
}

pub struct Settings {
    pub me: Option<rune::AppHandle<Settings>>,
    accounts: accounts::Editors,
    pub store: Store,
    pub cfg: Config,
    pub island: Option<Host>,
    pub screens: Vec<String>,
    /// The select that is open, by key.
    open: Option<&'static str>,
    /// The tab row being dragged, and how far it has moved.
    dragging: Option<(usize, f32)>,
    /// The page the sidebar has selected.
    pub page: Page,
    bg_color: TextEdit,
    text_color: TextEdit,
    bg_image: TextEdit,
    vpn_lookup: TextEdit,
    pub new_city: TextEdit,
    pub ai_model: TextEdit,
    ai_url: TextEdit,
    api_key: TextEdit,
    new_app: AppField,
    pub hide_app: AppField,
    /// Installed apps, found once in the background.
    pub installed: Vec<QuickApp>,
    /// Each quick app's fields: its name and its group.
    apps: Vec<[TextEdit; 2]>,
    t3_name: TextEdit,
    t3_url: TextEdit,
    t3_token: TextEdit,
    workflow_name: TextEdit,
    workflow_urls: TextEdit,
    agent_dirs: TextEdit,
    cliproxy_dir: TextEdit,
    calendar_feeds: TextEdit,
    /// The folder to track being typed, and why the last one wasn't added.
    pub folder: TextEdit,
    folder_error: Option<String>,
    /// The vault's path being typed, and why the last one wasn't taken.
    pub vault: TextEdit,
    vault_error: Option<String>,
    /// Tracked folders the Island can't read now.
    pub away: Vec<PathBuf>,
    sure_url: TextEdit,
    sure_key: TextEdit,
    discord_id: TextEdit,
    discord_secret: TextEdit,
    stocks_currency: TextEdit,
    recorders: HashMap<Hotkey, ShortcutRecorderState>,
    /// The saved chords that could not be registered, at launch or on an import.
    refused: Vec<(Shortcut, ShortcutError)>,
    /// Why the OS won't let the FPS counter read frames, until it is turned off.
    pub fps_refused: Option<String>,
    /// The recorder last seen recording, and when.
    recording: Option<(Hotkey, Instant)>,
    /// A chord Ripple already uses, pressed into this recorder.
    clash: Option<(Hotkey, Shortcut)>,
    github_user: TextEdit,
    leetcode_user: TextEdit,
    pub new_profile: TextEdit,
    /// The search box at the top of the sidebar; while it has text, the page shows the matching rows.
    pub query: TextEdit,
    /// While a search builds the pages: the rows that match it, by label. `setting` fills it.
    found: RefCell<Option<Vec<(String, El)>>>,
    /// How the last export or import went.
    transfer: Option<String>,
    /// Whether the visualizer may hear the output, where the OS asks (`system::output_level_access`).
    pub audio_access: Option<AudioAccess>,
}

impl Settings {
    pub fn new(store: Store, island: Option<Host>, screens: &[Screen]) -> Settings {
        let cfg = store.get();
        let edit = |s: &str| TextEdit::new(s);
        Settings {
            me: None,
            accounts: accounts::Editors::new(&cfg),
            bg_color: edit(&cfg.bg_color),
            text_color: edit(&cfg.text_color),
            bg_image: edit(&cfg.bg_image),
            vpn_lookup: edit(&cfg.vpn_lookup),
            new_city: edit(""),
            ai_model: edit(&cfg.ai_model),
            ai_url: edit(&cfg.ai_url),
            api_key: TextEdit::new("").secure(),
            new_app: AppField::default(),
            hide_app: AppField::default(),
            installed: Vec::new(),
            apps: app_fields(&cfg),
            t3_name: edit(""),
            t3_url: edit(""),
            t3_token: TextEdit::new("").secure(),
            workflow_name: edit(""),
            workflow_urls: edit(""),
            agent_dirs: edit(&cfg.agent_dirs.join("\n")),
            cliproxy_dir: edit(&cfg.cliproxy_dir),
            calendar_feeds: edit(&cfg.calendar_feeds.join("\n")),
            folder: edit(""),
            folder_error: None,
            vault: edit(""),
            vault_error: None,
            away: Vec::new(),
            sure_url: edit(&cfg.sure_url),
            sure_key: TextEdit::new("").secure(),
            discord_id: edit(&cfg.discord_id),
            discord_secret: TextEdit::new("").secure(),
            stocks_currency: edit(&cfg.stocks_currency),
            recorders: recorders(&cfg, &[]),
            refused: Vec::new(),
            fps_refused: None,
            recording: None,
            clash: None,
            github_user: edit(&cfg.github_user),
            leetcode_user: edit(&cfg.leetcode_user),
            new_profile: edit(""),
            query: edit(""),
            found: RefCell::new(None),
            transfer: None,
            audio_access: system::output_level_access(),
            screens: screens.iter().map(|s| s.name.clone()).collect(),
            open: None,
            dragging: None,
            page: Page::General,
            island,
            store,
            cfg,
        }
    }

    fn save(&mut self, f: impl FnOnce(&mut Config)) {
        self.store.update(f);
        self.refresh();
        if let Some(island) = &self.island {
            island.update(|s, tx| {
                let presenting = s.cfg.presenting;
                s.reload();
                if s.cfg.presenting != presenting { s.presenting_changed(tx) }
            })
        }
    }

    /// Turns to a tab's own page.
    pub fn show_tab(&mut self, tab: Tab) {
        self.navigate(Page::Tab(tab), "");
    }

    fn navigate(&mut self, page: Page, query: &str) {
        self.open = None;
        self.clash = None;
        self.page = page;
        self.query.replace_text(query);
    }

    /// Shows the saved settings, the Island's own changes too (the sun's theme, a found device).
    pub fn refresh(&mut self) {
        self.cfg = self.store.get();
        self.audio_access = system::output_level_access();
        // A theme rewrites both colours, and a profile the image too; the fields show what it set unless one is being typed in.
        for (edit, value) in [(&mut self.bg_color, &self.cfg.bg_color), (&mut self.text_color, &self.cfg.text_color), (&mut self.bg_image, &self.cfg.bg_image)] {
            if !edit.focused && edit.text != *value { edit.replace_text(value) }
        }
    }

    /// Shows the quick apps anew once one came or went: their fields go by place.
    pub fn reset_apps(&mut self) {
        self.apps = app_fields(&self.cfg);
        self.recorders = recorders(&self.cfg, &self.refused);
        (self.recording, self.clash) = (None, None);
    }

    fn add_quick_app(&mut self) {
        let Some(app) = self.new_app.take() else { return };
        self.save(|c| c.quick_apps.push(app.into()));
        self.reset_apps();
    }

    fn add_hide_app(&mut self) {
        let Some(app) = self.hide_app.take() else { return };
        self.save(|c| if !c.hide_apps.contains(&app) { c.hide_apps.push(app) });
    }

    fn add_city(&mut self) {
        let name = self.new_city.text.clone();
        self.new_city.clear();
        self.save(|c| c.add_location(&name));
    }

    /// Tracks the typed folder. Whether it is there is for its watcher to find: a network folder
    /// could hang here.
    fn add_typed_folder(&mut self) {
        let typed = self.folder.text.trim().to_string();
        if typed.is_empty() { return }
        self.add_folder(crate::paths::expand_home(&rune::dirs::home().unwrap_or_default(), &typed));
        if self.folder_error.is_none() { self.folder.clear() }
    }

    /// Why `folder` can't be one Ripple works in, if it can't.
    fn refuses(&self, folder: &std::path::Path) -> Option<String> {
        if !folder.is_absolute() { Some("Type the folder's full path, or start it with ~".into()) }
        else if folder.to_str().is_none() { Some("That folder's name can't be saved".into()) }
        // Its Nextcloud downloads are deleted once they leave the Shelf.
        else if self.store.dir().is_some_and(|d| folder.starts_with(d)) { Some("Ripple keeps its own files there".into()) }
        else { None }
    }

    /// Opens the typed vault. Whether it is there is for the Island to find, off the UI thread.
    fn type_vault(&mut self) {
        let typed = self.vault.text.trim().to_string();
        if !typed.is_empty() { self.set_vault(crate::paths::expand_home(&rune::dirs::home().unwrap_or_default(), &typed)) }
    }

    fn set_vault(&mut self, folder: PathBuf) {
        self.vault_error = self.refuses(&folder);
        if self.vault_error.is_none() { self.vault.clear(); self.save(|c| c.obsidian_vault = folder) }
    }

    fn pick_vault(&mut self, tx: &mut Tx) {
        tx.open_folder(FileDialogOptions { title: "Choose your Obsidian vault".into(), ..Default::default() }, |s: &mut Settings, picked: FileDialogResult, _| match picked {
            Ok(Some(folder)) => s.set_vault(folder),
            Ok(None) => {}
            Err(e) => s.vault_error = Some(format!("Couldn't open the folder picker: {e}")),
        });
    }

    fn add_folder(&mut self, folder: PathBuf) {
        self.folder_error = self.refuses(&folder);
        if self.folder_error.is_none() { self.save(|c| if !c.shelf_folders.contains(&folder) { c.shelf_folders.push(folder) }) }
    }

    fn pick_folder(&mut self, tx: &mut Tx) {
        tx.open_folder(FileDialogOptions { title: "Track a folder".into(), ..Default::default() }, |s: &mut Settings, picked: FileDialogResult, _| match picked {
            Ok(Some(folder)) => s.add_folder(folder),
            Ok(None) => {}
            Err(e) => s.folder_error = Some(format!("Couldn't open the folder picker: {e}")),
        });
    }

    fn add_profile(&mut self) {
        let name = self.new_profile.text.clone();
        self.new_profile.clear();
        self.save(|c| c.add_profile(&name, crate::profiles::now()));
    }

    fn add_workflow(&mut self) {
        let name = self.workflow_name.text.trim().to_string();
        let urls: Vec<String> = self.workflow_urls.text.split(',').map(|u| u.trim().to_string()).filter(|u| !u.is_empty()).collect();
        if name.is_empty() || urls.is_empty() { return }
        self.save(|c| c.workflows.push(Workflow { name, urls }));
        self.workflow_name.clear();
        self.workflow_urls.clear();
    }

    /// A refused chord keeps the old one, and isn't saved. The old one goes once the new is
    /// registered and saved (`Island::release_hotkeys`).
    fn set_hotkey(&mut self, which: Hotkey, next: Option<&Shortcut>) -> Result<(), ShortcutError> {
        self.clash = None;
        if let Some(chord) = next {
            if Hotkey::of(&self.cfg, chord).is_some_and(|h| h != which) { return Err(ShortcutError::Conflict) }
            self.island.as_ref().ok_or(ShortcutError::NotRunning)?.hold_hotkey(chord.clone(), &which.name(&self.cfg))?;
            self.refused.retain(|r| r.0 != *chord);
        }
        self.save(|c| which.set_chord(c, next));
        Ok(())
    }

    /// The saved chords that could not be registered stay for the next launch; recording one again retries it.
    pub fn hotkeys_refused(&mut self, refused: Vec<(Shortcut, ShortcutError)>) {
        for state in self.recorders.values_mut() {
            if state.shortcut().is_some_and(|k| refused.iter().any(|r| r.0 == *k)) { state.mark_unregistered() }
        }
        self.refused.extend(refused);
    }

    /// Takes a chord Ripple already holds if a recorder is waiting for one, which then says what
    /// it is used for unless it is its own.
    pub fn recorded_own(&mut self, chord: &Shortcut) -> bool {
        // On X11 the press also takes focus away for a moment, which ends the recording, at times before it gets here.
        let just = self.recording.filter(|r| r.1.elapsed() < Duration::from_millis(500)).map(|r| r.0);
        let Some(which) = self.recorders.iter().find(|r| r.1.is_recording()).map(|r| *r.0).or(just) else { return false };
        if Hotkey::of(&self.cfg, chord) != Some(which) { self.clash = Some((which, chord.clone())) }
        if let Some(state) = self.recorders.get_mut(&which) { state.cancel() }
        true
    }

    /// The recorder for `which`, as each of its events reaches it.
    fn recorder_mut(&mut self, which: Hotkey) -> &mut ShortcutRecorderState {
        let state = self.recorders.entry(which).or_default();
        if state.is_recording() { self.recording = Some((which, Instant::now())) }
        state
    }

    /// What is wrong with the chord `which` shows, beyond what its recorder says itself.
    fn hotkey_note(&self, which: Hotkey, state: &ShortcutRecorderState) -> Option<String> {
        if state.error().is_some() { return None }
        let clash = self.clash.as_ref().filter(|c| c.0 == which).map(|c| &c.1);
        let chord = match clash { Some(chord) => chord, None if state.is_recording() => return None, None => state.shortcut()? };
        hotkeys::refusal(&self.cfg, which, chord, self.refused.iter().find(|r| r.0 == *chord).map(|r| &r.1))
    }

    /// Writes every setting to a file the user picks, readable by its owner only: it holds the
    /// API keys, tokens and passwords too.
    fn export(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions { title: "Export settings".into(), file_name: Some("ripple-settings.json".into()), ..Default::default() }.filter("Ripple settings", &["json"]);
        tx.save_file(options, |s: &mut Settings, picked: FileDialogResult, _| {
            s.transfer = match picked {
                Ok(Some(path)) => Some(match write_private(&path, &crate::config::export(&s.store.get())) {
                    Ok(()) => format!("Exported to {}", path.display()),
                    Err(e) => format!("Couldn't export: {e}"),
                }),
                Ok(None) => return,
                Err(e) => Some(format!("Couldn't export: {e}")),
            };
        });
    }

    /// Replaces every setting with an exported file's, once the whole file reads as settings.
    fn import(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions { title: "Import settings".into(), ..Default::default() }.filter("Ripple settings", &["json"]);
        tx.open_file(options, |s: &mut Settings, picked: FileDialogResult, tx| {
            let text = match picked {
                Ok(Some(path)) => std::fs::read_to_string(&path).map_err(|e| e.to_string()),
                Ok(None) => return,
                Err(e) => Err(e.to_string()),
            };
            match text.and_then(|t| crate::config::import(&t)) {
                Ok(cfg) => s.load(cfg, tx),
                Err(e) => s.transfer = Some(format!("Nothing changed: {e}")),
            }
        });
    }

    /// Takes on imported settings: saved, shown in every field, and told to the Island.
    fn load(&mut self, cfg: Config, _: &mut Tx) {
        // Those registered now stay as they are, whatever the file gives them to; the rest are tried, again if need be.
        let mut held = Hotkey::wanted(&self.cfg);
        held.retain(|h| !self.refused.iter().any(|r| r.0 == h.0));
        let mut new = Hotkey::wanted(&cfg);
        new.retain(|n| !held.iter().any(|h| h.0 == n.0));
        // Another machine's settings don't end this one's presentation.
        self.store.update(|c| *c = Config { presenting: c.presenting, ..cfg });
        let fresh = Settings::new(self.store.clone(), self.island.clone(), &[]);
        *self = Settings { me: self.me.clone(), screens: std::mem::take(&mut self.screens), installed: std::mem::take(&mut self.installed), away: std::mem::take(&mut self.away), page: self.page, ..fresh };
        self.save(|_| {});
        if let Some(island) = &self.island { island.hold_hotkeys(new) }
        self.transfer = Some("Imported".into());
    }

    fn t3_addable(&self) -> bool {
        let url = self.t3_url.text.trim();
        (url.starts_with("http://") || url.starts_with("https://")) && !self.t3_token.text.trim().is_empty()
    }

    fn add_t3_device(&mut self) {
        if !self.t3_addable() { return }
        let device = T3Device { name: self.t3_name.text.trim().into(), url: self.t3_url.text.trim().into(), token: self.t3_token.text.trim().into(), detected: false };
        self.save(|c| c.t3_devices.push(device));
        self.t3_name.clear();
        self.t3_url.clear();
        self.t3_token.clear();
    }
}

fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::File::options();
    file.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    let mut file = file.open(path)?;
    // `mode` only applies to a new file: one written over keeps its own.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
}

/// A field bound to a setting: it edits `edit`, and each change saves its text through `set`.
trait Binds {
    fn binds(self, edit: fn(&mut Settings) -> &mut TextEdit, set: fn(&mut Config, &str)) -> Self;
}

impl Binds for TextInput {
    fn binds(self, edit: fn(&mut Settings) -> &mut TextEdit, set: fn(&mut Config, &str)) -> TextInput {
        self.on_edit(edit).on_change(move |s: &mut Settings, _| { let v = edit(s).text.clone(); s.save(|c| set(c, &v)) })
    }
}

fn toggle_open(key: &'static str) -> impl Fn(&mut Settings) + Clone {
    move |s: &mut Settings| s.open = if s.open == Some(key) { None } else { Some(key) }
}

fn close(s: &mut Settings) { s.open = None }

fn app_field(i: usize, field: usize) -> impl for<'a> Fn(&'a mut Settings) -> &'a mut TextEdit {
    move |s| &mut s.apps[i][field]
}

fn app_fields(cfg: &Config) -> Vec<[TextEdit; 2]> {
    cfg.quick_apps.iter().map(|a| [TextEdit::new(&a.app.name), TextEdit::new(&a.group)]).collect()
}

fn recorders(cfg: &Config, refused: &[(Shortcut, ShortcutError)]) -> HashMap<Hotkey, ShortcutRecorderState> {
    Hotkey::all(cfg).map(|h| {
        let chord = h.chord(cfg);
        let off = chord.as_ref().is_some_and(|k| refused.iter().any(|r| r.0 == *k));
        let mut state = ShortcutRecorderState::new(chord);
        if off { state.mark_unregistered() }
        (h, state)
    }).collect()
}

/// Records the chord for `which`, and says below why one is refused or off.
fn recorder(s: &Settings, k: &Kit, which: Hotkey) -> El {
    let state = s.recorders.get(&which).cloned().unwrap_or_default();
    let label = which.name(&s.cfg);
    let used = state.refused().and_then(|chord| hotkeys::refusal(&s.cfg, which, chord, state.error()));
    let control = ShortcutRecorder::new(format!("hotkey-{which:?}"), &state, move |s: &mut Settings| s.recorder_mut(which))
        .label(label).width(190.0)
        .error_message(move |e, chord| used.clone().unwrap_or_else(|| rune_kit::shortcut_error_message(e, chord)))
        .on_change(move |s: &mut Settings, k: Option<&Shortcut>, _: &mut Tx| s.set_hotkey(which, k)).build(k);
    let note = s.hotkey_note(which, &state);
    col().key(format!("recorder-{which:?}")).w(190.0).gap(4.0).child(control)
        .children(note.map(|n| text(n).key("note").role("alert").font(k.ty.small_medium).color(k.c.danger.fg).wrap().w_full()))
}

/// A select of fixed choices: `(value, label)` pairs, saving the chosen value through `set`.
#[allow(clippy::too_many_arguments)] // one call per setting reads better than a builder here
fn choice(s: &Settings, k: &Kit, layer: &mut Vec<El>, key: &'static str, label: &str, options: &[(&'static str, &'static str)], current: &str, set: fn(&mut Config, &str)) -> El {
    let labels: Vec<&str> = options.iter().map(|o| o.1).collect();
    let options = options.to_vec();
    Select::new(key, &labels).label(label).width(190.0)
        .current(options.iter().find(|o| o.0 == current).map(|o| o.1))
        .open(s.open == Some(key)).on_toggle(toggle_open(key)).on_close(close)
        .on_choose(move |s: &mut Settings, label: &str, _: &mut Tx| {
            s.open = None;
            if let Some(&(value, _)) = options.iter().find(|o| o.1 == label) { s.save(|c| set(c, value)) }
        })
        .build(k, layer)
}

/// A `choice` over a fixed set of values.
fn pick<T: Copy + PartialEq + 'static>(s: &Settings, k: &Kit, layer: &mut Vec<El>, key: &'static str, label: &str, all: &[T], current: T, name: fn(T) -> &'static str, set: fn(&mut Config, T)) -> El {
    let labels: Vec<&str> = all.iter().map(|v| name(*v)).collect();
    let all = all.to_vec();
    Select::new(key, &labels).label(label).width(190.0)
        .current(Some(name(current)))
        .open(s.open == Some(key)).on_toggle(toggle_open(key)).on_close(close)
        .on_choose(move |s: &mut Settings, label: &str, _: &mut Tx| {
            s.open = None;
            if let Some(&value) = all.iter().find(|v| name(**v) == label) { s.save(|c| set(c, value)) }
        })
        .build(k, layer)
}

fn switch(k: &Kit, label: &str, on: bool, flip: fn(&mut Config)) -> El {
    Switch::new(on).label(label).hide_label().on_toggle(move |s: &mut Settings| s.save(flip)).build(k)
}

/// A switch on its own labelled row.
fn toggle(s: &Settings, k: &Kit, label: &str, on: bool, flip: fn(&mut Config)) -> El {
    setting(s, label, switch(k, label, on, flip).a11y_hidden())
}

fn setting(s: &Settings, label: &str, control: El) -> El {
    let fg = s.cfg.text().alpha(1.0);
    found(s, label, row().key(label.to_string()).w_full().min_h(40.0).gap(12.0).center_y().justify_between()
        // Wraps instead of hiding under the control when the window is narrow.
        .child(text(label).font(s.cfg.font(14.0, 500.0)).color(fg.alpha(0.85)).wrap().shrink())
        .child(control))
}

/// A setting whose label sits above its control, for a wide field.
fn stacked(s: &Settings, label: &str, control: El) -> El {
    let fg = s.cfg.text().alpha(1.0);
    found(s, label, col().key(label.to_string()).w_full().gap(6.0).pt(4.0)
        .child(text(label).font(s.cfg.font(14.0, 500.0)).color(fg.alpha(0.85)))
        .child(control))
}

/// An `AppField` with its add button, and the installed apps that match it.
#[allow(clippy::too_many_arguments)] // as `choice`
fn add_app(s: &Settings, k: &Kit, key: &'static str, label: &str, placeholder: &str, field: &AppField, at: fn(&mut Settings) -> &mut AppField, add: fn(&mut Settings)) -> Vec<El> {
    let (cfg, fg) = (&s.cfg, s.cfg.text().alpha(1.0));
    let mut rows = vec![
        row().key(key).w_full().gap(8.0).center_y()
            .child(TextInput::new(&field.edit).label(label).placeholder(placeholder)
                .on_edit(move |s: &mut Settings| &mut at(s).edit)
                .on_change(move |s: &mut Settings, _| at(s).picked = None)
                .on_submit(move |s: &mut Settings, _| add(s))
                .build(k).grow(1.0))
            .child(IconButton::new(&icons::PLUS).label(label).on_press(add).build(k)),
    ];
    let suggestions = field.suggestions(&s.installed);
    if !suggestions.is_empty() {
        rows.push(suggestions.into_iter().enumerate().fold(col().key(format!("{key}-suggestions")).w_full().padding(4.0).radius(12.0).fill(fg.alpha(0.05)).border(1.0, fg.alpha(0.13)), |list, (i, app)| {
            list.child(
                col().key(format!("{key}-suggestion-{i}")).role("button").label(app.name.clone()).focusable(true).w_full().px(12.0).py(6.0).radius(8.0).hover(fg.alpha(0.07))
                    .child(text(&app.name).font(cfg.font(13.0, 600.0)).color(fg))
                    // A path can name the user.
                    .children((!cfg.presenting).then(|| text(&app.launch).font(cfg.font(11.0, 400.0)).color(fg.alpha(0.4)).truncate()))
                    .on_press(move |s: &mut Settings| { let f = at(s); f.edit.replace_text(&app.name); f.picked = Some(app.clone()) }),
            )
        }));
    }
    rows
}

/// A labelled row as it is, or while a search builds the pages, kept aside when it matches.
fn found(s: &Settings, label: &str, row: El) -> El {
    let mut found = s.found.borrow_mut();
    let Some(rows) = found.as_mut() else { return row };
    // Tabs share sections (Nextcloud's): each row shows once.
    if matches(&s.query.text, label) && !rows.iter().any(|r| r.0 == label) { rows.push((label.to_string(), row)) }
    el()
}

/// Every word of the search is in the label, in any case.
pub fn matches(query: &str, label: &str) -> bool {
    let label = label.to_lowercase();
    query.split_whitespace().all(|w| label.contains(&w.to_lowercase()))
}

fn section(s: &Settings, key: &str, title: &str, rows: Vec<El>) -> El {
    let fg = s.cfg.text().alpha(1.0);
    let card = rows.into_iter().fold(
        col().w_full().gap(6.0).px(16.0).py(12.0).radius(12.0).fill(fg.alpha(0.04)).border(1.0, fg.alpha(0.08)),
        El::child,
    );
    col().key(key.to_string()).w_full().gap(8.0)
        .child(text(title).font(s.cfg.font(12.0, 600.0)).color(fg.alpha(0.5)).px(4.0))
        .child(card)
}

/// A horizontal slider: `value` in `min..=max`, moved while dragging and saved on release.
fn slider(s: &Settings, key: &'static str, label: &str, (min, max, step): (f32, f32, f32), get: fn(&Config) -> f32, set: fn(&mut Config, f32)) -> El {
    let fg = s.cfg.text().alpha(1.0);
    let value = get(&s.cfg);
    let (w, knob) = (220.0, 16.0);
    let travel = w - knob;
    let t = ((value - min) / (max - min)).clamp(0.0, 1.0);
    let at = move |x: f32| {
        let v = min + ((x - knob / 2.0) / travel).clamp(0.0, 1.0) * (max - min);
        (v / step).round() * step
    };
    el().key(key).role("slider").label(label).focusable(true)
        .range_value(f64::from(value), f64::from(min), f64::from(max)).range_step(f64::from(step))
        .on_step(move |s: &mut Settings, steps, _| {
            let v = (get(&s.cfg) + steps as f32 * step).clamp(min, max);
            s.save(|c| set(c, v));
        })
        .size(w, 22.0)
        .on_drag(move |s: &mut Settings, d: &mut Drag, tx| {
            tx.instant();
            if d.phase == Phase::Down { d.data = get(&s.cfg) }
            if d.cancelled() { set(&mut s.cfg, d.data); return }
            set(&mut s.cfg, at(d.x));
            if d.phase == Phase::Up {
                let v = get(&s.cfg);
                s.save(|c| set(c, v));
            }
        })
        .child(el().size(w, 4.0).absolute(0.0, 9.0).radius(2.0).fill(fg.alpha(0.15)).a11y_hidden())
        .child(el().size(knob / 2.0 + t * travel, 4.0).absolute(0.0, 9.0).radius(2.0).fill(fg).a11y_hidden())
        .child(el().size(knob, knob).absolute(t * travel, 3.0).radius(knob / 2.0).fill(fg).shadow(1.0, 3.0, Color::BLACK.alpha(0.3)).a11y_hidden())
}

/// A tab row's height plus the gap to the next.
const TAB_ROW: f32 = 42.0;
const TAB_PITCH: f32 = TAB_ROW + 6.0;

/// Where a row dragged `dy` points from index `from` lands among `count` rows.
fn drop_index(from: usize, dy: f32, count: usize) -> usize {
    (from as f32 + (dy / TAB_PITCH).round()).clamp(0.0, count.saturating_sub(1) as f32) as usize
}

/// The rows a dragged row passes step aside on their springs, and the dropped row slides into
/// its place; the dragged row itself follows the pointer exactly (`Anim::INSTANT` in the view).
fn drag_tab(s: &mut Settings, from: usize, d: &mut Drag, tx: &mut Tx) {
    tx.animated();
    match d.phase {
        Phase::Down => s.dragging = None,
        Phase::Move => s.dragging = Some((from, d.dy)),
        Phase::Up => {
            s.dragging = None;
            if d.cancelled() { return }
            let to = drop_index(from, d.dy, s.cfg.tab_order.len());
            if to != from { s.save(|c| c.move_tab(from, to)) }
        }
    }
}

/// The pages for the whole app, above the tabs' in the sidebar.
const APP_PAGES: [Page; 4] = [Page::General, Page::Tabs, Page::Appearance, Page::Features];

/// The tabs' own pages, in the dock's order.
fn tab_pages(cfg: &Config) -> impl Iterator<Item = Page> + '_ {
    cfg.tab_order.iter().filter(|&&t| has_panel(t)).map(|&t| Page::Tab(t))
}

/// A part of a tab's settings page; tabs that share a feature share its section.
#[derive(Clone, Copy)]
enum Section { Search, Weather, Water, Music, Contributions, QuickApps, Workflows, Ai, T3, Limits, Accounts(Target), EventAlerts, CalendarLinks, Sure, Discord, Pomodoro, TrackedFolders, Vault }


/// A tab's settings page, top to bottom; empty for a tab without one.
fn sections(tab: Tab) -> &'static [Section] {
    match tab {
        Tab::Search => &[Section::Search],
        // The Overview's weather and the Weather tab both read these.
        Tab::Overview => &[Section::Weather, Section::Water, Section::Music, Section::Contributions],
        Tab::Weather => &[Section::Weather],
        Tab::Workflows => &[Section::QuickApps, Section::Workflows],
        // Translate asks the Assistant's provider.
        Tab::Assistant | Tab::Translate => &[Section::Ai],
        Tab::T3 => &[Section::T3],
        Tab::Limits => &[Section::Limits],
        Tab::Notes => &[Section::Accounts(Target::Notes)],
        Tab::Tasks => &[Section::Accounts(Target::Tasks)],
        Tab::Calendar => &[Section::Accounts(Target::Calendar), Section::EventAlerts, Section::CalendarLinks],
        Tab::Shelf => &[Section::TrackedFolders, Section::Accounts(Target::Shelf)],
        Tab::Stocks => &[Section::Sure],
        Tab::Discord => &[Section::Discord],
        Tab::Obsidian => &[Section::Vault],
        Tab::Pomodoro => &[Section::Pomodoro],
        Tab::Clipboard | Tab::Stremflix | Tab::System | Tab::Plugins | Tab::Calculator | Tab::Habits | Tab::ScreenTime | Tab::Clocks | Tab::Colors | Tab::ScreenText | Tab::Teleprompter | Tab::Agents | Tab::Controls | Tab::Call => &[],
    }
}

impl Section {
    /// The title of one hidden while presenting: it names accounts, people or places, or holds keys.
    fn private(self) -> Option<&'static str> {
        match self {
            Section::Weather => Some("Weather"),
            Section::Contributions => Some("Contribution graphs"),
            Section::Ai => Some("Integrations"),
            Section::T3 => Some("T3 Code devices"),
            Section::Limits => Some("Accounts"),
            Section::Accounts(_) => Some("Accounts"),
            Section::CalendarLinks => Some("Calendar links"),
            Section::Sure => Some("Sure"),
            Section::Discord => Some("Discord app"),
            Section::TrackedFolders => Some("Tracked folders"),
            Section::Vault => Some("Obsidian vault"),
            Section::Search | Section::Water | Section::Music | Section::QuickApps | Section::Workflows | Section::EventAlerts | Section::Pomodoro => None,
        }
    }
}

/// What `field` builds, or while presenting a line that says it is hidden.
fn unless_presenting(s: &Settings, field: impl FnOnce() -> El) -> El {
    if !s.cfg.presenting { return field() }
    text("Hidden while presenting").font(s.cfg.font(13.0, 500.0)).color(s.cfg.text().alpha(0.6))
}

fn has_panel(tab: Tab) -> bool { !sections(tab).is_empty() }

fn panel(s: &Settings, k: &Kit, layer: &mut Vec<El>, tab: Tab) -> Vec<El> {
    sections(tab).iter().map(|part| section_of(s, k, layer, *part)).collect()
}

fn section_of(s: &Settings, k: &Kit, layer: &mut Vec<El>, part: Section) -> El {
    let cfg = &s.cfg;
    let fg = cfg.text().alpha(1.0);
    if cfg.presenting && let Some(title) = part.private() {
        return section(s, &format!("hidden-{title}"), title, vec![row().w_full().min_h(40.0).gap(12.0).center_y().justify_between()
            .child(text("Hidden while presenting").font(cfg.font(14.0, 500.0)).color(fg.alpha(0.6)).wrap().shrink())
            .child(Button::new("Turn off privacy").on_press(|s: &mut Settings| s.save(|c| c.presenting = false)).build(k))]);
    }
    match part {
        Section::Search => {
            let engines: Vec<(&str, &str)> = SEARCH_ENGINES.iter().map(|e| (e.0, e.1)).collect();
            section(s, "search", "Search", vec![
                setting(s, "Search engine", choice(s, k, layer, "engine", "Search engine", &engines, &cfg.search_engine, |c, v| c.search_engine = v.into())),
            ])
        }
        Section::Weather => {
            let mut rows = vec![stacked(s, "Locations", row().key("add-city").w_full().gap(8.0).center_y()
                .child(TextInput::new(&s.new_city).label("Add a city").placeholder("City, ST, Country")
                    .on_edit(|s: &mut Settings| &mut s.new_city).on_submit(|s: &mut Settings, _| s.add_city()).build(k).grow(1.0))
                .child(IconButton::new(&icons::PLUS).label("Add a city").on_press(Settings::add_city).build(k)))];
            for city in &cfg.locations {
                let (show, remove) = (city.clone(), city.clone());
                let used = if *city == cfg.location { text("Shown").font(cfg.font(12.0, 500.0)).color(fg.alpha(0.6)) } else {
                    Button::new("Show").variant(ButtonVariant::Ghost).on_press(move |s: &mut Settings| s.save(|c| c.location = show.clone())).build(k).label(format!("Show {city}"))
                };
                rows.push(row().key(format!("city-{city}")).w_full().min_h(40.0).gap(8.0).center_y()
                    .child(text(city).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)).grow(1.0).min_w(0.0).truncate())
                    .child(used)
                    .child(IconButton::new(&icons::TRASH).label(format!("Remove {city}")).on_press(move |s: &mut Settings| s.save(|c| c.remove_location(&remove))).build(k)));
            }
            rows.extend([
                setting(s, "Unit", pick(s, k, layer, "unit", "Unit", &WeatherUnit::ALL, cfg.weather_unit, WeatherUnit::label, |c, v| c.weather_unit = v)),
                toggle(s, k, "Alert before rain or snow", cfg.rain_alerts, |c| c.rain_alerts = !c.rain_alerts),
            ]);
            section(s, "weather", "Weather", rows)
        }
        Section::Water => section(s, "water", "Water", vec![
            setting(s, &format!("Daily goal ({} glasses)", cfg.water_goal), slider(s, "water-goal", "Daily goal", (1.0, 20.0, 1.0), |c| c.water_goal as f32, |c, v| c.water_goal = v as u32)).key("water-goal-row"),
            toggle(s, k, "Hourly reminders", cfg.water_reminders, |c| c.water_reminders = !c.water_reminders),
            setting(s, &format!("From {}:00", cfg.water_from), slider(s, "water-from", "Reminders from", (0.0, 24.0, 1.0), |c| c.water_from as f32, |c, v| c.water_from = v as u32)).key("water-from-row"),
            setting(s, &format!("Until {}:00", cfg.water_to), slider(s, "water-to", "Reminders until", (0.0, 24.0, 1.0), |c| c.water_to as f32, |c, v| c.water_to = v as u32)).key("water-to-row"),
        ]),
        Section::Pomodoro => section(s, "pomodoro", "Pomodoro", vec![
            setting(s, &format!("Focus ({} min)", cfg.pomodoro_focus), slider(s, "pomodoro-focus", "Focus minutes", (1.0, 120.0, 1.0), |c| c.pomodoro_focus as f32, |c, v| c.pomodoro_focus = v as u32)).key("pomodoro-focus-row"),
            setting(s, &format!("Break ({} min)", cfg.pomodoro_break), slider(s, "pomodoro-break", "Break minutes", (1.0, 60.0, 1.0), |c| c.pomodoro_break as f32, |c, v| c.pomodoro_break = v as u32)).key("pomodoro-break-row"),
            setting(s, &match cfg.pomodoro_long_break { 0 => "Long break every 4th (off)".to_string(), m => format!("Long break every 4th ({m} min)") },
                slider(s, "pomodoro-long-break", "Long break minutes", (0.0, 60.0, 1.0), |c| c.pomodoro_long_break as f32, |c, v| c.pomodoro_long_break = v as u32)).key("pomodoro-long-break-row"),
            toggle(s, k, "Sound when a phase or timer ends", cfg.timer_sound, |c| c.timer_sound = !c.timer_sound),
        ]),
        Section::Music => {
            let mut rows = vec![toggle(s, k, "Synced lyrics (from LRCLIB)", cfg.lyrics, |c| c.lyrics = !c.lyrics)];
            let label = "Visualizer follows the sound";
            let note = |t: &str| text(t).font(cfg.font(13.0, 400.0)).color(fg.alpha(0.6));
            match s.audio_access {
                None => {}
                Some(AudioAccess::Allowed) => rows.push(setting(s, label, note("Allowed"))),
                Some(AudioAccess::Unasked) => rows.push(setting(s, label, note("Asked when music plays"))),
                Some(AudioAccess::Denied) => rows.extend([
                    setting(s, label, Button::new("Open System Settings").on_press(|_: &mut Settings| system::open_output_level_settings()).build(k).label("Allow system audio recording")),
                    text("Turn Ripple on under System Audio Recording Only; the bars follow the sound from the next song. Ripple only measures how loud the output is, and records nothing.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                ]),
            }
            section(s, "music", "Music", rows)
        }
        Section::Contributions => section(s, "contributions", "Contribution graphs", vec![
            setting(s, "GitHub user", TextInput::new(&s.github_user).label("GitHub user").placeholder("octocat").width(Some(200.0))
                .binds(|s| &mut s.github_user, |c, v| c.github_user = v.trim().into()).build(k)),
            setting(s, "LeetCode user", TextInput::new(&s.leetcode_user).label("LeetCode user").placeholder("User name").width(Some(200.0))
                .binds(|s| &mut s.leetcode_user, |c, v| c.leetcode_user = v.trim().into()).build(k)),
        ]),
        Section::QuickApps => {
            let mut apps = add_app(s, k, "add-app", "Add app", "Add app, like Apple Music", &s.new_app, |s| &mut s.new_app, Settings::add_quick_app);
            for (i, [name, group]) in s.apps.iter().enumerate() {
                let names = row().key("name").w_full().gap(8.0).center_y()
                    .child(TextInput::new(name).label(format!("Quick app {}", i + 1)).plain()
                        .on_edit(app_field(i, 0))
                        .on_change(move |s: &mut Settings, _| {
                            let name = s.apps[i][0].text.clone();
                            s.save(|c| if let Some(a) = c.quick_apps.get_mut(i) { a.app = QuickApp { launch: name.clone(), name } });
                        })
                        .build(k).grow(1.0).min_w(0.0))
                    .child(IconButton::new(&icons::TRASH).label(format!("Remove quick app {}", i + 1))
                        .on_press(move |s: &mut Settings| { s.save(|c| { if i < c.quick_apps.len() { c.quick_apps.remove(i); } }); s.reset_apps() }).build(k));
                let more = row().key("more").w_full().gap(8.0).items_start()
                    .child(TextInput::new(group).label(format!("Group of quick app {}", i + 1)).placeholder("Group").width(None)
                        .on_edit(app_field(i, 1))
                        .on_change(move |s: &mut Settings, _| {
                            let group = s.apps[i][1].text.clone();
                            s.save(|c| if let Some(a) = c.quick_apps.get_mut(i) { a.group = group });
                        })
                        .build(k).h(32.0).grow(1.0).min_w(0.0))
                    .child(recorder(s, k, Hotkey::App(i)));
                apps.push(col().key(format!("app-{i}")).w_full().gap(4.0).pt(8.0).border_sides([1.0, 0.0, 0.0, 0.0], fg.alpha(0.05)).child(names).child(more));
            }
            section(s, "quick-apps", "Quick apps", apps)
        }
        Section::Workflows => {
            let mut workflows = vec![
                text("Workflow name").font(cfg.font(14.0, 500.0)).color(fg.alpha(0.8)),
                TextInput::new(&s.workflow_name).width(None).label("Workflow name").placeholder("e.g. Work Tools").on_edit(|s: &mut Settings| &mut s.workflow_name).build(k),
                text("Apps or URLs, comma separated").font(cfg.font(14.0, 500.0)).color(fg.alpha(0.8)).mt(10.0),
                TextArea::new(&s.workflow_urls).width(None).label("Apps or URLs").placeholder("e.g. Spotify, docs.google.com").rows(2).on_edit(|s: &mut Settings| &mut s.workflow_urls).build(k),
                row().child(Button::new("Save workflow").variant(ButtonVariant::Contrast).on_press(Settings::add_workflow).build(k)),
            ];
            for (i, wf) in cfg.workflows.iter().enumerate() {
                workflows.push(
                    row().key(format!("workflow-{i}-{}", wf.name)).w_full().py(8.0).gap(10.0).center_y().justify_between()
                        .border_sides([0.0, 0.0, 1.0, 0.0], fg.alpha(0.05))
                        .child(col().shrink().min_w(0.0)
                            .child(text(&wf.name).font(cfg.font(14.0, 600.0)).color(fg).truncate())
                            .child(text(format!("{} items", wf.urls.len())).font(cfg.font(11.0, 400.0)).color(fg.alpha(0.6))))
                        .child(Button::new("Remove").variant(ButtonVariant::Ghost).icon(&icons::TRASH)
                            .on_press(move |s: &mut Settings| s.save(|c| { if i < c.workflows.len() { c.workflows.remove(i); } })).build(k)),
                );
            }
            section(s, "workflows", "Workflows", workflows)
        }
        Section::Ai => section(s, "integrations", "Integrations", vec![
            setting(s, "AI provider", {
                let labels: Vec<&str> = PROVIDERS.iter().map(|p| p.label).collect();
                Select::new("provider", &labels).label("AI provider").width(190.0)
                    .current(Some(cfg.provider().label))
                    .open(s.open == Some("provider")).on_toggle(toggle_open("provider")).on_close(close)
                    .on_choose(move |s: &mut Settings, label: &str, _: &mut Tx| {
                        s.open = None;
                        let Some(provider) = PROVIDERS.iter().find(|p| p.label == label) else { return };
                        s.save(|c| { c.ai_provider = provider.id.into(); c.ai_model = provider.model.into(); c.ai_url.clear() });
                        s.ai_model.replace_text(provider.model);
                        s.ai_url.clear();
                        s.api_key.clear();
                    })
                    .build(k, layer)
            }),
            stacked(s, "AI model", TextInput::new(&s.ai_model).width(None).label("AI model").placeholder(cfg.provider().model)
                .binds(|s| &mut s.ai_model, |c, v| c.ai_model = v.into()).build(k)),
            stacked(s, "Base URL", TextInput::new(&s.ai_url).width(None).label("Base URL").placeholder(cfg.provider().url)
                .binds(|s| &mut s.ai_url, |c, v| c.ai_url = v.trim().into()).build(k)),
            stacked(s, "API key", TextInput::new(&s.api_key).width(None).label("API key").secure().read_only(cfg.provider().key_hint.is_empty())
                .placeholder(match cfg.provider().key_hint { "" => "Not needed", _ if !cfg.api_key().is_empty() => "Saved", hint => hint })
                .binds(|s| &mut s.api_key, Config::set_api_key).build(k)),
        ]),
        Section::T3 => {
            let mut t3 = vec![text("T3 Code on this computer is added by itself; removing it here doesn't end its session, so revoke it in T3's Sharing & access. For another device, run `t3 auth session issue --token-only` there.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6))];
            for (i, d) in cfg.t3_devices.iter().enumerate() {
                t3.push(setting(s, d.label(), IconButton::new(&icons::TRASH).label(format!("Remove {}", d.label()))
                    .on_press(move |s: &mut Settings| s.save(|c| { if i < c.t3_devices.len() && c.t3_devices.remove(i).detected { c.t3_detected = true } })).build(k)));
            }
            t3.push(TextInput::new(&s.t3_name).width(None).label("Device name").placeholder("Name (e.g. Laptop)").on_edit(|s: &mut Settings| &mut s.t3_name).build(k));
            t3.push(TextInput::new(&s.t3_url).width(None).label("Device URL").placeholder("http://127.0.0.1:3773").on_edit(|s: &mut Settings| &mut s.t3_url).build(k));
            t3.push(TextInput::new(&s.t3_token).width(None).label("Bearer token").secure().placeholder("Bearer token").on_edit(|s: &mut Settings| &mut s.t3_token).on_submit(|s: &mut Settings, _| s.add_t3_device()).build(k));
            t3.push(row().child(Button::new("Add device").variant(ButtonVariant::Contrast).disabled(!s.t3_addable()).on_press(Settings::add_t3_device).build(k)));
            section(s, "t3", "T3 Code devices", t3)
        }
        Section::Limits => section(s, "limits", "Accounts", vec![
            text("Each CLI's own sign-in is found by itself. Add more accounts here.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)),
            text("More Claude Code or Codex config folders, one per line").font(cfg.font(14.0, 500.0)).color(fg.alpha(0.8)).mt(10.0),
            TextArea::new(&s.agent_dirs).width(None).label("Claude Code or Codex config folders").placeholder("~/.claude-work").rows(3)
                .on_edit(|s: &mut Settings| &mut s.agent_dirs)
                .on_change(|s: &mut Settings, _| { let v = s.agent_dirs.text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(); s.save(|c| c.agent_dirs = v) }).build(k),
            text("CLIProxyAPI auth folder").font(cfg.font(14.0, 500.0)).color(fg.alpha(0.8)).mt(10.0),
            TextInput::new(&s.cliproxy_dir).width(None).label("CLIProxyAPI auth folder").placeholder("~/.cli-proxy-api")
                .binds(|s| &mut s.cliproxy_dir, |c, v| c.cliproxy_dir = v.trim().into()).build(k),
        ]),
        Section::Accounts(target) => accounts::view(s, k, target),
        Section::TrackedFolders => {
            let mut list = col().key("tracked-folders-list").w_full().gap(6.0)
                .child(row().key("add-folder").w_full().gap(8.0).center_y()
                    .child(TextInput::new(&s.folder).label("Folder to track").placeholder("~/Downloads")
                        .on_edit(|s: &mut Settings| &mut s.folder).on_change(|s: &mut Settings, _| s.folder_error = None)
                        .on_submit(|s: &mut Settings, _| s.add_typed_folder()).build(k).grow(1.0))
                    .child(IconButton::new(&icons::PLUS).label("Track folder").on_press(Settings::add_typed_folder).build(k))
                    .child(Button::new("Choose…").on_press(Settings::pick_folder).build(k)));
            if let Some(e) = &s.folder_error { list = list.child(text(e).key("folder-error").font(cfg.font(12.0, 500.0)).color(fg.alpha(0.8)).wrap()) }
            for (i, folder) in cfg.shelf_folders.iter().enumerate() {
                let name = folder.display().to_string();
                let mut label = col().shrink().min_w(0.0).child(text(&name).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)).truncate());
                if s.away.contains(folder) { label = label.child(text("Can't be read now").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6))) }
                list = list.child(row().key(format!("tracked-folder-{i}")).w_full().gap(8.0).center_y().justify_between().child(label)
                    .child(IconButton::new(&icons::TRASH).label(format!("Stop tracking {name}"))
                        .on_press(move |s: &mut Settings| s.save(|c| { if i < c.shelf_folders.len() { c.shelf_folders.remove(i); } })).build(k).key(format!("untrack-folder-{i}"))));
            }
            section(s, "tracked-folders", "Tracked folders", vec![
                text(format!("A file that is new in one of these folders joins the Shelf once it is fully written, and stays where it is. Files already there, files that arrive while Ripple is closed, hidden files and subfolders don't. The Shelf keeps the newest {} and never syncs them to the cloud.", tabs::SHELF_TRACKED)).font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                stacked(s, "Add new files in these folders to the Shelf", list),
            ])
        }
        Section::Vault => {
            let mut rows = vec![text("Ripple shows this folder's Markdown notes in the Obsidian tab and saves your edits to them. Edits made in Obsidian appear while the tab is open. If a note changes in both at once, Ripple leaves the file alone and asks.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap()];
            if !cfg.obsidian_vault.as_os_str().is_empty() {
                rows.push(row().key("vault-now").w_full().gap(8.0).center_y().justify_between()
                    .child(text(cfg.obsidian_vault.display().to_string()).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)).shrink().min_w(0.0).truncate())
                    .child(IconButton::new(&icons::TRASH).label("Stop using this vault").on_press(|s: &mut Settings| s.save(|c| c.obsidian_vault = PathBuf::new())).build(k).key("forget-vault")));
            }
            let mut pick = col().key("vault-pick").w_full().gap(6.0).child(row().key("set-vault").w_full().gap(8.0).center_y()
                .child(TextInput::new(&s.vault).label("Vault folder").placeholder("~/Documents/My Vault")
                    .on_edit(|s: &mut Settings| &mut s.vault).on_change(|s: &mut Settings, _| s.vault_error = None)
                    .on_submit(|s: &mut Settings, _| s.type_vault()).build(k).grow(1.0))
                .child(Button::new("Use").on_press(Settings::type_vault).build(k).label("Use this vault"))
                .child(Button::new("Choose…").on_press(Settings::pick_vault).build(k)));
            if let Some(e) = &s.vault_error { pick = pick.child(text(e).key("vault-error").font(cfg.font(12.0, 500.0)).color(fg.alpha(0.8)).wrap()) }
            rows.push(stacked(s, "Vault folder", pick));
            section(s, "obsidian", "Obsidian vault", rows)
        }
        Section::EventAlerts => section(s, "event-alerts", "Alerts", vec![
            setting(s, &match cfg.event_alert_minutes { 0 => "Alert before events: off".to_string(), m => format!("Alert {m} min before events") },
                slider(s, "event-alert", "Minutes before an event its alert shows", (0.0, 60.0, 5.0), |c| c.event_alert_minutes as f32, |c, v| c.event_alert_minutes = v as u32)).key("event-alert-row"),
            text("A meeting link in an event's title adds a Join button to its alert.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)),
        ]),
        Section::CalendarLinks => section(s, "calendar-feeds", "Calendar links", vec![
            text("ICS links from Google Calendar (Secret address in iCal format), Outlook (Publish a calendar) or iCloud (Public Calendar), one per line. Their events show read-only.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
            TextArea::new(&s.calendar_feeds).width(None).label("Calendar links").placeholder("https://calendar.google.com/calendar/ical/…/basic.ics").rows(3)
                .on_edit(|s: &mut Settings| &mut s.calendar_feeds)
                .on_change(|s: &mut Settings, _| { let v = s.calendar_feeds.text.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect(); s.save(|c| c.calendar_feeds = v) }).build(k),
        ]),
        Section::Sure => section(s, "sure", "Sure", vec![
            text("The portfolio comes from Sure's investment and crypto accounts. Make a Read Only key in Sure under Settings → API Keys.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
            stacked(s, "Sure server", TextInput::new(&s.sure_url).width(None).label("Sure server").placeholder("https://app.sure.am")
                .binds(|s| &mut s.sure_url, |c, v| c.sure_url = v.trim().into()).build(k)),
            stacked(s, "Sure API key", TextInput::new(&s.sure_key).width(None).label("Sure API key").secure().placeholder(if cfg.sure_key.is_empty() { "API key" } else { "Saved" })
                .binds(|s| &mut s.sure_key, |c, v| c.sure_key = v.trim().into()).build(k)),
            setting(s, "Portfolio currency", TextInput::new(&s.stocks_currency).label("Base currency").placeholder("USD").width(Some(120.0))
                .binds(|s| &mut s.stocks_currency, |c, v| c.stocks_currency = v.trim().to_uppercase()).build(k)),
            text("Accounts in other currencies convert at Frankfurter's reference rates before the totals.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
        ]),
        Section::Discord => section(s, "discord", "Discord app", vec![
            text(&format!("Discord lets only an app's own testers read voice over RPC, so Ripple uses yours. In the Discord Developer Portal, make an application, add {} as an OAuth2 redirect, and paste its client ID and secret here. Discord asks once to approve it.", crate::discord::REDIRECT))
                .font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
            stacked(s, "Client ID", TextInput::new(&s.discord_id).width(None).label("Client ID").placeholder("123456789012345678")
                // Another app's token is no good: the next connection asks again.
                .binds(|s| &mut s.discord_id, |c, v| { let v = v.trim(); if c.discord_id != v { c.discord_token = None } c.discord_id = v.into() }).build(k)),
            stacked(s, "Client secret", TextInput::new(&s.discord_secret).width(None).label("Client secret").secure().placeholder(if cfg.discord_secret.is_empty() { "Client secret" } else { "Saved" })
                .binds(|s| &mut s.discord_secret, |c, v| c.discord_secret = v.trim().into()).build(k)),
        ]),
    }
}

/// The profiles: which is in use, and when each comes into use by itself.
fn profiles(s: &Settings, k: &Kit) -> El {
    let (cfg, fg) = (&s.cfg, s.cfg.text().alpha(1.0));
    let mut list = col().key("profiles-list").w_full().gap(6.0).child(
        row().key("add-profile").w_full().gap(8.0).center_y()
            .child(TextInput::new(&s.new_profile).label("New profile").placeholder("New profile, like Work")
                .on_edit(|s: &mut Settings| &mut s.new_profile).on_submit(|s: &mut Settings, _| s.add_profile()).build(k).grow(1.0))
            .child(IconButton::new(&icons::PLUS).label("Add profile").on_press(Settings::add_profile).build(k)));
    for p in &cfg.profiles {
        let name = p.name.clone();
        // Set from this profile's buttons, half an hour at a time, round past midnight.
        let set = |at: Option<u32>| { let name = name.clone(); move |s: &mut Settings| s.save(|c| c.set_profile_at(&name, at, crate::profiles::now())) };
        let mut head = row().w_full().min_h(36.0).gap(8.0).center_y()
            .child(text(&p.name).font(cfg.font(14.0, 600.0)).color(fg).grow(1.0).min_w(0.0).truncate());
        head = if cfg.profile == p.name { head.child(row().key(format!("in-use-{name}")).gap(5.0).px(8.0).center_y().child(icon(&icons::CHECK, 13.0).color(fg).a11y_hidden()).child(text("In use").font(cfg.font(13.0, 600.0)).color(fg))) } else {
            let pick = name.clone();
            head.child(Button::new("Use").on_press(move |s: &mut Settings| s.save(|c| c.pick_profile(&pick, crate::profiles::now()))).build(k).label(format!("Use {name}")).key(format!("use-{name}")))
        };
        if cfg.can_remove_profile(&name) {
            let remove = name.clone();
            head = head.child(IconButton::new(&icons::TRASH).label(format!("Remove {name}")).on_press(move |s: &mut Settings| s.save(|c| c.remove_profile(&remove, crate::profiles::now()))).build(k).key(format!("remove-{name}")));
        }
        let mut time = row().w_full().min_h(32.0).gap(6.0).center_y()
            .child(text(match p.at { Some(at) => format!("Starts at {}", crate::date::clock(at / 60, at % 60, cfg.hour12) + if !cfg.hour12 { "" } else if at < 720 { " AM" } else { " PM" }), None => "Start at a set time".into() })
                .font(cfg.font(13.0, 500.0).features("'tnum' 1")).color(fg.alpha(0.7)).grow(1.0).min_w(0.0));
        if let Some(at) = p.at {
            time = time
                .child(IconButton::new(&icons::MINUS).label(format!("Start {name} earlier")).on_press(set(Some((at + 1410) % 1440))).build(k).key(format!("earlier-{name}")))
                .child(IconButton::new(&icons::PLUS).label(format!("Start {name} later")).on_press(set(Some((at + 30) % 1440))).build(k).key(format!("later-{name}")));
        }
        time = time.child(Switch::new(p.at.is_some()).label(format!("Start {name} at a set time")).hide_label().on_toggle(set(if p.at.is_some() { None } else { Some(540) })).build(k));
        list = list.child(col().key(format!("profile-{name}")).role("group").label(name.clone()).w_full().px(12.0).py(6.0).radius(10.0).fill(fg.alpha(0.03)).border(1.0, fg.alpha(0.08)).child(head).child(time));
    }
    section(s, "profiles", "Profiles", vec![
        text("Each profile keeps its own tabs, Overview tiles, appearance, standby, hiding and quiet hours. Changes you make go into the one in use. Everything else, like notes, tasks and API keys, is shared. A profile with a start time runs until the next one starts.")
            .font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
        stacked(s, "Settings profiles", list),
    ])
}

/// Says whose settings a page of a profile's settings changes, while there are profiles.
fn profile_note(s: &Settings, what: &str) -> Option<El> {
    let fg = s.cfg.text().alpha(1.0);
    (!s.cfg.profile.is_empty()).then(|| text(format!("{what} saved in the profile “{}”.", s.cfg.profile)).key("profile-note").font(s.cfg.font(12.0, 500.0)).color(fg.alpha(0.6)).wrap())
}

fn page(s: &Settings, k: &Kit, layer: &mut Vec<El>, page: Page) -> Vec<El> {
    let cfg = &s.cfg;
    let fg = cfg.text().alpha(1.0);
    let mut sections = Vec::new();
    match page {
        Page::Tab(tab) => return panel(s, k, layer, tab),
        Page::General => {
            let mut general = vec![setting(s, "Clock format", choice(s, k, layer, "clock", "Clock format", &[("12", "12-hour"), ("24", "24-hour")], if cfg.hour12 { "12" } else { "24" }, |c, v| c.hour12 = v == "12"))];
            general.push(setting(s, "Launch at login", switch(k, "Launch at login", cfg.auto_launch, |c| c.auto_launch = !c.auto_launch).a11y_hidden()));
            if !s.screens.is_empty() {
                let current = if s.screens.contains(&cfg.display) { cfg.display.clone() } else { s.screens[0].clone() };
                general.push(setting(s, "Display", Select::new("display", &s.screens).label("Display").width(190.0).current(Some(&current))
                    .open(s.open == Some("display")).on_toggle(toggle_open("display")).on_close(close)
                    .on_choose(|s: &mut Settings, name: &str, _: &mut Tx| { s.open = None; let name = name.to_string(); s.save(|c| c.display = name) })
                    .build(k, layer)));
            }
            for which in Hotkey::OWN { general.push(setting(s, &which.name(cfg), recorder(s, k, which))) }
            general.push(setting(s, &format!("Hardware refresh ({:.1} s)", cfg.hardware_refresh),
                slider(s, "hardware-refresh", "Hardware refresh in seconds", (0.5, 5.0, 0.5), |c| c.hardware_refresh, |c, v| c.hardware_refresh = v)));
            general.push(toggle(s, k, "Check for updates daily", cfg.update_check, |c| c.update_check = !c.update_check));
            sections.push(section(s, "general", "System", general));
            sections.push(profiles(s, k));
            let mut backup = vec![
                text("A file of every setting, tasks and notes included. It holds your API keys and passwords: keep it private.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                row().key("backup-buttons").w_full().gap(8.0).flex_wrap()
                    .child(Button::new("Export settings…").variant(ButtonVariant::Contrast).on_press(Settings::export).build(k))
                    .child(Button::new("Import settings…").on_press(Settings::import).build(k)),
            ];
            // It names the file's folder.
            if let Some(t) = &s.transfer { backup.push(text(if cfg.presenting { crate::privacy::hidden("Result") } else { t.clone() }).key("transfer").font(cfg.font(12.0, 500.0)).color(fg.alpha(0.8)).wrap()) }
            sections.push(section(s, "backup", "Back up", backup));
        }
        Page::Tabs => {
            sections.extend(profile_note(s, "Changes here are"));
            let mut tabs = vec![
                text("Drag to reorder, click the eye to hide").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.5)),
                toggle(s, k, "Always open on the starred tab", cfg.open_default_tab, |c| c.open_default_tab = !c.open_default_tab),
                col().key("tab-linger-row").w_full().gap(8.0).py(6.0)
                    .child(text(format!("Stay open after a tab change ({:.1}s)", cfg.tab_linger)).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)))
                    .child(slider(s, "tab-linger", "Stay open after a tab change", (0.0, 10.0, 0.5), |c| c.tab_linger, |c, v| c.tab_linger = v)),
            ];
            let last = cfg.tab_order.len().saturating_sub(1);
            for (i, &tab) in cfg.tab_order.iter().enumerate() {
                let name = tab.name();
                let hidden = cfg.hidden_tabs.contains(&tab);
                let is_default = cfg.default_tab == tab;
                tabs.push(
                    {
                        let row = row().key(format!("tab-{}", tab as u8)).w_full().h(TAB_ROW).px(10.0).gap(10.0).center_y().radius(10.0)
                            .fill(fg.alpha(0.03)).border(1.0, fg.alpha(if hidden { 0.05 } else { 0.08 }))
                            .cursor(Cursor::Grab)
                            .on_drag(move |s: &mut Settings, d: &mut Drag, tx| drag_tab(s, i, d, tx));
                        // Settles without overshoot: a bounce would wobble a row past its slot.
                        let row = row.motion(cfg.spring(rune::Spring::new(0.35, 0.1)));
                        match s.dragging {
                            // The dragged row follows the pointer over its neighbours.
                            Some((from, dy)) if from == i => row.offset(0.0, dy).offset_motion(rune::Anim::INSTANT).raise().opacity(0.6).fill(fg.alpha(0.1)),
                            // A row the dragged one has passed steps into the slot it left.
                            Some((from, dy)) => {
                                let to = drop_index(from, dy, cfg.tab_order.len());
                                let shift = if from < i && i <= to { -TAB_PITCH } else if to <= i && i < from { TAB_PITCH } else { 0.0 };
                                row.offset(0.0, shift).opacity(if hidden { 0.45 } else { 1.0 })
                            }
                            None => row.opacity(if hidden { 0.45 } else { 1.0 }),
                        }
                    }
                        .child(icon(&icons::GRIP, 16.0).color(fg.alpha(0.3)))
                        .child(icon(tabs::icon_of(tab), 16.0).color(fg))
                        .child(text(name).font(cfg.font(14.0, 500.0)).color(fg).grow(1.0).min_w(0.0).truncate())
                        .child(if has_panel(tab) {
                            IconButton::new(&icons::SETTINGS).label(format!("{} settings", name))
                                .on_press(move |s: &mut Settings| s.show_tab(tab)).build(k)
                        } else { el().size(32.0, 32.0).a11y_hidden() })
                        .child(IconButton::new(if is_default { &icons::STAR_FILLED } else { &icons::STAR }).label(format!("Make {} the default tab", name))
                            .on_press(move |s: &mut Settings| s.save(|c| c.default_tab = tab)).build(k).opacity(if is_default { 1.0 } else { 0.4 }))
                        .child(IconButton::new(if hidden { &icons::EYE_OFF } else { &icons::EYE }).label(format!("{} {}", if hidden { "Show" } else { "Hide" }, name))
                            .on_press(move |s: &mut Settings| s.save(|c| c.toggle_tab(tab))).build(k))
                        .child(IconButton::new(&icons::CHEVRON_UP).label(format!("Move {} up", name)).disabled(i == 0)
                            .on_press(move |s: &mut Settings| s.save(|c| c.move_tab(i, i.saturating_sub(1)))).build(k))
                        .child(IconButton::new(&icons::CHEVRON_DOWN).label(format!("Move {} down", name)).disabled(i == last)
                            .on_press(move |s: &mut Settings| s.save(|c| c.move_tab(i, i + 1))).build(k)),
                );
            }
            sections.push(section(s, "tabs", "Order and visibility", tabs));
        }
        Page::Appearance => {
            sections.extend(profile_note(s, "Changes here are"));
            let mut style = vec![
                toggle(s, k, "Notch mode", cfg.notch_mode, |c| c.notch_mode = !c.notch_mode),
            ];
            // The Day and Night pickers replace it: a manual pick would be reverted within a second.
            if !cfg.auto_theme {
                style.push(setting(s, "Theme", choice(s, k, layer, "theme", "Theme", &THEMES.map(|t| (t.0, t.1)), &cfg.theme, |c, v| c.set_theme(v))));
            }
            style.push(toggle(s, k, "Switch theme at sunrise and sunset", cfg.auto_theme, |c| c.auto_theme = !c.auto_theme));
            if cfg.auto_theme {
                let themes = THEMES.map(|t| (t.0, t.1));
                style.push(setting(s, "Day theme", choice(s, k, layer, "day-theme", "Day theme", &themes, &cfg.day_theme, |c, v| c.day_theme = v.into())));
                style.push(setting(s, "Night theme", choice(s, k, layer, "night-theme", "Night theme", &themes, &cfg.night_theme, |c, v| c.night_theme = v.into())));
                if cfg.location.trim().is_empty() {
                    style.push(text("Set a location in Settings → Weather: the sun's times come from there.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap());
                }
            }
            if cfg.notch_mode {
                style.insert(1, toggle(s, k, "Mini notch", cfg.notch_mini, |c| c.notch_mini = !c.notch_mini));
                // Auto size only sizes around a physical notch.
                if !cfg.notch_mini { style.insert(2, toggle(s, k, "Auto size", cfg.notch_auto_size, |c| c.notch_auto_size = !c.notch_auto_size)) }
            }
            let position = Position::ALL.into_iter()
                .fold(RadioGroup::new().label("Position"), |group, value| {
                    group.item(RadioItem::new(value.label(), cfg.position_mode == value).on_select(move |s: &mut Settings| s.save(|c| c.position_mode = value)))
                });
            style.push(col().key("position").w_full().gap(8.0).padding(14.0).radius(16.0).fill(fg.alpha(0.03)).border(1.0, fg.alpha(0.08)).child(position.build(k)));
            if cfg.position_mode == Position::Free {
                style.push(setting(s, &format!("Position X ({:.1}%)", cfg.island_x), slider(s, "island-x", "Position X", (0.0, 100.0, 0.1), |c| c.island_x, |c, v| c.island_x = v)).key("island-x-row"));
                style.push(setting(s, &format!("Position Y ({}px)", cfg.island_y.round()), slider(s, "island-y", "Position Y", (0.0, 500.0, 1.0), |c| c.island_y, |c, v| c.island_y = v)).key("island-y-row"));
            }
            style.push(setting(s, &format!("Size ({}%)", cfg.island_scale.round()), slider(s, "island-scale", "Island size", (80.0, 200.0, 10.0), |c| c.island_scale, |c, v| c.island_scale = v)).key("island-scale-row"));
            style.push(setting(s, &format!("Opacity, compact ({}%)", cfg.compact_opacity.round()), slider(s, "compact-opacity", "Opacity when compact", (10.0, 100.0, 5.0), |c| c.compact_opacity, |c, v| c.compact_opacity = v)).key("compact-opacity-row"));
            style.push(setting(s, &format!("Opacity, open ({}%)", cfg.large_opacity.round()), slider(s, "large-opacity", "Opacity when open", (10.0, 100.0, 5.0), |c| c.large_opacity, |c, v| c.large_opacity = v)).key("large-opacity-row"));
            style.push(toggle(s, k, "Island border", cfg.island_border, |c| c.island_border = !c.island_border));
            style.push(toggle(s, k, "Bounce when opening and closing", cfg.bounce, |c| c.bounce = !c.bounce));
            if island::liquid_glass() {
                style.push(toggle(s, k, "Glass", cfg.glass, |c| c.glass = !c.glass));
            }
            // Only the Wayland layer-shell overlay can be pushed below a panel.
            // One that keeps windows below it keeps panels below it too.
            let keeps = island::Placement::of(cfg, (1920.0, 1080.0)).space(cfg).is_some() && crate::reserve::possible(s.island.as_ref());
            if s.island.as_ref().is_some_and(Host::is_overlay) && !(keeps && cfg.reserve_space) {
                style.push(toggle(s, k, "Overlap panels", cfg.overlap_panels, |c| c.overlap_panels = !c.overlap_panels));
            }
            if keeps { style.push(toggle(s, k, "Keep maximized windows below the Island", cfg.reserve_space, |c| c.reserve_space = !c.reserve_space)) }
            style.push(toggle(s, k, "Hide when inactive", cfg.hide_inactive, |c| c.hide_inactive = !c.hide_inactive));
            // Linux has no way to keep a window out of a capture.
            if cfg!(any(windows, target_os = "macos")) {
                style.push(toggle(s, k, "Hide from screen capture", cfg.hide_from_capture, |c| c.hide_from_capture = !c.hide_from_capture));
            }
            sections.push(section(s, "style", "Island style", style));

            sections.push(section(s, "colors", "Colors and background", vec![
                setting(s, "Island color", TextInput::new(&s.bg_color).label("Island color").placeholder("#000000").width(Some(160.0))
                    .binds(|s| &mut s.bg_color, |c, v| c.bg_color = v.into()).build(k)),
                setting(s, "Text color", TextInput::new(&s.text_color).label("Text color").placeholder("#FAFAFA").width(Some(160.0))
                    .binds(|s| &mut s.text_color, |c, v| c.text_color = v.into()).build(k)),
                stacked(s, "Background image URL", unless_presenting(s, || TextInput::new(&s.bg_image).width(None).label("Background image URL").placeholder("https://...")
                    .binds(|s| &mut s.bg_image, |c, v| c.bg_image = v.into()).build(k))),
            ]));
        }
        Page::Features => {
            sections.push(section(s, "presenting", "Presentation privacy", vec![
                text("Hides your clipboard, notes, tasks, calendar, finances, files and AI chats, the text of alerts, and account settings while you present or share your screen, until you turn it off.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                toggle(s, k, "Hide private content while presenting", cfg.presenting, |c| c.presenting = !c.presenting),
            ]));
            sections.extend(profile_note(s, "Standby, hiding, closing and quiet hours are"));
            let mut features = vec![
                toggle(s, k, "Low battery alerts", cfg.battery_alerts, |c| c.battery_alerts = !c.battery_alerts),
                toggle(s, k, "Screenshot alerts", cfg.screenshot_alerts, |c| c.screenshot_alerts = !c.screenshot_alerts),
                toggle(s, k, "Call and meeting controls", cfg.call_controls, |c| c.call_controls = !c.call_controls),
                toggle(s, k, "VPN alerts", cfg.vpn_alerts, |c| c.vpn_alerts = !c.vpn_alerts),
                stacked(s, "VPN lookup URL (ipinfo.io when empty or down)", unless_presenting(s, || TextInput::new(&s.vpn_lookup).width(None).label("VPN lookup URL").placeholder("https://ipinfo.io/json")
                    .binds(|s| &mut s.vpn_lookup, |c, v| c.vpn_lookup = v.into()).build(k))),
                toggle(s, k, if cfg!(target_os = "linux") { "Mirror notifications" } else { "Mirror notifications (Linux only)" }, cfg.mirror_notifications, |c| c.mirror_notifications = !c.mirror_notifications),
            ];
            #[cfg(any(windows, target_os = "linux"))]
            {
                features.push(toggle(s, k, "FPS counter in games and full screen apps", cfg.fps_counter, |c| c.fps_counter = !c.fps_counter));
                if let Some(why) = s.fps_refused.as_ref().filter(|_| cfg.fps_counter) {
                    features.push(text(why).key("fps-refused").font(cfg.font(12.0, 500.0)).color(crate::tabs::accent::low()).wrap());
                }
            }
            features.extend([
                toggle(s, k, "Standby mode", cfg.standby, |c| c.standby = !c.standby),
                toggle(s, k, "Large standby mode", cfg.large_standby, |c| c.large_standby = !c.large_standby),
                setting(s, "When an app is full screen", pick(s, k, layer, "fullscreen", "When an app is full screen",
                    &FullscreenRule::ALL, cfg.fullscreen, FullscreenRule::label, |c, v| c.fullscreen = v)),
                toggle(s, k, "Show info when idle", cfg.show_info_idle, |c| c.show_info_idle = !c.show_info_idle),
                toggle(s, k, "Close Large Mode when the pointer leaves", cfg.close_on_leave, |c| c.close_on_leave = !c.close_on_leave),
                col().key("safe-zone-row").w_full().gap(8.0).py(6.0)
                    .child(text(format!("Safe zone around the Island ({:.0}pt)", cfg.safe_zone)).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)))
                    .child(slider(s, "safe-zone", "Safe zone around the Island", (0.0, 60.0, 4.0), |c| c.safe_zone, |c, v| c.safe_zone = v)),
            ]);
            sections.push(section(s, "features", "Alerts and standby", features));
            let hour = |h: u32| crate::date::hour_label(h, cfg.hour12);
            let mut hide = add_app(s, k, "add-hide-app", "Hide for app", "Add app, like Spotify", &s.hide_app, |s| &mut s.hide_app, Settings::add_hide_app);
            for (i, app) in cfg.hide_apps.iter().enumerate() {
                hide.push(row().key(format!("hide-app-{i}")).w_full().gap(8.0).center_y().justify_between()
                    .child(text(&app.name).font(cfg.font(14.0, 500.0)).color(fg.alpha(0.85)).truncate().shrink().min_w(0.0))
                    .child(IconButton::new(&icons::TRASH).label(format!("Stop hiding for {}", app.name))
                        .on_press(move |s: &mut Settings| s.save(|c| { if i < c.hide_apps.len() { c.hide_apps.remove(i); } })).build(k).key(format!("remove-hide-app-{i}"))));
            }
            let hide = hide.into_iter().fold(col().key("hide-apps-list").w_full().gap(6.0), El::child);
            let note = if cfg!(target_os = "linux") { " On Wayland this works only on GNOME with the Window Calls extension." } else { "" };
            sections.push(section(s, "hide-apps", "Hide for apps", vec![
                text(format!("While one of these apps has focus the Island hides, even with music playing. Alerts still show, and so does a hover or the shortcut.{note}")).font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                stacked(s, "Hide the Island for these apps", hide),
            ]));
            let mut quiet = vec![
                text("Water, break, rain, task, event, agent and script alerts wait until it ends; downloads and builds don't show, and timers end without a sound. Low battery still shows.").font(cfg.font(12.0, 400.0)).color(fg.alpha(0.6)).wrap(),
                toggle(s, k, "Quiet hours", cfg.quiet_hours, |c| c.quiet_hours = !c.quiet_hours),
            ];
            if cfg.quiet_hours {
                quiet.push(setting(s, &format!("Quiet from {}", hour(cfg.quiet_from)), slider(s, "quiet-from", "Quiet from", (0.0, 23.0, 1.0), |c| c.quiet_from as f32, |c, v| c.quiet_from = v as u32)).key("quiet-from-row"));
                quiet.push(setting(s, &format!("Quiet until {}", hour(cfg.quiet_to)), slider(s, "quiet-to", "Quiet until", (0.0, 23.0, 1.0), |c| c.quiet_to as f32, |c, v| c.quiet_to = v as u32)).key("quiet-to-row"));
            }
            quiet.push(toggle(s, k, "Quiet while an app is full screen", cfg.quiet_fullscreen, |c| c.quiet_fullscreen = !c.quiet_fullscreen));
            sections.push(section(s, "quiet", "Quiet hours", quiet));
            sections.push(section(s, "breaks", "Break reminders (paused while an app is full screen)", vec![
                toggle(s, k, "20-20-20 eye break", cfg.eye_breaks, |c| c.eye_breaks = !c.eye_breaks),
                toggle(s, k, "Hourly break", cfg.hourly_breaks, |c| c.hourly_breaks = !c.hourly_breaks),
            ]));
        }
    }
    sections
}

fn nav_item(s: &Settings, item: Page) -> El {
    let fg = s.cfg.text().alpha(1.0);
    let on = s.page == item;
    let key = match item { Page::Tab(tab) => format!("nav-tab-{}", tab as u8), _ => format!("nav-{item:?}") };
    row().key(key).role("tab").label(item.title()).checked(on).focusable(true)
        .w_full().h(34.0).px(10.0).gap(10.0).center_y().radius(8.0)
        .fill(fg.alpha(if on { 0.1 } else { 0.0 })).hover(fg.alpha(if on { 0.12 } else { 0.06 }))
        .child(icon(item.icon(), 16.0).color(fg.alpha(if on { 1.0 } else { 0.6 })))
        .child(text(item.title()).font(s.cfg.font(13.0, if on { 600.0 } else { 500.0 })).color(fg.alpha(if on { 1.0 } else { 0.75 })).truncate().shrink())
        .on_press(move |s: &mut Settings| s.navigate(item, ""))
}

/// A sidebar page, or a control reached by filtering Settings to its full label.
#[derive(Clone)]
pub struct Destination {
    pub page: Page,
    pub label: String,
    control: bool,
}

impl Destination {
    pub fn open(&self, s: &mut Settings) {
        s.navigate(self.page, if self.control { &self.label } else { "" });
    }

    pub fn detail(&self) -> String {
        if self.control { format!("Settings · {}", self.page.title()) } else { "Settings page".into() }
    }
}

fn matching_rows(s: &Settings, k: &Kit, layer: &mut Vec<El>, p: Page) -> Vec<(String, El)> {
    *s.found.borrow_mut() = Some(Vec::new());
    let _ = page(s, k, layer, p);
    s.found.borrow_mut().take().unwrap_or_default()
}

/// Collect the same labels as Settings search, including conditional controls.
pub fn destinations(store: Store, island: Option<Host>, screens: &[Screen]) -> Vec<Destination> {
    let s = Settings::new(store, island, screens);
    let k = s.cfg.kit();
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    for page in APP_PAGES.into_iter().chain(tab_pages(&s.cfg)) {
        items.push(Destination { page, label: format!("{} settings", page.title()), control: false });
        for (label, _) in matching_rows(&s, &k, &mut Vec::new(), page) {
            if seen.insert(label.clone()) {
                items.push(Destination { page, control: true, label });
            }
        }
    }
    items
}

/// The rows of every page whose labels match the search, under their page's title.
fn results(s: &Settings, k: &Kit, layer: &mut Vec<El>) -> Vec<El> {
    let pages = APP_PAGES.into_iter().chain(tab_pages(&s.cfg));
    let mut seen = Vec::new();
    let mut sections = Vec::new();
    for p in pages {
        let rows: Vec<El> = matching_rows(s, k, layer, p).into_iter()
            .filter(|(label, _)| !seen.contains(label) && { seen.push(label.clone()); true }).map(|r| r.1).collect();
        let key = match p { Page::Tab(tab) => format!("found-tab-{}", tab as u8), p => format!("found-{p:?}") };
        if !rows.is_empty() { sections.push(section(s, &key, p.title(), rows)) }
    }
    if sections.is_empty() {
        let fg = s.cfg.text().alpha(1.0);
        sections.push(text("No settings match.").key("no-results").font(s.cfg.font(14.0, 400.0)).color(fg.alpha(0.6)));
    }
    sections
}

fn sidebar(s: &Settings) -> El {
    let fg = s.cfg.text().alpha(1.0);
    let group = |title: &str| text(title.to_string()).font(s.cfg.font(11.0, 600.0)).color(fg.alpha(0.4)).px(10.0).pt(14.0).pb(4.0);
    let search = TextInput::new(&s.query).width(None).label("Search settings").placeholder("Search")
        .on_edit(|s: &mut Settings| &mut s.query).on_change(|s: &mut Settings, _| s.open = None).build(&s.cfg.kit());
    let mut items = vec![text("Settings").font(s.cfg.font(17.0, 700.0)).color(fg).px(10.0).pb(10.0), el().key("settings-search").w_full().pb(8.0).child(search)];
    items.extend(APP_PAGES.map(|p| nav_item(s, p)));
    items.push(group("Tab settings"));
    items.extend(tab_pages(&s.cfg).map(|p| nav_item(s, p)));
    let list = items.into_iter().fold(col().key("sidebar-list").w_full().gap(2.0).px(10.0).pt(20.0).pb(16.0), El::child);
    col().key("sidebar").w(SIDEBAR).h_full().min_h(0.0).fill(fg.alpha(0.03)).border_sides([0.0, 1.0, 0.0, 0.0], fg.alpha(0.08))
        .child(col().key("sidebar-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list))
}

const SIDEBAR: f32 = 190.0;

pub fn view(s: &Settings, _: &mut Cx<Settings>) -> El {
    let k = s.cfg.kit();
    let mut layer = Vec::new();
    let cfg = &s.cfg;
    let fg = cfg.text().alpha(1.0);
    let searching = !s.query.text.trim().is_empty();
    let title = text(if searching { "Search results" } else { s.page.title() }).font(cfg.font(22.0, 700.0)).color(fg).key("page-title");
    let body = if searching { results(s, &k, &mut layer) } else { page(s, &k, &mut layer, s.page) };
    let sections = std::iter::once(title).chain(body);
    let content = sections.fold(col().key("settings-content").w_full().max_w(720.0).px(28.0).pt(24.0).pb(36.0).gap(24.0), El::child);
    let scroll_key = if searching { "settings-scroll-search".into() } else { match s.page { Page::Tab(tab) => format!("settings-scroll-tab-{}", tab as u8), p => format!("settings-scroll-{p:?}") } };
    // An opaque base, so a translucent Island colour stays readable in a normal window.
    let base = row().key("settings").w_full().h_full().min_h(0.0).fill(Color::BLACK)
        .child(row().w_full().h_full().min_h(0.0).fill(cfg.bg())
            .child(sidebar(s))
            .child(col().key(scroll_key).grow(1.0).min_w(0.0).h_full().min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(content)));
    rune_kit::root(base, layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picking_a_theme_updates_the_colour_fields() {
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.save(|c| c.set_theme("win95"));
        assert_eq!((s.bg_color.text.as_str(), s.text_color.text.as_str()), ("rgba(195, 195, 195)", "rgba(0, 0, 0)"));
    }

    #[test]
    fn the_wheel_scrolls_the_page() {
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.page = Page::Tabs;
        let mut rt = rune::Runtime::new(s, view, (720.0, 720.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let before = rt.find("tab-0").unwrap().1;
        rt.wheel(460.0, 360.0, -200.0);
        for _ in 0..30 { rt.frame(1.0 / 60.0); }
        let after = rt.find("tab-0").unwrap().1;
        assert!(after < before - 50.0, "tab-0 stayed at {before} -> {after}");
    }

    #[test]
    fn a_search_shows_only_matching_rows_from_every_page() {
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.query.replace_text("battery");
        let mut rt = rune::Runtime::new(s, view, (720.0, 1400.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("Low battery alerts").is_some(), "a Features row, found from General");
        assert!(rt.find("Standby mode").is_none() && rt.find("Clock format").is_none());
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.query.replace_text("nextcloud server");
        let mut rt = rune::Runtime::new(s, view, (720.0, 1400.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("Nextcloud server").is_some(), "a tab's panel row, shown once though four tabs share it");
        assert!(rt.find("found-tab-9").is_none() && rt.find("Nextcloud user").is_none());
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.query.replace_text("zzz");
        let mut rt = rune::Runtime::new(s, view, (720.0, 720.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("no-results").is_some());
    }

    #[test]
    fn an_import_replaces_the_settings_and_its_fields() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Features;
        s.save(|c| c.presenting = true);
        let cfg = crate::config::import(&crate::config::export(&Config { location: "Oslo".into(), quiet_hours: true, ..Config::default() })).unwrap();
        s.load(cfg, &mut Tx::default());
        assert_eq!((store.get().location.as_str(), store.get().quiet_hours), ("Oslo", true));
        assert!(store.get().presenting, "a file from before doesn't bring private content back into view");
        assert_eq!((s.cfg.locations.as_slice(), s.page), (["Oslo".to_string()].as_slice(), Page::Features), "the rows show it, the page stays");
    }

    #[test]
    fn apps_to_hide_for_are_typed_or_picked_once_each_and_removed() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Features;
        let chrome = QuickApp { name: "Google Chrome".into(), launch: "/usr/bin/google-chrome".into() };
        s.installed = vec![chrome.clone()];
        s.hide_app.edit.replace_text("chro");
        let mut rt = rune::Runtime::new(s, view, (720.0, 2600.0), rune::Env { system_dark: true, scale: 1.0 });
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap();
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        click(&mut rt, "add-hide-app-suggestion-0");
        rt.state.add_hide_app();
        assert_eq!(store.get().hide_apps, [chrome.clone()], "with its own launch target");
        rt.state.add_hide_app();
        rt.state.hide_app.edit.replace_text(" Zoom ");
        rt.state.add_hide_app();
        rt.state.hide_app.edit.replace_text("Zoom");
        rt.update(|s, _| s.add_hide_app());
        let zoom = QuickApp { name: "Zoom".into(), launch: "Zoom".into() };
        assert_eq!(store.get().hide_apps, [chrome, zoom.clone()]);
        click(&mut rt, "remove-hide-app-0");
        assert_eq!(store.get().hide_apps, [zoom]);
    }

    #[test]
    fn folders_to_track_are_typed_once_each_and_removed() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        let home = rune::dirs::home().unwrap();
        for typed in ["~/Downloads", "~/Downloads/", " ", "Downloads"] { s.folder.replace_text(typed); s.add_typed_folder() }
        assert_eq!(store.get().shelf_folders, [home.join("Downloads")]);
        assert!(s.folder_error.is_some() && s.folder.text == "Downloads", "a relative path stays to be fixed");
        s.page = Page::Tab(Tab::Shelf);
        let mut rt = rune::Runtime::new(s, view, (720.0, 1200.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("untrack-folder-0").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(store.get().shelf_folders.is_empty());
    }

    #[test]
    fn a_vault_is_typed_and_forgotten() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Tab(Tab::Obsidian);
        for typed in ["~/Vault", "Vault", " "] { s.vault.replace_text(typed); s.type_vault() }
        assert_eq!(store.get().obsidian_vault, rune::dirs::home().unwrap().join("Vault"));
        assert!(s.vault_error.is_some(), "a relative path is refused");
        let mut rt = rune::Runtime::new(s, view, (720.0, 1200.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("forget-vault").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(store.get().obsidian_vault, PathBuf::new());
    }

    #[test]
    fn renaming_grouping_and_removing_quick_apps_keep_each_ones_shortcut() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Tab(Tab::Workflows);
        s.save(|c| { c.quick_apps[1].hotkey = "ctrl+alt+s".into(); c.quick_apps[2].hotkey = "ctrl+alt+c".into() });
        s.reset_apps();
        let mut rt = rune::Runtime::new(s, view, (720.0, 1400.0), rune::Env { system_dark: true, scale: 1.0 });
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            rt.frame(0.0);
            let r = rt.elements().into_iter().find(|e| e.label.as_deref() == Some(key)).unwrap().rect;
            let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        click(&mut rt, "Quick app 2");
        rt.key(rune::KeyEvent { key: rune::Key::Text("X".into()), mods: rune::Mods::default() });
        click(&mut rt, "Group of quick app 2");
        rt.key(rune::KeyEvent { key: rune::Key::Text("Play".into()), mods: rune::Mods::default() });
        click(&mut rt, "Remove quick app 1");
        let app = &store.get().quick_apps[0];
        assert!(app.app.name.contains('X') && app.app.launch == app.app.name, "{app:?}");
        assert_eq!((app.group.as_str(), app.hotkey.as_str()), ("Play", "ctrl+alt+s"));
        let shown = |s: &Settings, i| s.recorders[&Hotkey::App(i)].shortcut().map(Shortcut::to_string);
        assert_eq!((shown(&rt.state, 0), shown(&rt.state, 1), rt.state.recorders.len()), (Some("ctrl+alt+s".into()), Some("ctrl+alt+c".into()), 6));
    }

    #[test]
    fn a_shortcut_ripple_uses_is_refused_and_named() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        let (large, files) = ("ctrl+alt+space".parse().unwrap(), Hotkey::App(0));
        assert_eq!(s.set_hotkey(files, Some(&large)), Err(ShortcutError::Conflict), "before the OS is asked");
        assert_eq!(store.get().quick_apps[0].hotkey, "");
        assert!(!s.recorded_own(&large), "no recorder waits: the press does its job");

        // Ripple's own chord reaches a recorder only through the Island.
        s.recorders.get_mut(&files).unwrap().begin();
        assert!(s.recorded_own(&large));
        let note = s.hotkey_note(files, &s.recorders[&files]).unwrap();
        assert!(note.ends_with("used in Ripple: Open Large Mode."), "{note}");
        assert_eq!(s.hotkey_note(Hotkey::App(1), &s.recorders[&Hotkey::App(1)]), None, "only there");
        // Its own again: nothing to change. The press may also come just after the recording ended.
        s.recorders.get_mut(&Hotkey::Large).unwrap().begin();
        s.recorder_mut(Hotkey::Large).cancel();
        s.clash = None;
        assert!(s.recorded_own(&large) && s.clash.is_none());
        s.recording = None;
        assert!(!s.recorded_own(&large));

        s.hotkeys_refused(vec![(large.clone(), ShortcutError::Conflict)]);
        s.reset_apps();
        let note = s.hotkey_note(Hotkey::Large, &s.recorders[&Hotkey::Large]).unwrap();
        assert!(note.ends_with("used by another program."), "{note}");
        assert_eq!(store.get().hotkey, "ctrl+alt+space", "kept for the next launch");
    }

    #[test]
    fn profiles_are_added_used_and_timed_from_their_rows() {
        let store = Store::memory(Config::default());
        let mut rt = rune::Runtime::new(Settings::new(store.clone(), None, &[]), view, (720.0, 2600.0), rune::Env { system_dark: true, scale: 1.0 });
        let click = |rt: &mut rune::Runtime<Settings>, key: &str| {
            rt.frame(0.0);
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no {key}"));
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        for name in ["Work", "Home"] { rt.update(|s, _| { s.new_profile.replace_text(name); s.add_profile() }) }
        rt.update(|s, _| s.save(|c| c.bg_image = "https://example.com/home.png".into()));
        rt.frame(0.0);
        assert!(rt.find("remove-Home").is_none() && rt.find("remove-Work").is_some(), "the one in use stays");
        click(&mut rt, "use-Work");
        assert_eq!((store.get().profile.as_str(), rt.state.bg_image.text.as_str()), ("Work", "none"), "the fields show it");
        rt.update(|s, _| s.save(|c| c.set_profile_at("Work", Some(0), 0)));
        click(&mut rt, "earlier-Work");
        assert_eq!(store.get().profiles[0].at, Some(23 * 60 + 30), "round past midnight");
        click(&mut rt, "later-Work");
        assert_eq!(store.get().profiles[0].at, Some(0));
    }

    #[test]
    fn account_selection_changes_only_the_open_tab() {
        use crate::config::Account;
        use crate::sync::google::{Google, Service};
        let mut cfg = Config::default();
        cfg.accounts.push(Account::Google(Google::example(Service::Tasks)));
        cfg.accounts.push(Account::Google(Google::example(Service::Drive)));
        let store = Store::memory(cfg);
        let mut s = Settings::new(store.clone(), None, &[]);
        s.show_tab(Tab::Tasks);
        let mut rt = rune::Runtime::new(s, view, (720.0, 1400.0), rune::Env { system_dark: true, scale: 1.0 });
        let click = |rt: &mut rune::Runtime<Settings>, label: &str| {
            rt.frame(0.0);
            let r = rt.elements().into_iter().find(|e| !e.exiting && e.label.as_deref() == Some(label)).unwrap().rect;
            let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
        };
        click(&mut rt, "Google Tasks · alex@example.com");
        assert!(rt.find("Google Tasks list").is_some());
        assert_eq!(store.get().sync.shelf.account, 0);
        rt.update(|s, _| s.show_tab(Tab::Shelf));
        click(&mut rt, "Google Drive · alex@example.com");
        for tab in [Tab::Calendar, Tab::Notes] {
            rt.update(|s, _| s.show_tab(tab));
            rt.frame(0.0);
            assert!(rt.find("Nextcloud server").is_some());
            assert!(!rt.elements().iter().any(|e| !e.exiting && e.label.as_deref().is_some_and(|v| v.contains("alex@example.com"))));
        }
        click(&mut rt, "Add Nextcloud account");
        let sync = store.get().sync;
        assert_eq!((sync.tasks.account, sync.shelf.account, sync.notes.account, sync.calendar.account), (1, 2, 3, 0));
    }

    #[test]
    fn a_tab_settings_page_replaces_the_main_page() {
        let mut s = Settings::new(Store::memory(Config::default()), None, &[]);
        s.page = Page::Tab(Tab::Assistant);
        let mut rt = rune::Runtime::new(s, view, (720.0, 720.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("integrations").is_some() && rt.find("tab-0").is_none());
    }

    #[test]
    fn dragging_a_tab_row_moves_it_in_the_saved_order() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Tabs;
        let mut rt = rune::Runtime::new(s, view, (720.0, 2600.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        let (x, y) = rt.find("tab-0").unwrap();
        rt.pointer_down(x, y);
        for step in 1..=10 { rt.pointer_move(x, y + step as f32 * 10.0); rt.frame(1.0 / 60.0); }
        rt.pointer_up(x, y + 100.0);
        rt.frame(1.0 / 60.0);
        // Two rows down: Search (tab-0) lands after the two tabs below it.
        let mut want = Tab::ALL.to_vec();
        let from = want.iter().position(|t| *t == Tab::Search).unwrap();
        let moved = want.remove(from);
        want.insert(from + 2, moved);
        assert_eq!(store.get().tab_order, want);
    }

    #[test]
    fn a_dragged_slider_saves_on_release() {
        let store = Store::memory(Config::default());
        let mut s = Settings::new(store.clone(), None, &[]);
        s.page = Page::Tabs;
        let mut rt = rune::Runtime::new(s, view, (720.0, 2600.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.frame(0.0);
        // The row's label shows the value, so a drag that changed it must not lose its release.
        let (x, y) = rt.find("tab-linger").unwrap();
        rt.pointer_down(x, y);
        for step in 1..=6 { rt.pointer_move(x + step as f32 * 10.0, y); rt.frame(1.0 / 60.0); }
        rt.pointer_up(x + 60.0, y);
        rt.frame(1.0 / 60.0);
        assert!(store.get().tab_linger > 1.0, "saved {}", store.get().tab_linger);
    }
}
