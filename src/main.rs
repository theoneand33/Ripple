//! Ripple: a Dynamic Island-style bar at the top of the screen, drawn with Rune.

// Release builds on Windows open no console window beside the Island; `attach_console` keeps CLI output.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agents;
mod audio;
mod ai;
mod bluetooth;
mod brightness;
mod builds;
mod calc;
mod calls;
mod command;
mod config;
mod convert;
mod date;
mod desktop;
mod discord;
mod downloads;
mod find;
mod forecast;
mod fps;
mod games;
mod gpu;
mod hotkeys;
mod icons;
mod ics;
mod island;
mod limits;
mod links;
mod markup;
mod mirror;
#[cfg(target_os = "macos")]
mod mac;
mod net;
mod nextcloud;
mod sync;
mod notify;
mod ocr;
mod paste;
mod paths;
mod pick;
mod platform;
mod plugins;
#[cfg(target_os = "linux")]
mod portal;
mod presence;
mod privacy;
mod profiles;
mod qr;
mod rainmap;
mod recur;
mod reminders;
mod screentime;
mod reserve;
mod settings;
mod screenshots;
mod shot;
mod sound;
mod stocks;
mod stremflix;
mod vault;
mod system;
mod t3;
#[cfg(target_os = "macos")]
mod tap;
mod task;
mod tabs;
mod track;
mod transfer;
mod url;
mod vpn;
#[cfg(test)]
mod testserver;

use rune::{App, AppHandle, AppSpec, RunOptions, Tray, TrayEvent, TrayIcon, TraySpec, WindowHandle, WindowOptions, WindowSpec};

use config::{Store, Tab};
use island::{CANVAS, Host, Island, Mode};
use markup::Mark;
use platform::Screen;
use settings::{Page, Settings};

static FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/OpenRunde-Regular.otf"),
    include_bytes!("../assets/fonts/OpenRunde-Medium.otf"),
    include_bytes!("../assets/fonts/OpenRunde-Semibold.otf"),
    include_bytes!("../assets/fonts/OpenRunde-Bold.otf"),
    include_bytes!("../assets/fonts/w95fa.otf"),
];
const FAMILIES: (&str, &str) = ("Open Runde", "ui-monospace");

fn tray_icon() -> Option<TrayIcon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(include_bytes!("../assets/icons/tray.png").as_slice()));
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    (info.color_type == png::ColorType::Rgba).then(|| TrayIcon::rgba(info.width, info.height, rgba[..info.buffer_size()].to_vec()))
}

/// Does what the item `id` of the tray's menu (`privacy::tray_menu`) says.
fn tray_pick(island: &Host, id: &str) {
    match id {
        // show, not open: bringing the Island back mustn't take focus from the app in use.
        "toggle" => if island.is_visible() { island.hide() } else { island.show() },
        "presenting" => island.update(|s, tx| s.toggle_presenting(tx)),
        "settings" => island.update(|s, _| if let Some(w) = &s.settings { w.open() }),
        // Saves a note typed in the last 2 s first; on the UI thread, so the save lands before the quit.
        _ => { let h = island.clone(); island.update(move |s, _| { s.phone_quit(); s.quitting(); h.quit() }) }
    }
}

/// The tray lives as long as the app; it is a process-wide singleton.
fn start_tray(island: Host, presenting: bool) {
    let Some(icon) = tray_icon() else { return };
    let spec = TraySpec::new("Ripple", "Ripple", icon).tooltip("Ripple").icon_name("ripple").menu(privacy::tray_menu(presenting));
    let owner = island.clone();
    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => tray_pick(&island, "toggle"),
        TrayEvent::Menu(id) => tray_pick(&island, &id),
        _ => {}
    }) {
        // Kept undropped: the icon goes with the process.
        Ok(tray) => { let tray = std::mem::ManuallyDrop::new(tray); owner.update(move |s, _| { tray.set_menu(privacy::tray_menu(s.cfg.presenting)); s.tray = Some(tray) }) }
        Err(e) => eprintln!("Ripple: no tray icon: {e}"),
    }
}

/// A note with a code block that names its language and one that doesn't, for the scenes.
fn notes_code(s: &mut Island) {
    (s.mode, s.tab) = (Mode::Large, Tab::Notes);
    s.cfg.notes = vec![config::Item::new("Scratchpad\n```\nlet plain = \"no language, no colour\";\n```\n```rust\n// Halves the even numbers, größer als 0\nfn halve(xs: &[u32]) -> Vec<u32> {\n    let label = \"π ≈ 3.14\";\n    xs.iter().filter(|x| *x % 2 == 0).map(|x| x / 2).collect()\n}\n```")];
    s.open_note(0);
}

/// The Obsidian tab on a small vault, its caret in the first paragraph, for the scenes.
fn obsidian_scene(s: &mut Island) {
    (s.mode, s.tab) = (Mode::Large, Tab::Obsidian);
    let root = std::path::PathBuf::from("/home/me/Documents/Second Brain");
    let note = |name: &str| vault::Note { path: root.join(name), modified: None };
    let text = "---\ntags: [project]\nstatus: active\n---\nOne bar for the whole desktop. See [[Rune]].\n\n## Next\n- [x] Read the vault\n- [ ] Ask **Sam** about `sync`\n";
    s.obsidian.notes = Some(["Projects/Ripple.md", "Daily/2026-01-02.md", "Rune.md", "Reading list.md", "Areas/Home/A very long note name that has to be cut.md"].map(note).into());
    s.obsidian.open = Some(tabs::VaultNote::new(root.join("Projects/Ripple.md"), Some(text.into())));
    s.obsidian.editor = rune::TextEdit::new(text);
    s.obsidian.editor.set_caret(text.find("One bar").unwrap_or(0));
    (s.cfg.obsidian_vault, s.obsidian.root) = (root.clone(), root);
}

/// A scene of Screen Text with `marks` on a made-up receipt.
fn mark_up(s: &mut Island, marks: &[Mark]) {
    (s.mode, s.tab) = (Mode::Large, Tab::ScreenText);
    s.screen_text.shot = rune::ClipboardImage::from_png(include_bytes!("../assets/scenes/receipt.png").as_slice()).map(|i| tabs::Shot::new(i, None));
    s.markup_start();
    s.markup_edit(|m| m.extend_from_slice(marks), &mut rune::Tx::default());
}

/// A scene of Find on screen with lines read on two displays.
fn find_scene(s: &mut Island, step: tabs::FindStep, query: &str) {
    (s.mode, s.tab, s.large_by_hand) = (Mode::Large, Tab::ScreenText, true);
    let screen = |name: &str| Screen { name: name.into(), ..s.screen() };
    s.screens = vec![screen("DP-1"), screen("HDMI-A-1")];
    let lines = |texts: &[&str]| texts.iter().enumerate().map(|(i, t)| ocr::Line { text: t.to_string(), rect: [80.0, 600.0 + 30.0 * i as f32, 300.0, 18.0] }).collect();
    let mut find = tabs::Find::new(step);
    if find.step == tabs::FindStep::Ready {
        find.read = vec![
            (s.screens[0].clone(), lines(&["Invoice 2041 was paid on 3 March", "Meeting notes", "Send the invoice to accounts, then archive the old invoice"])),
            (s.screens[1].clone(), lines(&["INVOICE", "Total due"])),
        ];
    }
    s.screen_text.find_query.replace_text(query);
    s.screen_text.find = Some(find);
    // Headless frames can render before the first event loop poll computes matches.
    s.find_poll();
}

/// Translate on a German result, for the scenes.
fn translated(s: &mut Island, text: &str, ended: Option<Result<(), String>>) {
    (s.mode, s.tab, s.cfg.translate_to) = (Mode::Large, Tab::Translate, config::Language::German);
    s.cfg.set_api_key("key");
    let source = "Good morning!\n\nThe train leaves at nine.";
    s.translate.text.replace_text(source);
    s.translate.result = Some(tabs::Translation { source: source.into(), language: config::Language::German, by: ai::recipient(&s.cfg), text: text.into(), ended, copied: false });
}

/// The Weather tab with its rain map open, loading or failed.
fn rain_map(s: &mut Island, error: Option<&str>) {
    (s.mode, s.tab, s.cfg.location) = (Mode::Large, Tab::Weather, "Paris".into());
    (s.weather.temp, s.weather.code) = (Some(12), Some(61));
    (s.rain.open, s.rain.place, s.rain.frames) = (true, "Paris".into(), error.map(|e| Err(e.into())));
}

/// The Teleprompter tab with a script, for its scenes.
fn teleprompter(s: &mut Island) {
    s.mode = Mode::Large;
    s.tab = Tab::Teleprompter;
    s.prompter.editor = rune::TextEdit::new("Good morning, and thanks for joining.\n\nToday I'd like to show you what we have been building since the spring, and why we think it changes how small teams plan their week.\n\nI'll start with the problem, then a short demo, and leave ten minutes for your questions.");
}

/// A scene of the surface `scene` shows, with presentation privacy on.
fn presenting(s: &mut Island, scene: &str) {
    let of = island_spec().scenes.iter().find(|x| x.0 == scene).expect("a scene by that name").1;
    of(s);
    s.cfg.presenting = true;
}

fn island_spec() -> AppSpec<Island> {
    AppSpec {
        min_size: Some((0.0, 0.0)),
        fonts: FONTS,
        families: FAMILIES,
        setup: Some(Island::start),
        poll: Some(Island::poll),
        on_key: Some(Island::key),
        scenes: &[
            ("quick", |s| { s.cfg.standby = true; s.mode = Mode::Quick }),
            ("quick-no-bounce", |s| { s.cfg.bounce = false; s.cfg.standby = true; s.mode = Mode::Quick }),
            ("charging", |s| { s.cfg.standby = true; s.mode = Mode::Quick; (s.percent, s.charging) = (Some(80), true) }),
            ("volume", |s| { let tx = &mut rune::Tx::default(); s.set_levels(Some(40), None, tx); s.set_levels(Some(70), None, tx); }),
            ("brightness", |s| { let tx = &mut rune::Tx::default(); s.set_levels(None, Some(40), tx); s.set_levels(None, Some(85), tx); }),
            ("caps-lock", |s| { s.set_caps_lock(true); }),
            ("offline", |s| { s.set_online(Some(false)); s.set_online(Some(false)); }),
            ("hidden", |s| { s.cfg.hide_inactive = true; s.mode = Mode::Still }),
            ("hidden-app", |s| {
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), playing: true, ..Default::default() }), &mut tx);
                s.set_hide_app(true);
            }),
            ("large", |s| s.mode = Mode::Large),
            ("weather-empty", |s| { s.mode = Mode::Large; s.tab = Tab::Weather }),
            ("weather", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Weather;
                s.cfg.location = "Paris".into();
                let day = |date, code, high, low| net::Day { date, code: Some(code), high, low };
                let hours = (0..24).map(|i| net::Hour { at: 1_767_261_600 + i * 3600, code: Some([3, 61, 61, 2, 0, 0][i as usize % 6]), temp: 12 - (i as i32 - 6).abs() / 2 }).collect();
                s.weather = net::Weather { temp: Some(12), code: Some(3), hours, days: vec![day((2026, 1, 2), 3, 13, 4), day((2026, 1, 3), 61, 9, 5), day((2026, 1, 4), 0, 15, 6), day((2026, 1, 5), 71, 2, -3), day((2026, 1, 6), 95, 11, 7)], sun: None, precip: None };
            }),
            ("weather-cities", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Weather;
                s.cfg.locations = ["Paris", "San Francisco, CA, USA", "Tokyo"].map(Into::into).into();
                s.cfg.location = "Tokyo".into();
                let hours = (0..24).map(|i| net::Hour { at: 1_767_261_600 + i * 3600, code: Some([3, 61, 61, 2, 0, 0][i as usize % 6]), temp: 12 - (i as i32 - 6).abs() / 2 }).collect();
                let days = (2..7).map(|d| net::Day { date: (2026, 1, d), code: Some(3), high: 8 + d as i32, low: 2 }).collect();
                s.weather = net::Weather { temp: Some(9), code: Some(0), hours, days, sun: None, precip: None };
            }),
            ("weather-map", |s| {
                rain_map(s, None);
                // A grey map with two showers on it: the real one comes from the network.
                let (w, h) = rainmap::SIZE;
                let frame = |i: i64| {
                    let shower = |x: u32, y: u32| [(120.0 + 12.0 * i as f32, 130.0, 50.0), (300.0 + 12.0 * i as f32, 70.0, 34.0)].iter().any(|(cx, cy, r)| (x as f32 - cx).hypot(y as f32 - cy) < *r);
                    let pixels = (0..w * h).flat_map(|p| if shower(p % w, p / w) { [0, 119, 187, 255] } else if p % w % 64 == 0 || p / w % 64 == 0 { [90, 90, 90, 255] } else { [44, 44, 44, 255] }).collect();
                    rainmap::Frame { at: 1_767_257_000 + i * 600, image: rune::Pixels::from_rgba(w, h, pixels) }
                };
                s.rain.frames = Some(Ok((0..7).map(frame).collect()));
                s.rain.frame = 4;
            }),
            ("weather-map-loading", |s| rain_map(s, None)),
            ("weather-map-no-radar", |s| rain_map(s, Some("No weather radar covers this place"))),
            ("search", |s| { s.mode = Mode::Large; s.tab = Tab::Search }),
            ("search-results", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Search;
                s.finder.apps = Some(vec![config::QuickApp { name: "Notes".into(), launch: "notes".into() }]);
                s.finder.files = ["~/Documents/notes.md", "~/Projects/ripple-notes"].map(Into::into).into();
                s.finder.field.replace_text("notes");
            }),
            ("search-settings", |s| { s.mode = Mode::Large; s.tab = Tab::Search; s.finder.field.replace_text("battery") }),
            ("search-sum", |s| { s.mode = Mode::Large; s.tab = Tab::Search; s.finder.field.replace_text("(12+30)*1.5") }),
            ("workflows", |s| { s.mode = Mode::Large; s.tab = Tab::Workflows }),
            ("workflows-groups", |s| { s.mode = Mode::Large; s.tab = Tab::Workflows; launcher_scene(&mut s.cfg); s.cfg.workflows = vec![config::Workflow { name: "Morning".into(), urls: vec!["news.example".into(), "mail.example".into()] }] }),
            ("workflows-many", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Workflows;
                let app = |i: usize| config::Launcher { group: ["", "Work", "A group with a title too long for the whole width of the tab, which is cut short with an ellipsis", "Play"][i % 4].into(), ..config::QuickApp { name: format!("App number {i}"), launch: "app".into() }.into() };
                s.cfg.quick_apps = (0..40).map(app).collect();
                s.cfg.quick_apps[0].app.name = "An app with a name too long for the whole width of the tab, which is cut short with an ellipsis".into();
            }),
            ("assistant-empty", |s| { s.mode = Mode::Large; s.tab = Tab::Assistant }),
            ("assistant", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Assistant;
                s.ai.turns = [("What is Rust?", "**Rust** is a systems language."), ("Show me a program", "```rust\nfn main() {}\n```")]
                    .map(|(q, a)| tabs::Turn { question: q.into(), answer: a.into(), ended: Some(Ok(())) }).into();
            }),
            ("assistant-error", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Assistant;
                s.ai.turns = vec![tabs::Turn { question: "What is Rust?".into(), answer: "**Rust** is".into(), ended: Some(Err("Error: connection closed".into())) }];
            }),
            ("assistant-thinking", |s| { s.mode = Mode::Large; s.tab = Tab::Assistant; s.ai.turns = vec![tabs::Turn { question: "What is Rust?".into(), answer: String::new(), ended: None }] }),
            ("clipboard", |s| { s.mode = Mode::Large; s.tab = Tab::Clipboard; s.clipboard.push(tabs::Content::Text("Hello from Ripple".into())); }),
            ("clipboard-link", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                for t in ["https://example.org/search?q=ripple", "https://example.org/watch?v=42&utm_source=news#details"] {
                    s.clipboard.push(tabs::Content::Text(t.into()));
                }
            }),
            ("clipboard-tools", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                s.clipboard.push(tabs::Content::Text("1767260460".into()));
                s.clipboard.tools = true;
                s.clipboard.tool_error = Some("JSON: Not JSON".into());
            }),
            ("clipboard-qr", |s| { s.mode = Mode::Large; s.tab = Tab::Clipboard; s.clipboard.show_qr("https://github.com/theoneand33/Ripple/releases/latest") }),
            ("clipboard-qr-too-long", |s| { s.mode = Mode::Large; s.tab = Tab::Clipboard; s.clipboard.show_qr(&"Lorem ipsum ".repeat(300)) }),
            ("clipboard-pinned", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                // A 2×1 PNG header is enough for the row's size; its pixels stay blank headless.
                let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..], &[0, 0, 7, 128, 0, 0, 4, 56]].concat();
                for t in ["ssh deploy@10.0.0.4", "https://github.com/TopMyster/Ripple"] { s.clipboard.push(tabs::Content::Text(t.into())); }
                s.clipboard.toggle_pin(0);
                if let Some(image) = rune::ClipboardImage::from_png(png) { s.clipboard_image(image); }
            }),
            ("clipboard-image-read", |s| {
                (s.mode, s.tab) = (Mode::Large, Tab::ScreenText);
                s.screen_text.from_clipboard = true;
                s.screen_text.shot = rune::ClipboardImage::from_png(include_bytes!("../assets/scenes/receipt.png").as_slice()).map(|i| tabs::Shot::new(i, None));
                s.screen_text.qr = vec!["https://example.com/menu".into()];
                s.screen_text.result = Some(Ok("Lunch menu\nSoup of the day".into()));
            }),
            ("clipboard-code", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                for t in ["A note", "const count = 3;", "#4C9AFF", "https://github.com/theoneand33/Ripple", "print('Hello')"] {
                    s.clipboard.push(tabs::Content::Text(t.into()));
                }
                s.clipboard.category = Some(tabs::ClipboardCategory::Code);
            }),
            ("clipboard-order", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                for t in ["12 High Street", "Ada Lovelace", "ada@example.com", "A note that stays"] { s.clipboard.push(tabs::Content::Text(t.into())); }
                for i in [2, 1, 3] { s.clipboard.pick(i) }
                s.clipboard.ordering = true;
            }),
            ("clipboard-copied", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                s.clipboard.push(tabs::Content::Text("Hello from Ripple".into()));
                s.clipboard.note = Some("Copied. To paste from here, allow Ripple in System Settings, Privacy & Security, Accessibility".into());
            }),
            ("clipboard-stopped", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clipboard;
                for t in ["12 High Street", "ada@example.com", "Ada Lovelace"] { s.clipboard.push(tabs::Content::Text(t.into())); }
                for i in [1, 2] { s.clipboard.pick(i) }
                s.clipboard.ordering = true;
                s.clipboard.note = Some("Pasted 1 of 3, then the window lost focus. The next one is copied".into());
            }),
            ("tasks", |s| { s.mode = Mode::Large; s.tab = Tab::Tasks }),
            ("tasks-due", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.tasks = ["Water the plants due:2026-01-01 every:week", "!!! Ship v0.5 due:2026-01-02T17:00", "Read the RFC", "! Book flights due:2026-01-09"].map(config::Item::new).into();
            }),
            ("tasks-edit", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.tasks = ["!!! Ship v0.5 due:2026-01-02T17:00", "Water the plants due:2026-01-01 every:week"].map(config::Item::new).into();
                let key = s.cfg.tasks[0].key;
                s.tasks.draft = tabs::TaskDraft { priority: 3, due: Some((2026, 1, 2)), time: Some((17, 0)), every: Some(crate::task::Every::Week), editing: Some(key) };
                s.tasks.field.replace_text("Ship v0.5");
            }),
            ("tasks-links", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.notes = vec![config::Item::new("Release plan\nShip it")];
                s.cfg.tasks = ["!! Review [[Release plan]] with [[Bob]] due:2026-01-02", "Book flights"].map(config::Item::new).into();
            }),
            ("tasks-link-menu", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.notes = ["Release plan\nShip it", "Retro notes"].map(config::Item::new).into();
                s.cfg.tasks = ["Review the budget", "Book flights"].map(config::Item::new).into();
                s.tasks.field.replace_text("Prep for [[re");
                s.tasks.field.focused = true;
            }),
            ("reminder", |s| s.remind("Ship v0.5 release notes".into(), 0.0)),
            ("event-alert", |s| s.show_reminder(reminders::Alert::new("Standup".into(), Some("https://meet.example.com/abc".into())), 0.0)),
            ("notify", |s| s.remind("Build passed".into(), 0.0)),
            ("code-alert", |s| s.show_reminder(reminders::Alert::new("Bank".into(), None).with_code(Some("482913".into())), 0.0)),
            ("notification-reply-alert", |s| { s.cfg.mirror_notifications = true; s.show_reminder(reminders::Alert::new("Ana".into(), None).with_actions(Some(mirror::Actions::reply_example())), 0.0) }),
            ("notification-actions-alert", |s| { s.cfg.mirror_notifications = true; s.show_reminder(reminders::Alert::new("Ana".into(), None).with_actions(mirror::Actions::for_app("org.example.Chat", &[("Reply", "app.reply"), ("Mark read", "app.mark-read")])), 0.0) }),
            ("rain-alert", |s| { s.weather.precip = Some((date::now_secs() + 3000, false)); s.remind(s.precip_label(), 0.0) }),
            ("break-reminder", |s| s.remind("Look away 20s".into(), 0.0)),
            ("update-alert", |s| s.remind("Ripple v0.7.0 is out".into(), 0.0)),
            ("tasks-google", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.sync.tasks.account = s.cfg.accounts.len();
                s.cfg.accounts.push(config::Account::Google(sync::google::Google::example(sync::google::Service::Tasks)));
                s.cfg.tasks = vec![config::Item::new("!! Water the plants due:2026-01-02T17:00 every:week")];
            }),
            ("tasks-sync-error", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Tasks;
                s.cfg.tasks = vec![config::Item::new("Water the plants")];
                s.syncs[sync::Kind::Tasks].error = Some(format!("{} refused the sign-in", s.cfg.accounts[s.cfg.sync.tasks.account].provider()));
            }),
            ("calendar", |s| { s.mode = Mode::Large; s.tab = Tab::Calendar }),
            ("calendar-paged", |s| { s.mode = Mode::Large; s.tab = Tab::Calendar; s.calendar.offset = 1 }),
            ("calendar-events", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Calendar;
                s.cfg.events = ["2026-01-01 New Year's brunch", "2026-01-01 09:30 Standup", "2026-01-15 Dentist"].map(config::Item::new).into();
            }),
            ("calendar-feed", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Calendar;
                s.cfg.events = vec![config::Item::new("2026-01-01 09:30 Standup")];
                s.calendar.feed_events = ["2025-12-04 08:00 Gym repeat:FREQ=WEEKLY;BYDAY=TH", "2025-12-30 Ski trip until:2026-01-02", "2026-01-01 12:00 Lunch (Google)"].map(String::from).into();
            }),
            ("calendar-edit", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Calendar;
                s.cfg.events = ["2026-01-01 New Year's brunch", "2026-01-01 09:30 Standup"].map(config::Item::new).into();
                let key = s.cfg.events[1].key;
                s.calendar.editing = Some(key);
                s.calendar.event.replace_text("09:30 Standup");
            }),
            ("habits", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Habits;
                let today = date::days_from_civil(s.today.0, s.today.1, s.today.2);
                s.cfg.habits = vec![
                    config::Habit { name: "Read 20 pages".into(), done: (0..5).map(|i| today - i).collect() },
                    config::Habit { name: "Stretch".into(), done: vec![today - 6, today - 3, today - 1] },
                    config::Habit { name: "No sugar".into(), done: Vec::new() },
                ];
            }),
            ("screen-time-off", |s| { s.mode = Mode::Large; s.tab = Tab::ScreenTime }),
            ("screen-time-off-kept", |s| { screen_time_scene(s); s.cfg.screen_time = false }),
            ("screen-time-empty", |s| { s.mode = Mode::Large; s.tab = Tab::ScreenTime; s.cfg.screen_time = true }),
            ("screen-time", screen_time_scene),
            ("screen-time-week", |s| { screen_time_scene(s); (s.screen_time.week, s.screen_time.armed) = (true, true) }),
            ("screen-time-unreadable", |s| { s.mode = Mode::Large; s.tab = Tab::ScreenTime; s.cfg.screen_time = true; s.screen_time.log.problem = Some(SCREEN_TIME_PROBLEM) }),
            ("screen-time-stopped", |s| { screen_time_scene(s); s.screen_time.log.problem = Some(SCREEN_TIME_PROBLEM) }),
            ("t3", |s| { s.mode = Mode::Large; s.tab = Tab::T3 }),
            ("stocks", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Stocks;
                s.cfg.sure_key = "demo".into();
                let account = |name: &str, balance, cash, positions, cost, value| stocks::Account { name: name.into(), balance, cash, positions, cost, value };
                s.stocks.portfolio = Some(Ok(stocks::Portfolio {
                    currency: "EUR".into(),
                    accounts: vec![account("Trading 212", 26_693.55, 612.45, 5, 21_457.15, 26_081.10), account("Kraken", 8_028.00, 230.50, 2, 5_750.00, 7_797.50)],
                    history: vec![34_409.06, 34_380.0, 34_450.2, 34_430.0, 34_520.8, 34_610.0, 34_590.4, 34_680.0, 34_721.55],
                    market: vec![0.0, -29.06, 70.2, -20.2, 90.8, 89.2, -19.6, 89.6, 41.55],
                    skipped: vec!["Wise (AED)".into()],
                }));
            }),
            ("stocks-watchlist", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Stocks;
                s.cfg.stocks = ["AAPL", "NVDA", "BTC-USD"].map(Into::into).into();
                let quote = |name: &str, currency: &str, price: f64, points: Vec<f64>| stocks::Quote { name: name.into(), currency: currency.into(), price, change: price - points[0], points };
                s.stocks.quotes = [
                    ("AAPL".to_string(), Ok(quote("Apple Inc.", "USD", 228.52, vec![226.0, 227.1, 226.4, 228.0, 228.52]))),
                    ("NVDA".to_string(), Ok(quote("NVIDIA Corporation", "USD", 131.04, vec![134.2, 133.0, 132.5, 131.8, 131.04]))),
                    ("BTC-USD".to_string(), Err("Couldn't reach Yahoo Finance".to_string())),
                ].into();
            }),
            ("clocks", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Clocks;
                let now = date::now_secs();
                let city = |name: &str, offset: i64| Some(net::City { name: name.into(), offset, sun: Some((now - 4 * 3600, now + 5 * 3600)) });
                s.clocks.cities = [("London", city("London", 0)), ("New York", city("New York", -5 * 3600)), ("Tokyo", city("Tokyo", 9 * 3600))].map(|(n, c)| (n.to_string(), c)).into();
            }),
            ("controls", |s| { s.mode = Mode::Large; s.tab = Tab::Controls; s.controls.toggles = [Some(true), Some(false), None, Some(true), Some(true), None, Some(false)]; s.controls.armed = Some(system::Power::Restart) }),
            ("controls-brightness", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Controls;
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false)];
                s.controls.brightness.built_in.displays = vec![brightness::Display::sample("Built-in display", 65)];
                s.controls.brightness.external.displays = vec![brightness::Display::sample("DELL U2720Q", 30), brightness::Display::sample("DELL U2720Q (2)", 100)];
            }),
            ("overview-brightness", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Clock, config::Widget::Panel(Tab::Controls)].map(config::Tile::new).into();
                s.cfg.dashboard[1].h = 6;
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false)];
                s.controls.brightness.built_in.displays = vec![brightness::Display::sample("Built-in display", 65)];
            }),
            ("controls-mixer", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Controls;
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false)];
                s.controls.mixer.audio = sample_audio();
            }),
            ("controls-output", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Controls;
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false)];
                s.controls.mixer.audio = audio::Audio { apps: Vec::new(), ..sample_audio() };
                for (i, o) in s.controls.mixer.audio.outputs.iter_mut().enumerate() { o.current = i == 2 }
                (s.open_select, s.hovered) = (Some("output"), true);
            }),
            ("overview-mixer", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Clock, config::Widget::Panel(Tab::Controls)].map(config::Tile::new).into();
                s.cfg.dashboard[1].h = 6;
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(true), Some(false), Some(false)];
                s.controls.mixer.audio = sample_audio();
            }),
            ("overview-controls", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Clock, config::Widget::Panel(Tab::Controls)].map(config::Tile::new).into();
                s.controls.toggles = [Some(true), Some(true), Some(false), Some(false), Some(false), Some(true), Some(true)];
            }),
            ("colors", |s| { s.mode = Mode::Large; s.tab = Tab::Colors; s.colors.color = [0xe8, 0x5d, 0x75] }),
            ("screen-text", |s| { s.mode = Mode::Large; s.tab = Tab::ScreenText }),
            ("screen-text-read", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.result = Some(Ok("PR review queue\nGitHub\n• PR #482 — notch profile switcher polish\n• PR #491 — Screen Time category colors\nLeave blocking comments only; merge green builds.".into()));
            }),
            ("screenshot", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.shot = rune::ClipboardImage::from_png(include_bytes!("../assets/icons/icon.png").as_slice()).map(|i| tabs::Shot::new(i, None));
            }),
            ("screenshot-copied", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                let png = include_bytes!("../assets/scenes/receipt.png");
                let preview = rune::ImageCache::new(std::sync::Arc::new(|| {})).load(png.to_vec());
                let _ = preview.wait();
                s.screen_text.shot = rune::ClipboardImage::from_png(png.as_slice()).map(|i| tabs::Shot::new(i, Some(preview)));
                s.screen_text.note = Some(Ok("Screenshot copied".into()));
            }),
            ("screenshot-saved", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.shot = rune::ClipboardImage::from_png(include_bytes!("../assets/icons/icon.png").as_slice()).map(|i| tabs::Shot::new(i, None));
                s.screen_text.result = Some(Ok("PR review queue\nGitHub\n• PR #482 — notch profile switcher polish".into()));
                s.screen_text.note = Some(Ok("Screenshot saved".into()));
            }),
            ("markup", |s| mark_up(s, &[
                Mark::Box([396.0, 238.0], [492.0, 278.0]),
                Mark::Blur([208.0, 338.0], [424.0, 370.0]),
                Mark::Arrow([680.0, 330.0], [506.0, 264.0]),
                Mark::Text([640.0, 350.0], "Wrong total".into()),
            ])),
            ("markup-text", |s| {
                mark_up(s, &[Mark::Arrow([680.0, 330.0], [506.0, 264.0])]);
                s.markup_type([640.0, 350.0], &mut rune::Tx::default());
                s.screen_text.label.replace_text("Wrong to");
            }),
            ("screen-text-qr", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.qr = vec!["https://example.com/menu?table=4".into()];
                s.screen_text.result = Some(Ok("Scan to see the menu".into()));
            }),
            ("screen-text-qr-only", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.qr = vec!["WIFI:T:WPA;S:Cafe Guest;P:espresso;;".into()];
                s.screen_text.result = Some(Ok(String::new()));
            }),
            ("screen-text-qr-many", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::ScreenText;
                s.screen_text.qr = ["https://example.com/menu?table=4", "WIFI:T:WPA;S:Cafe Guest;P:espresso;;", "https://example.com/feedback"].map(Into::into).into();
                s.screen_text.result = Some(Ok("Scan to see the menu\nFree Wi-Fi for guests".into()));
            }),
            ("find", |s| find_scene(s, tabs::FindStep::Ready, "")),
            ("find-matches", |s| find_scene(s, tabs::FindStep::Ready, "invoice")),
            ("find-none", |s| find_scene(s, tabs::FindStep::Ready, "receipt")),
            ("find-reading", |s| find_scene(s, tabs::FindStep::Reading(false), "inv")),
            ("find-refused", |s| find_scene(s, tabs::FindStep::Failed("The desktop didn't allow a screenshot. Allow Ripple to take screenshots in its privacy or app permission settings, then try again.".into()), "")),
            ("screen-text-download", |s| { s.mode = Mode::Large; s.tab = Tab::ScreenText; s.screen_text.step = tabs::ScreenTextStep::Reading(true) }),
            ("translate", |s| { s.mode = Mode::Large; s.tab = Tab::Translate; s.cfg.set_api_key("key") }),
            ("translate-no-key", |s| { s.mode = Mode::Large; s.tab = Tab::Translate; s.translate.text.replace_text("Guten Morgen!") }),
            ("translate-running", |s| { translated(s, "Guten Morgen!\n\nDer Zug fährt", None) }),
            ("translate-done", |s| { translated(s, "Guten Morgen!\n\nDer Zug fährt um neun Uhr ab.", Some(Ok(()))) }),
            // The text, the language and the provider all changed since.
            ("translate-stale", |s| {
                translated(s, "Guten Morgen!\n\nDer Zug fährt um neun Uhr ab.", Some(Ok(())));
                s.translate.text.replace_text("See you tomorrow.");
                (s.cfg.translate_to, s.cfg.ai_provider) = (config::Language::French, "ollama".into());
            }),
            ("translate-error", |s| translated(s, "Guten Morgen!", Some(Err("Error: connection closed".into())))),
            ("translate-long", |s| { translated(s, "", None); s.translate.result = None; s.translate.text.replace_text(&"The train leaves at nine. ".repeat(250)) }),
            ("translate-languages", |s| { s.mode = Mode::Large; s.tab = Tab::Translate; s.cfg.set_api_key("key"); (s.open_select, s.hovered) = (Some("translate-to"), true) }),
            ("translate-win95", |s| { s.cfg.set_theme("win95"); translated(s, "Guten Morgen!\n\nDer Zug fährt um neun Uhr ab.", Some(Ok(()))) }),
            ("teleprompter", |s| { teleprompter(s); s.prompter.at = 0.3 }),
            ("teleprompter-playing", |s| { teleprompter(s); s.prompter_toggle(&mut rune::Tx::default()) }),
            ("teleprompter-edit", |s| { teleprompter(s); s.prompter.editing = true; s.cfg.notes = vec![config::Item::new("Launch talk")] }),
            ("teleprompter-empty", |s| { s.mode = Mode::Large; s.tab = Tab::Teleprompter }),
            ("pomodoro", |s| { s.mode = Mode::Large; s.tab = Tab::Pomodoro; s.pomodoro.left = 18.0 * 60.0 + 42.0; s.pomodoro.rounds = 2 }),
            ("pomodoro-long-break", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Pomodoro;
                s.cfg.pomodoro_long_break = 15;
                s.pomodoro = tabs::Pomodoro::new(tabs::PomodoroLengths::of(&s.cfg));
                s.pomodoro.enter(tabs::PomodoroPhase::LongBreak);
                (s.pomodoro.left, s.pomodoro.rounds) = (11.0 * 60.0 + 30.0, 4);
            }),
            // Ends on the app clock, which starts near zero in a headless render.
            ("timer", |s| { s.mode = Mode::Large; s.tab = Tab::Pomodoro; s.pomodoro.clock = tabs::Clock::Timer; s.pomodoro.timer.set(10.0, 0.0); s.pomodoro.timer.left = 4.0 * 60.0 + 12.0 }),
            ("stopwatch", |s| { s.mode = Mode::Large; s.tab = Tab::Pomodoro; s.pomodoro.clock = tabs::Clock::Stopwatch; s.pomodoro.stopwatch.elapsed = 83.0 }),
            ("timer-done", |s| { s.pomodoro.timer.rung = true; s.pomodoro.timer.left = 0.0 }),
            ("timer-label", |s| { s.mode = Mode::Large; s.tab = Tab::Pomodoro; s.pomodoro.clock = tabs::Clock::Timer; s.pomodoro.timer.set(10.0, 0.0); s.pomodoro.timer.left = 4.0 * 60.0 + 12.0; s.pomodoro.timer.name.replace_text("pasta") }),
            ("timer-label-live", |s| {
                let now = crate::date::wall();
                s.pomodoro.timer.name.replace_text("pasta");
                s.pomodoro.timer.ends = Some(now + 4.0 * 60.0 + 12.0);
                s.pomodoro.tick_all(now);
            }),
            ("timer-label-done", |s| { s.pomodoro.timer.name.replace_text("pasta"); s.pomodoro.timer.rung = true; s.pomodoro.timer.left = 0.0 }),
            ("stopwatch-live", |s| { s.pomodoro.stopwatch.elapsed = 3723.0; s.pomodoro.stopwatch.since = Some(crate::date::wall() - 3723.0) }),
            ("pomodoro-live", |s| { let now = crate::date::wall(); s.pomodoro.ends = Some(now + 15.0 * 60.0 + 23.0); s.pomodoro.tick(now); }),
            ("match", |s| {
                // A window that isn't there: the scene only draws the alert.
                #[cfg(target_os = "linux")]
                let window = platform::WindowId::X11(0);
                #[cfg(windows)]
                let window = platform::WindowId::Hwnd(0);
                #[cfg(target_os = "macos")]
                let window = platform::WindowId::App(0);
                s.set_game(Some(games::Match { game: "Counter-Strike 2", target: games::Target::Window(window) }));
            }),
            ("match-league", |s| { s.set_game(Some(games::Match { game: "League of Legends", target: games::Target::League(Default::default()) })); }),
            ("fps", |s| { s.cfg.fps_counter = true; s.set_fps(Some(fps::Rate { fps: 144, low: Some(97) })); }),
            ("fps-starting", |s| { s.cfg.fps_counter = true; s.set_fps(Some(fps::Rate { fps: 60, low: None })); }),
            ("fps-bubble", |s| {
                s.cfg.fps_counter = true;
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut rune::Tx::default());
                s.set_fps(Some(fps::Rate { fps: 144, low: Some(97) }));
            }),
            ("download", |s| { s.set_download(Some(downloads::Progress { fraction: Some(0.42), count: 1, done: false }), &mut rune::Tx::default()); }),
            ("download-done", |s| { let mut tx = rune::Tx::default(); s.set_download(Some(downloads::Progress { fraction: Some(0.9), count: 1, done: false }), &mut tx); s.set_download(Some(downloads::Progress { fraction: Some(1.0), count: 1, done: true }), &mut tx); }),
            ("build", |s| { s.set_builds(vec![builds::Build::new(1, "Ripple", builds::State::Running(Some(42)))]); }),
            ("build-no-percent", |s| { s.set_builds(vec![builds::Build::new(1, "Ripple", builds::State::Running(None))]); }),
            ("build-passed", |s| { s.set_builds(vec![builds::Build::new(1, "Ripple", builds::State::Passed)]); }),
            ("build-failed", |s| { s.set_builds(vec![builds::Build::new(1, "Ripple", builds::State::Failed)]); }),
            ("build-long-name", |s| { s.set_builds(vec![builds::Build::new(1, "a-monorepo-package-with-a-long-name", builds::State::Failed)]); }),
            ("build-bubbles", |s| {
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut rune::Tx::default());
                s.set_builds([builds::State::Failed, builds::State::Passed, builds::State::Running(Some(42))].into_iter().zip(1..).map(|(state, key)| builds::Build::new(key, "Ripple", state)).collect());
            }),
            ("calculator", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Calculator;
                s.cfg.calc_tape = vec![("5 km to mi".into(), "3.106856 mi".into()), ("1299 * 0.8".into(), "1039.2".into()), ("(12 + 30) / 7".into(), "6".into())];
                s.calc.input.replace_text("1039.2 + 15%4");
            }),
            ("notes", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = [
                    "PR review queue\nGitHub\n• PR #482 — notch profile switcher polish\n• PR #491 — Screen Time category colors\n\nLeave blocking comments only; merge green builds.",
                    "Sprint board\nIn progress • MN-214 — Code hosting",
                    "Merge checklist\nBefore merge: CI green, changelog",
                ].map(config::Item::new).into();
                s.open_note(0);
            }),
            ("notes-markdown", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = vec![config::Item::new("Release plan\n# v1.0\nShip **live preview** and `cargo test`, *then* tag it.\n- [x] ~~Write notes~~\n- [ ] Read the [docs](https://example.com)\n> Quoted text\n## Next\nThe caret's line shows **its** source.")];
                s.open_note(0);
                // The caret on the third line, which shows its Markdown source.
                let at = s.notes.editor.text.find("tag it.").unwrap_or(0);
                s.notes.editor.set_caret(at);
                s.notes.editor.focused = true;
            }),
            ("notes-code", notes_code),
            ("notes-code-win95", |s| { s.cfg.set_theme("win95"); notes_code(s) }),
            ("notes-code-light", |s| { (s.cfg.bg_color, s.cfg.text_color) = ("#FFFFFF".into(), "#1A1A1A".into()); notes_code(s) }),
            ("notes-links", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = ["Release plan\nFirst [[Book flights]], then read [[Trip ideas]].\nThe caret's line shows [[Book flights]] as typed.", "Trip ideas\nLisbon"].map(config::Item::new).into();
                s.cfg.tasks = vec![config::Item::new("Book flights due:2026-01-09")];
                s.open_note(0);
                let at = s.notes.editor.text.find("as typed").unwrap_or(0);
                s.notes.editor.set_caret(at);
                s.notes.editor.focused = true;
            }),
            ("notes-link-menu", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = ["Sprint\nAsk about @re", "Release plan", "Retro notes"].map(config::Item::new).into();
                s.cfg.tasks = vec![config::Item::new("Review the budget")];
                s.open_note(0);
                s.notes.editor.set_caret(s.notes.editor.text.len());
                s.notes.editor.focused = true;
                s.picker.pick = 1;
            }),
            ("notes-table", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = vec![config::Item::new("Release owners\n| Step  | **Owner** | Due   |\n|-------|-----------|-------|\n| Build | CI        | Mon   |\n| Tag   | *me*      | Tue   |\n| Ship  | `bot`     | Wed   |\n\nPipes that line up show as columns.")];
                s.open_note(0);
            }),
            ("obsidian", obsidian_scene),
            ("obsidian-clash", |s| {
                obsidian_scene(s);
                s.obsidian.editor.insert("Typed in Ripple. ");
                if let Some(open) = &mut s.obsidian.open { open.clash = Some(tabs::VaultClash::Changed("Typed in Obsidian.".into())) }
            }),
            ("obsidian-gone", |s| {
                obsidian_scene(s);
                s.obsidian.editor.insert("Typed in Ripple. ");
                if let Some(open) = &mut s.obsidian.open { open.clash = Some(tabs::VaultClash::Gone) }
            }),
            ("obsidian-unreadable", |s| {
                obsidian_scene(s);
                (s.obsidian.notes, s.obsidian.open) = (None, None);
                s.obsidian.list_error = Some("Can't read the vault: its folder is missing".into());
            }),
            ("notes-pinned-search", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Notes;
                s.cfg.notes = ["Groceries\nMilk, eggs", "Sprint board\nMN-214", "Merge checklist\nCI green", "Board games\nCatan"].map(config::Item::new).into();
                s.cfg.pinned_notes = vec![s.cfg.notes[2].key];
                s.notes.search.replace_text("c");
                s.open_note(2);
            }),
            ("stremflix", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Stremflix;
                let entry = |id: &str, title: &str, position| stremflix::Entry { kind: "movie".into(), id: id.into(), title: title.into(), poster: None, position, duration: 100.0 };
                s.stremflix.entries = Some(Ok(vec![entry("a", "Big Buck Bunny", 40.0), entry("b", "Sintel", 80.0), entry("c", "A Very Long Title That Truncates", 10.0), entry("d", "Tears of Steel", 60.0), entry("e", "Elephants Dream", 5.0)]));
            }),
            ("system", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::System;
                s.percent = Some(57);
                s.bluetooth = vec![bluetooth_device("WH-1000XM4", Some(80)), bluetooth_device("Wireless Keyboard K380", Some(15)), bluetooth_device("Speaker", None)];
                const GB: u64 = 1 << 30;
                s.stats = Some(system::Stats { cpu: 7.0, mem_used: 29 * GB, mem_total: 48 * GB, disk_free: 810 * GB, disk_total: 990 * GB, down: 15_200, up: 3_100,
                    top_cpu: vec![("firefox".into(), 12.4), ("rust-analyzer".into(), 6.1), ("ripple".into(), 0.8)],
                    top_mem: vec![("firefox".into(), 3 * GB + GB / 5), ("rust-analyzer".into(), 2 * GB), ("Slack".into(), 900 << 20)],
                    gpus: vec![gpu::Gpu { name: "NVIDIA GeForce RTX 4070".into(), busy: 64.0, activity: gpu::Activity::Utilization, memory: Some((5 * GB + GB / 2, 12 * GB)) },
                        gpu::Gpu { name: "Intel UHD Graphics 770".into(), busy: 3.0, activity: gpu::Activity::AwakeEstimate, memory: None }] });
            }),
            ("agents", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Agents;
                let session = |key: &str, agent: &str, cwd: &str, working, detail: &str| agents::Session { key: key.into(), agent: agent.into(), cwd: cwd.into(), working, detail: detail.into(), ..Default::default() };
                s.agents.sessions = vec![
                    session("claude-1", "claude", "/home/me/ripple", true, ""),
                    session("opencode-2", "opencode", "/home/me/site", false, ""),
                    session("codex-3", "codex", "/home/me/api", true, "Add rate limiting to the login endpoint"),
                    session("claude-4", "claude", "/home/me/notes", false, "Done: the README now covers the hook setup."),
                ];
                let choice = |label: &str| agents::Choice { label: label.into(), description: String::new() };
                s.agents.requests = vec![
                    agents::Request { key: "r1".into(), session: "claude-1".into(), tool: "Bash".into(), detail: "cargo build --release".into(), questions: Vec::new() },
                    agents::Request { key: "r2".into(), session: "opencode-2".into(), tool: "AskUserQuestion".into(), detail: String::new(), questions: vec![agents::Question {
                        question: "Which framework should the site use?".into(), header: "Framework".into(), options: vec![choice("Astro"), choice("Next.js"), choice("Plain HTML")], multi_select: false,
                    }] },
                ];
                s.agents.picks.insert(("r2".into(), 0), vec!["Astro".into()]);
            }),
            ("limits", |s| limits_scene(s, 0)),
            // The agents below the fold: three windows, an error, and an unlimited plan.
            ("limits-more", |s| limits_scene(s, 2)),
            ("plugins", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Plugins;
                // RIPPLE_PLUGINS=FILE shows that plugin; otherwise the example.
                if s.plugins.list.is_empty() { s.plugins.list.push(plugins::Plugin::load("example.lua".into(), None, include_str!("../plugins/example.lua"), None)) }
            }),
            ("plugins-todo", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Plugins;
                let mut p = plugins::Plugin::load("todo.lua".into(), None, include_str!("../plugins/todo.lua"), None);
                for task in ["Buy milk", "Ship the plugin API"] { p.type_key("draft", task); p.submit("draft") }
                p.type_key("draft", "Write the dra");
                p.press_key("item-1");
                s.plugins.list = vec![p];
            }),
            ("plugin-live", |s| {
                let mut p = plugins::Plugin::load("example.lua".into(), None, include_str!("../plugins/example.lua"), None);
                p.press_key("start");
                s.plugins.list = vec![p];
            }),
            ("plugin-live-bubble", |s| {
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut tx);
                let mut p = plugins::Plugin::load("example.lua".into(), None, include_str!("../plugins/example.lua"), None);
                p.press_key("start");
                s.plugins.list = vec![p];
            }),
            ("plugins-empty", |s| { s.mode = Mode::Large; s.tab = Tab::Plugins; s.plugins = Default::default() }),
            ("shelf-drop", |s| { s.mode = Mode::Large; s.tab = Tab::Shelf; s.shelf.dropping = true }),
            ("shelf", |s| { s.mode = Mode::Large; s.tab = Tab::Shelf; s.cfg.shelf = vec!["/home/me/Report final.pdf".into(), "/home/me/photo.png".into()] }),
            ("shelf-selected", |s| {
                s.mode = Mode::Large; s.tab = Tab::Shelf;
                s.cfg.shelf = ["/home/me/Report final.pdf", "/home/me/photo.png", "/home/me/notes.txt"].map(Into::into).into();
                s.shelf.selected = ["/home/me/Report final.pdf", "/home/me/notes.txt"].map(Into::into).into();
            }),
            ("shelf-sync-error", |s| { s.mode = Mode::Large; s.tab = Tab::Shelf; s.cfg.shelf = vec!["/home/me/photo.png".into()]; s.shelf.sync.error = Some(format!("{} refused the sign-in", s.cfg.accounts[s.cfg.sync.shelf.account].provider())) }),
            ("shelf-unsynced", |s| {
                s.mode = Mode::Large; s.tab = Tab::Shelf;
                (s.cfg.nc_mut().url, s.cfg.nc_mut().user) = ("https://cloud.example".into(), "me".into());
                s.cfg.shelf = ["/home/me/Report final.pdf", "/home/me/Photos", "/home/me/notes.txt"].map(Into::into).into();
                s.shelf.sync.unsynced = vec!["/home/me/Photos".into()];
            }),
            ("shelf-tracked", |s| {
                s.mode = Mode::Large; s.tab = Tab::Shelf;
                (s.cfg.nc_mut().url, s.cfg.nc_mut().user) = ("https://cloud.example".into(), "me".into());
                s.cfg.shelf = ["/home/me/Downloads/Boarding pass.pdf", "/home/me/Report final.pdf"].map(Into::into).into();
                s.cfg.shelf_tracked = vec!["/home/me/Downloads/Boarding pass.pdf".into()];
            }),
            ("shelf-phone", |s| { phone_scene(s); s.shelf.phone = tabs::Phone::Choosing }),
            ("shelf-phone-send", |s| { phone_scene(s); s.shelf.phone = phone(3, 1, None, 0, None) }),
            ("shelf-phone-sending", |s| { phone_scene(s); s.shelf.phone = phone(3, 0, Some("192.168.1.23"), 1, Some(0.46)) }),
            ("shelf-phone-receive", |s| { phone_scene(s); s.shelf.phone = phone(0, 0, Some("192.168.1.23"), 0, None) }),
            ("phone-live", |s| s.shelf.phone = phone(3, 0, None, 0, None)),
            ("phone-live-progress", |s| { (s.cfg.hide_inactive, s.shelf.phone) = (true, phone(3, 0, Some("192.168.1.23"), 1, Some(0.46))) }),
            ("shelf-menu", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = vec!["/home/me/Report final.pdf".into(), "/home/me/photo.png".into()];
                s.shelf.menu = Some(("/home/me/photo.png".into(), rune::PointerPress { x: 500.0, y: 90.0 }));
                (s.open_select, s.hovered) = (Some("shelf"), true);
            }),
            ("shelf-convert", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = vec!["/home/me/Report final.pdf".into(), "/home/me/photo.png".into()];
                s.shelf.menu = Some(("/home/me/photo.png".into(), rune::PointerPress { x: 500.0, y: 90.0 }));
                (s.open_select, s.hovered) = (Some(tabs::SHELF_CONVERT), true);
            }),
            ("shelf-convert-document", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = vec!["/home/me/IMG_2041.heic".into(), "/home/me/Report.docx".into()];
                s.shelf.menu = Some(("/home/me/Report.docx".into(), rune::PointerPress { x: 500.0, y: 90.0 }));
                (s.open_select, s.hovered) = (Some(tabs::SHELF_CONVERT), true);
            }),
            ("shelf-convert-selection", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = ["/home/me/beach.png", "/home/me/boat.jpg", "/home/me/notes.txt"].map(Into::into).into();
                s.shelf.selected = s.cfg.shelf[..2].to_vec();
                s.shelf.menu = Some(("/home/me/boat.jpg".into(), rune::PointerPress { x: 500.0, y: 90.0 }));
                (s.open_select, s.hovered) = (Some(tabs::SHELF_CONVERT), true);
            }),
            ("shelf-convert-failed", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = ["/home/me/beach.webp", "/home/me/beach.png", "/home/me/boat.jpg", "/home/me/scan.tiff"].map(Into::into).into();
                s.shelf.selected = s.cfg.shelf[1..].to_vec();
                s.shelf.failed = [("boat.jpg", "The image format could not be determined"), ("scan.tiff", "No such file or directory (os error 2)")].map(|(f, e)| (f.into(), e.into())).into();
            }),
            ("shelf-rename", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Shelf;
                s.cfg.shelf = vec!["/home/me/Report final.pdf".into()];
                s.shelf.renaming = Some("/home/me/Report final.pdf".into());
                s.shelf.name = rune::TextEdit::new("Report final.pdf");
            }),
            ("shelf-undo", |s| { s.mode = Mode::Large; s.tab = Tab::Shelf; s.undo = Some(tabs::Undo::Shelf(vec!["/home/me/photo.png".into()])) }),
            ("t3-device", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::T3;
                s.cfg.t3_devices = vec![config::T3Device { name: "Laptop".into(), url: "http://127.0.0.1:3773".into(), token: "t".into(), detected: false }];
                s.t3.data = Some(t3::Loaded {
                    favorites: vec![t3::Favorite { instance_id: "claude".into(), model: "opus".into(), label: "Claude Opus".into() }],
                    runtime_mode: "full-access".into(),
                    links: vec![t3::Link { id: "env".into(), label: "Desktop".into() }],
                });
                s.t3.projects = Some(vec![t3::Project { id: "p".into(), title: "Ripple".into(), path: "/src/ripple".into() }]);
                s.t3.status = "Thread started in Ripple".into();
            }),
            ("playing", |s| {
                s.mode = Mode::Quick;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "A Very Long Song Title That Scrolls".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut tx);
            }),
            ("playing-metered", |s| {
                s.mode = Mode::Quick;
                s.metered = true;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut tx);
            }),
            ("playing-bubbles", |s| {
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, ..Default::default() }), &mut tx);
                let now = crate::date::wall();
                s.pomodoro.ends = Some(now + 15.0 * 60.0 + 23.0);
                s.pomodoro.tick(now);
                s.set_download(Some(downloads::Progress { fraction: None, count: 2, done: false }), &mut tx);
                s.set_caps_lock(true);
            }),
            ("meeting", |s| { meeting_scene(s, Some(false)) }),
            ("meeting-muted", |s| { meeting_scene(s, Some(true)); s.mode = Mode::Quick }),
            ("meeting-zoom-muted-discord", |s| { meeting_scene(s, Some(true)); discord_scene(s); s.mode = Mode::Quick }),
            ("meeting-large", |s| { meeting_scene(s, Some(false)); s.mode = Mode::Large; s.tab = Tab::Call }),
            ("meeting-large-no-mute", |s| { meeting_scene(s, None); s.mode = Mode::Large; s.tab = Tab::Call }),
            ("meeting-left-muted", |s| { meeting_scene(s, Some(true)); s.mode = Mode::Large; s.tab = Tab::Call; s.calls_set(None, None, std::time::Instant::now()); }),
            ("meeting-ended", |s| { meeting_scene(s, None); s.mode = Mode::Large; s.tab = Tab::Call; s.calls_set(None, None, std::time::Instant::now()); }),
            ("meeting-discord-takeover", |s| {
                s.calls_set(Some(calls::App::Discord), None, std::time::Instant::now());
                s.mode = Mode::Large;
                s.tab = Tab::Call;
                discord_scene(s);
            }),
            ("meeting-discord-muted-takeover", |s| {
                s.calls_set(Some(calls::App::Discord), Some(("demo".into(), Some(true))), std::time::Instant::now());
                s.mode = Mode::Large;
                s.tab = Tab::Call;
                discord_scene(s);
            }),
            ("meeting-discord-unknown-mute", |s| {
                s.calls_set(Some(calls::App::Discord), Some(("demo".into(), Some(true))), std::time::Instant::now());
                s.calls_set(Some(calls::App::Discord), Some(("demo".into(), None)), std::time::Instant::now());
                s.mode = Mode::Large;
                s.tab = Tab::Call;
                discord_scene(s);
            }),
            ("call-agents", |s| {
                discord_scene(s);
                s.agents.sessions = vec![agents::Session { key: "a".into(), agent: "claude".into(), working: true, ..Default::default() }];
            }),
            ("playing-progress", |s| {
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, progress: Some((80, 200)), ..Default::default() }), &mut tx);
                s.set_capture(None, Some(true), &mut tx);
                s.poll(4.0, &mut tx); // the mic alert ends; its dot stays
            }),
            ("overview-playing", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, progress: Some((89, 200)), ..Default::default() }), &mut tx);
            }),
            ("overview-playing-long", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "A Long Mix".into(), artist: "Artist".into(), playing: true, progress: Some((3912, 4512)), ..Default::default() }), &mut tx);
            }),
            ("overview-length", |s| {
                s.show_track_length = true;
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, progress: Some((89, 200)), ..Default::default() }), &mut tx);
            }),
            ("overview-lyrics", |s| {
                s.cfg.lyrics = true;
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                let mut tx = rune::Tx::default();
                s.set_track(Some(system::Track { name: "Song".into(), artist: "Artist".into(), playing: true, progress: Some((89, 200)), ..Default::default() }), &mut tx);
                s.lyrics = Some(net::parse_lrc("[01:20.00]The line before\n[01:28.50]And this is the line sung now"));
            }),
            ("overview", |s| { s.mode = Mode::Large; s.tab = Tab::Overview; s.cfg.location = "Lisbon".into(); s.weather.temp = Some(21); s.percent = Some(64) }),
            ("overview-panels", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Clock, config::Widget::Battery, config::Widget::Panel(Tab::Tasks), config::Widget::Panel(Tab::System)].map(config::Tile::new).into();
                s.cfg.tasks = vec![config::Item::new("Ship the dashboard"), config::Item::new("Water the plants")];
            }),
            ("overview-water", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Clock, config::Widget::Water].map(config::Tile::new).into();
                (s.cfg.water_day, s.cfg.water_count) = (date::days_from_civil(s.today.0, s.today.1, s.today.2), 3);
            }),
            ("overview-contributions", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Contributions].map(config::Tile::new).into();
                (s.cfg.github_user, s.cfg.leetcode_user) = ("octocat".into(), "ana".into());
                let today = date::days_from_civil(s.today.0, s.today.1, s.today.2);
                let graph = |seed: i64| (0..365).filter(|d| (d * seed) % 7 < 3 || *d < 6).map(|d| (today - d, ((d * seed) % 4 + 1) as u8)).collect::<Vec<_>>();
                s.contributions.github = Some(("octocat".into(), Ok(graph(5))));
                s.contributions.leetcode = Some(("ana".into(), Ok(graph(3))));
            }),
            ("discord", |s| { s.mode = Mode::Large; s.tab = Tab::Discord; discord_scene(s) }),
            ("overview-discord", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Tile::new(config::Widget::Voice), config::Tile::new(config::Widget::Clock), config::Tile::new(config::Widget::Voice).sized(4, 1)].into();
                discord_scene(s);
            }),
            ("overview-quote", |s| { s.mode = Mode::Large; s.tab = Tab::Overview; s.cfg.dashboard = [config::Widget::Quote, config::Widget::Clock].map(config::Tile::new).into() }),
            ("overview-day", |s| {
                s.mode = Mode::Large;
                s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Widget::Day].map(config::Tile::new).into();
                s.cfg.events = ["2026-01-01 09:30 Standup", "2026-01-01 13:00 Lunch with Sam"].map(config::Item::new).into();
                s.cfg.tasks = ["Ship v0.5 due:2026-01-01T17:00"].map(config::Item::new).into();
            }),
            ("overview-wide", |s| {
                s.mode = Mode::Large; s.tab = Tab::Overview;
                // Too tall for four columns: side by side in five.
                s.cfg.dashboard = [(config::Widget::Media, 3), (config::Widget::Clock, 2), (config::Widget::Quote, 3), (config::Widget::Battery, 2)].map(|(w, n)| config::Tile::new(w).sized(n, 3)).into();
            }),
            ("overview-players", |s| {
                s.mode = Mode::Large; s.tab = Tab::Overview;
                s.cfg.dashboard = [config::Tile::new(config::Widget::Media).sized(2, 3)].into();
                s.track = Some(system::Track { name: "Song".into(), artist: "Band".into(), playing: true, player: "spotify".into(), players: vec!["firefox.instance_1_2".into(), "spotify".into()], ..Default::default() });
            }),
            ("overview-full", |s| {
                s.cfg.notch_mode = true; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)); s.mode = Mode::Large; s.tab = Tab::Overview;
                // Too tall at any width: every tile shrinks to show at a glance.
                s.cfg.dashboard = config::Widget::OWN.into_iter().map(|w| config::Tile::new(w).sized(4, 3)).collect();
            }),
            ("overview-small", |s| { sized_widgets(s, 2, 1) }),
            ("overview-tiny", |s| { sized_widgets(s, 1, 1) }),
            ("overview-roomy", |s| { sized_widgets(s, 4, 3); s.cfg.dashboard.truncate(4) }),
            ("overview-narrow", |s| { sized_widgets(s, 1, 2) }),
            ("overview-edit", |s| { s.mode = Mode::Large; s.tab = Tab::Overview; s.dashboard.edit = true }),
            ("overview-drag-in", |s| { s.mode = Mode::Large; s.tab = Tab::Overview; s.dashboard.edit = true; s.dashboard.add = Some((config::Widget::Quote, Some(2))) }),
            ("overview-resize", |s| { s.mode = Mode::Large; s.tab = Tab::Overview; s.dashboard.edit = true; s.dashboard.drag = Some((0, -130.0, -60.0, true)) }),
            ("camera", |s| { let mut tx = rune::Tx::default(); s.set_capture(Some(true), None, &mut tx); }),
            ("capture-both", |s| {
                let mut tx = rune::Tx::default();
                s.set_capture(Some(true), Some(true), &mut tx);
                s.poll(4.0, &mut tx); // the camera alert ends; the mic alert takes its turn
                s.poll(8.0, &mut tx); // both icons stay
            }),
            ("bluetooth-off", |s| { let mut tx = rune::Tx::default(); s.set_bluetooth(vec![bluetooth_device("WH-1000XM4", None)], &mut tx); s.set_bluetooth(Vec::new(), &mut tx); s.set_bluetooth(Vec::new(), &mut tx); }),
            ("bluetooth-low", |s| { s.set_bluetooth(vec![bluetooth_device("WH-1000XM4", Some(15))], &mut rune::Tx::default()); }),
            ("vpn", |s| { s.cfg.vpn_alerts = true; let mut tx = rune::Tx::default(); s.set_vpn(Some(vpn_exit()), &mut tx); }),
            ("vpn-live", |s| { s.cfg.vpn_alerts = true; let mut tx = rune::Tx::default(); s.set_vpn(Some(vpn_exit()), &mut tx); s.poll(4.0, &mut tx); }),
            ("vpn-off", |s| { s.cfg.vpn_alerts = true; let mut tx = rune::Tx::default(); s.set_vpn(Some(vpn_exit()), &mut tx); s.poll(4.0, &mut tx); s.set_vpn(None, &mut tx); }),
            ("screenshot-alert", |s| { s.cfg.screenshot_alerts = true; s.screenshot_saved("Screenshot.png".into(), std::time::SystemTime::now(), Some(screenshot_thumb()), &mut rune::Tx::default()); }),
            // A HEIC (macOS) or an image that can't be read: the icon stands in.
            ("screenshot-unread", |s| { s.cfg.screenshot_alerts = true; s.screenshot_saved("Screenshot.heic".into(), std::time::SystemTime::now(), None, &mut rune::Tx::default()); }),
            ("notch", |s| { s.cfg.notch_mode = true; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)) }),
            ("notch-large", |s| { s.cfg.notch_mode = true; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)); s.mode = Mode::Large }),
            ("mini-notch", |s| { s.cfg.notch_mode = true; s.cfg.notch_mini = true; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)) }),
            ("mini-notch-single", |s| { s.cfg.notch_mode = true; s.cfg.notch_mini = true; s.cfg.show_info_idle = true; s.weather.temp = None; s.percent = None; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)) }),
            ("island-scale", |s| { s.cfg.island_scale = 80.0; s.cfg.compact_opacity = 60.0; s.cfg.standby = true; s.mode = Mode::Quick; s.placement = island::Placement::of(&s.cfg, (1920.0, 1080.0)) }),
            ("win95", |s| { s.cfg.set_theme("win95"); s.mode = Mode::Large }),
            ("privacy-on", |s| s.toggle_presenting(&mut rune::Tx::default())),
            ("privacy-off", |s| { s.cfg.presenting = true; s.toggle_presenting(&mut rune::Tx::default()) }),
            ("privacy-quick", |s| presenting(s, "quick")),
            ("privacy-capture", |s| presenting(s, "capture-both")),
            ("privacy-notch", |s| presenting(s, "notch")),
            ("privacy-overview-edit", |s| presenting(s, "overview-edit")),
            ("privacy-clipboard", |s| presenting(s, "clipboard")),
            ("privacy-clipboard-qr", |s| presenting(s, "clipboard-qr")),
            ("privacy-stocks", |s| presenting(s, "stocks")),
            ("privacy-stocks-watchlist", |s| presenting(s, "stocks-watchlist")),
            ("privacy-assistant", |s| presenting(s, "assistant")),
            ("privacy-tasks-due", |s| presenting(s, "tasks-due")),
            ("privacy-calendar-events", |s| presenting(s, "calendar-events")),
            ("privacy-notes", |s| presenting(s, "notes")),
            ("privacy-habits", |s| presenting(s, "habits")),
            ("privacy-screen-time", |s| presenting(s, "screen-time")),
            ("privacy-t3-device", |s| presenting(s, "t3-device")),
            ("privacy-agents", |s| presenting(s, "agents")),
            ("privacy-limits", |s| presenting(s, "limits")),
            ("privacy-stremflix", |s| presenting(s, "stremflix")),
            ("privacy-shelf", |s| presenting(s, "shelf")),
            ("privacy-calculator", |s| presenting(s, "calculator")),
            ("privacy-screen-text-read", |s| presenting(s, "screen-text-read")),
            ("privacy-find-matches", |s| presenting(s, "find-matches")),
            ("privacy-markup", |s| presenting(s, "markup")),
            ("privacy-translate-done", |s| presenting(s, "translate-done")),
            ("privacy-teleprompter", |s| presenting(s, "teleprompter")),
            ("privacy-weather-cities", |s| presenting(s, "weather-cities")),
            ("privacy-plugins-todo", |s| presenting(s, "plugins-todo")),
            ("privacy-search-results", |s| presenting(s, "search-results")),
            ("privacy-system", |s| presenting(s, "system")),
            ("privacy-discord", |s| presenting(s, "discord")),
            ("privacy-timer-label", |s| presenting(s, "timer-label")),
            ("privacy-overview-small", |s| presenting(s, "overview-small")),
            ("privacy-overview-roomy", |s| presenting(s, "overview-roomy")),
            ("privacy-overview-tiny", |s| presenting(s, "overview-tiny")),
            ("privacy-overview-lyrics", |s| presenting(s, "overview-lyrics")),
            ("privacy-overview-discord", |s| presenting(s, "overview-discord")),
            ("privacy-playing", |s| presenting(s, "playing")),
            ("privacy-event-alert", |s| presenting(s, "event-alert")),
            ("privacy-code-alert", |s| presenting(s, "code-alert")),
            ("privacy-notification-reply-alert", |s| presenting(s, "notification-reply-alert")),
            ("privacy-notification-actions-alert", |s| presenting(s, "notification-actions-alert")),
            ("privacy-screenshot-alert", |s| presenting(s, "screenshot-alert")),
            ("privacy-build", |s| presenting(s, "build")),
            ("privacy-bluetooth-low", |s| presenting(s, "bluetooth-low")),
            ("privacy-vpn", |s| presenting(s, "vpn")),
            ("privacy-vpn-live", |s| presenting(s, "vpn-live")),
            ("privacy-timer-label-live", |s| presenting(s, "timer-label-live")),
            ("privacy-plugin-live", |s| presenting(s, "plugin-live")),
            ("privacy-meeting-zoom-muted-discord", |s| presenting(s, "meeting-zoom-muted-discord")),
        ],
        ..AppSpec::new("Ripple", CANVAS, || unreachable!("state comes from App::init"), island::view)
    }
}

/// A scene: the Shelf with files to send to a phone.
fn phone_scene(s: &mut Island) {
    (s.mode, s.tab) = (Mode::Large, Tab::Shelf);
    s.cfg.shelf = ["/home/me/Report final.pdf", "/home/me/photo.png", "/home/me/notes.txt"].map(Into::into).into();
}

/// A scene's phone transfer, with no port behind it: `files` offered, or receiving for 0.
fn phone(files: usize, skipped: usize, client: Option<&str>, done: usize, progress: Option<f32>) -> tabs::Phone {
    let status = transfer::Status { client: client.and_then(|c| c.parse().ok()), done, progress, left: std::time::Duration::from_secs(247), end: None };
    tabs::PhoneOpen::new(None, "http://192.168.1.7:49152/q3J1c2VkIGluIGEgc2Nlbm", files, skipped, status)
}

/// A scene's Bluetooth device.
fn bluetooth_device(name: &str, battery: Option<u8>) -> bluetooth::Device { bluetooth::Device { address: name.into(), name: name.into(), battery, link: bluetooth::Link::Steady } }

/// A scene's reason for counting nothing: the longest one.
const SCREEN_TIME_PROBLEM: &str = "This Wayland desktop doesn't tell Ripple which app is in front. It works on X11, and on GNOME with the Window Calls extension.";

/// AI Limits with every forecast, without the first `skip` agents.
fn limits_scene(s: &mut Island, skip: usize) {
    use limits::{Usage, Window};
    s.mode = Mode::Large;
    s.tab = Tab::Limits;
    let now = date::now_secs();
    // Half a minute more, so the times don't tick over between two renders.
    let w = |label: &str, used, length: i64, left: i64| { let resets = now + left * 3600 + 30; Window { label: label.into(), used, span: Some((resets - length * 3600, resets)), forecast: Default::default() } };
    let mut usage = vec![
        Usage { name: "Claude Code".into(), windows: Ok(vec![w("5 hours", 58.0, 5, 3), w("Week", 41.0, 168, 80)]) },
        Usage { name: "Codex · me@example.com".into(), windows: Ok(vec![w("5 hours", 8.0, 5, 5), w("Week", 100.0, 168, 30)]) },
        Usage { name: "OpenCode Go".into(), windows: Ok(vec![w("5 hours", 12.0, 5, 2), w("Week", 85.0, 168, 50), Window { span: None, ..w("Month", 0.0, 720, 0) }]) },
        Usage { name: "Grok Build".into(), windows: Err("Token expired: run its CLI once to refresh".into()) },
        Usage { name: "GitHub Copilot · octo".into(), windows: Ok(Vec::new()) },
    ];
    usage.drain(..skip);
    s.limits.answered(usage, now);
}

/// A scene: Screen Time with a few apps today and more yesterday.
fn screen_time_scene(s: &mut Island) {
    s.mode = Mode::Large;
    s.tab = Tab::ScreenTime;
    s.cfg.screen_time = true;
    s.finder.apps = Some([("Visual Studio Code", "/usr/bin/code"), ("Firefox", "firefox")].map(|(name, launch)| config::QuickApp { name: name.into(), launch: launch.into() }).into());
    let today = date::days_from_civil(s.today.0, s.today.1, s.today.2);
    for (program, minutes) in [("code", 164), ("Code", 12), ("firefox", 96), ("org.gnome.Nautilus", 17), ("An app with a remarkably long name", 9), ("", 3), ("mpv", 0)] { s.screen_time.log.put(today, program, minutes * 60 + 20) }
    for (program, minutes) in [("firefox", 1260), ("gimp", 75)] { s.screen_time.log.put(today - 1, program, minutes * 60) }
}

/// A scene's screenshot: a window on a desktop, in flat colours.
fn screenshot_thumb() -> rune::Pixels {
    let (w, h) = (96, 60);
    let pixels = (0..w * h).flat_map(|i| {
        let (x, y) = (i % w, i / w);
        let window = (14..82).contains(&x) && (10..54).contains(&y);
        if !window { [46, 84, 140, 255] } else if y < 17 { [60, 60, 66, 255] } else if (20..44).contains(&x) && (22..48).contains(&y) { [230, 120, 60, 255] } else { [236, 236, 240, 255] }
    }).collect();
    rune::Pixels::from_rgba(w, h, pixels)
}

/// A scene's VPN exit.
fn vpn_exit() -> vpn::Exit { vpn::Exit { ip: "185.65.135.1".into(), country: "Sweden".into(), code: "SE".into() } }

/// A scene: every Overview widget at `w`×`h` cells, with something in each to show.
fn sized_widgets(s: &mut Island, w: i32, h: i32) {
    s.mode = Mode::Large;
    s.tab = Tab::Overview;
    s.cfg.dashboard = config::Widget::OWN.into_iter().map(|x| config::Tile::new(x).sized(w, h)).collect();
    (s.cfg.location, s.weather.temp, s.percent) = ("Lisbon".into(), Some(21), Some(64));
    s.cfg.events = ["2026-01-01 09:30 Standup", "2026-01-01 13:00 Lunch with Sam", "2026-01-01 16:00 Review", "2026-01-01 18:00 Gym"].map(config::Item::new).into();
    s.cfg.tasks = ["Ship v0.5 due:2026-01-01T17:00", "Water the plants"].map(config::Item::new).into();
    (s.cfg.water_day, s.cfg.water_count) = (date::days_from_civil(s.today.0, s.today.1, s.today.2), 3);
    s.cfg.github_user = "octocat".into();
    let today = date::days_from_civil(s.today.0, s.today.1, s.today.2);
    s.contributions.github = Some(("octocat".into(), Ok((0..365).filter(|d| d % 3 == 0).map(|d| (today - d, (d % 4 + 1) as u8)).collect())));
    let mut tx = rune::Tx::default();
    s.set_track(Some(system::Track { name: "A Song With a Long Title".into(), artist: "Artist".into(), playing: true, progress: Some((89, 200)), ..Default::default() }), &mut tx);
}

/// Quick apps in groups, with shortcuts: one fine, one another app has too.
fn launcher_scene(cfg: &mut config::Config) {
    let app = |name: &str, group: &str, hotkey: &str| config::Launcher { app: config::QuickApp { name: name.into(), launch: name.into() }, group: group.into(), hotkey: hotkey.into() };
    cfg.quick_apps = vec![app("Notes", "", ""), app("Terminal", "", "ctrl+alt+t"), app("Mail", "Work", "ctrl+alt+m"), app("Calendar", "Work", "ctrl+alt+t"), app("Visual Studio Code", "Work", ""), app("Steam", "Play", ""), app("Spotify", "Play", "super+shift+s")];
}

fn settings_spec() -> AppSpec<Settings> {
    AppSpec {
        min_size: Some((600.0, 400.0)),
        fonts: FONTS,
        families: FAMILIES,
        scenes: &[
            ("hardware-refresh", |s| { s.page = Page::General; s.cfg.hardware_refresh = 0.5 }),
            ("tabs", |s| s.page = Page::Tabs),
            ("appearance", |s| s.page = Page::Appearance),
            ("appearance-no-bounce", |s| { s.page = Page::Appearance; s.cfg.bounce = false }),
            ("appearance-sun", |s| { s.page = Page::Appearance; s.cfg.auto_theme = true }),
            ("features", |s| s.page = Page::Features),
            ("features-fps-refused", |s| {
                s.page = Page::Features;
                s.cfg.fps_counter = true;
                s.fps_refused = Some(fps::WINDOWS_REFUSAL.into());
            }),
            ("features-quiet", |s| { s.page = Page::Features; s.cfg.quiet_hours = true; s.cfg.quiet_fullscreen = true }),
            ("features-hide-apps", |s| {
                let app = |name: &str, launch: &str| config::QuickApp { name: name.into(), launch: launch.into() };
                s.page = Page::Features;
                s.cfg.hide_apps = vec![app("Zoom", "zoom"), app("Final Cut Pro", "Final Cut Pro")];
                s.installed = vec![app("Google Chrome", "/usr/bin/google-chrome"), app("Chromium", "/usr/bin/chromium")];
                s.hide_app.edit.replace_text("chrom");
            }),
            ("profiles", |s| {
                for (name, at) in [("Work", Some(540)), ("Evening", Some(1110)), ("Presenting", None)] { s.cfg.add_profile(name, 0); s.cfg.set_profile_at(name, at, 0) }
                s.cfg.pick_profile("Work", 0);
            }),
            ("profiles-appearance", |s| { s.cfg.add_profile("Work", 0); s.page = Page::Appearance }),
            ("search", |s| s.query.replace_text("alert")),
            ("panel-stocks", |s| s.page = Page::Tab(Tab::Stocks)),
            ("panel-discord", |s| s.page = Page::Tab(Tab::Discord)),
            ("panel-obsidian", |s| { s.page = Page::Tab(Tab::Obsidian); s.cfg.obsidian_vault = "/home/me/Documents/Second Brain".into() }),
            ("panel-weather", |s| {
                s.page = Page::Tab(Tab::Weather);
                s.cfg.locations = ["Paris", "San Francisco, CA, USA", "Tokyo"].map(Into::into).into();
                s.cfg.location = "Tokyo".into();
            }),
            ("panel-apps", |s| {
                s.page = Page::Tab(Tab::Workflows);
                s.store.update(launcher_scene);
                s.refresh();
                s.reset_apps();
                s.hotkeys_refused(vec![("ctrl+alt+m".parse().unwrap(), rune::ShortcutError::Conflict)]);
            }),
            ("panel-ai", |s| s.page = Page::Tab(Tab::Assistant)),
            ("panel-translate", |s| s.page = Page::Tab(Tab::Translate)),
            ("panel-ai-key", |s| { s.page = Page::Tab(Tab::Assistant); s.cfg.set_api_key("gsk_example") }),
            ("panel-ai-gemini", |s| { s.page = Page::Tab(Tab::Assistant); s.cfg.ai_provider = "gemini".into(); s.ai_model.replace_text(s.cfg.provider().model) }),
            ("panel-pomodoro", |s| s.page = Page::Tab(Tab::Pomodoro)),
            ("panel-pomodoro-long-break", |s| { s.page = Page::Tab(Tab::Pomodoro); s.cfg.pomodoro_long_break = 15 }),
            ("panel-limits", |s| s.page = Page::Tab(Tab::Limits)),
            ("panel-shelf", |s| s.page = Page::Tab(Tab::Shelf)),
            ("panel-shelf-folders", |s| {
                s.page = Page::Tab(Tab::Shelf);
                s.cfg.shelf_folders = ["/home/me/Downloads", "/run/media/me/Camera/DCIM/100CANON"].map(Into::into).into();
                s.away = vec!["/run/media/me/Camera/DCIM/100CANON".into()];
            }),
            ("panel-google-tasks", |s| s.google_scene(sync::google::Service::Tasks)),
            ("panel-google-drive", |s| s.google_scene(sync::google::Service::Drive)),
            ("panel-tasks", |s| s.page = Page::Tab(Tab::Tasks)),
            ("privacy", |s| { s.page = Page::Features; s.cfg.presenting = true }),
            ("privacy-weather", |s| { s.page = Page::Tab(Tab::Weather); s.cfg.locations = vec!["Tokyo".into()]; s.cfg.presenting = true }),
            ("privacy-calendar", |s| { s.page = Page::Tab(Tab::Calendar); s.cfg.presenting = true }),
            ("privacy-shelf", |s| { s.page = Page::Tab(Tab::Shelf); s.cfg.shelf_folders = vec!["/home/me/Downloads".into()]; s.cfg.presenting = true }),
            ("panel-music-refused", |s| { s.page = Page::Tab(Tab::Overview); s.audio_access = Some(system::AudioAccess::Denied) }),
        ],
        ..AppSpec::new("Ripple Settings", (720.0, 720.0), || unreachable!("state comes from WindowSpec::state"), settings::view)
    }
}

/// The hidden Settings window, on whichever app hosts the Island. `deferred` creates it on its
/// first open instead of at launch: Wayland has no hidden toplevel, so a window created hidden
/// still comes on screen, empty. Other platforms keep the hidden window. Either way it stays
/// hidden until opened: Rune shows a window created after launch whatever `visible` says.
fn settings_window<S: 'static>(app: &mut App<S>, state: Settings, deferred: bool) -> (AppHandle<Settings>, WindowHandle) {
    let spec = WindowSpec::new("settings", settings_spec()).state(state);
    let spec = if deferred { spec.map_app(App::windowless) } else { spec };
    let (settings, window) = app.window(spec.options(WindowOptions::default().visible(false).min_size((600.0, 400.0))));
    // Headless, a scene's own apps stay.
    if !rune::is_headless() {
        let handle = settings.clone();
        let me = handle.clone();
        handle.update(move |s, _| s.me = Some(me));
        std::thread::spawn(move || { let apps = system::discover_apps(); handle.update(move |s, _| s.installed = apps) });
    }
    (settings, window)
}

/// Whether Wayland offers layer-shell and background clipboard events, respectively.
#[cfg(target_os = "linux")]
fn wayland_support() -> (bool, bool) {
    use wayland_client::{Connection, Dispatch, QueueHandle, globals::{GlobalListContents, registry_queue_init}, protocol::wl_registry::WlRegistry};
    struct Probe;
    impl Dispatch<WlRegistry, GlobalListContents> for Probe {
        fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as wayland_client::Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    let Ok(conn) = Connection::connect_to_env() else { return (false, false) };
    let Ok((globals, _)) = registry_queue_init::<Probe>(&conn) else { return (false, false) };
    globals.contents().with_list(|list| {
        let has = |name: &str| list.iter().any(|g| g.interface == name);
        (has("zwlr_layer_shell_v1"), has("ext_data_control_manager_v1") || has("zwlr_data_control_manager_v1"))
    })
}

/// Wayland lets no ordinary window place or raise itself, so there the Island is a layer-shell
/// overlay on a windowless app. Without layer-shell (GNOME) it stays an XWayland window: Rune's
/// XWayland fallback refuses overlays that take keys.
#[cfg(target_os = "linux")]
fn overlay_island(screens: Vec<Screen>, store: Store, data_control: bool) -> Vec<rune::AnyWindowSpec> {
    use rune::{Align, KeyPolicy, OverlayInput, OverlayOptions, OverlaySpec};
    use std::sync::{Arc, atomic::AtomicBool};
    let spec = AppSpec { fonts: FONTS, families: FAMILIES, ..AppSpec::new("Ripple", (1.0, 1.0), || (), |_, _| rune::el()) };
    let mut host = App::new(spec).windowless();
    let presenting = store.get().presenting;
    let mut state = Island::new(store.clone(), screens.clone());
    state.clipboard.focused_only = !data_control;
    let screen = state.screen();
    let [_, _, width, height] = state.placement.frame();
    let (placement, zone, span) = state.layer();
    let options = OverlayOptions {
        placement: Some(placement),
        display: screen.target,
        // Only the Island, its dock and an open select's menu (`.hit()`) take the pointer.
        input: OverlayInput::Regions,
        keys: KeyPolicy::OnDemand,
        xwayland_input: true,
        ..Default::default()
    };
    let spec = OverlaySpec::new("ripple", (width, height), island::view).align(Align::Start).interactive(true);
    let overlay = host.overlay(
        spec.options(options).exclusive_zone(zone).span_edge(span).setup(Island::start).poll(Island::poll).on_key(Island::key).on_focus(Island::window_focus).on_availability(Island::availability),
        state,
    );
    let me = Host::Overlay(overlay.clone(), host.handle(), Arc::new(AtomicBool::new(false)));
    let (settings_app, settings) = settings_window(&mut host, Settings::new(store, Some(me.clone()), &screens), true);
    let island = me.clone();
    overlay.update(move |s, _| { s.me = Some(island); s.settings = Some(settings); s.settings_app = Some(settings_app); s.begin() });
    let watched = overlay.clone();
    let host = host.on_displays(move |_, displays| {
        let screens = Screen::all(displays);
        watched.update(move |s, _| s.displays_changed(screens));
    });
    me.show();
    start_tray(me, presenting);
    vec![WindowSpec::from_app("host", host).into()]
}

/// Writes stdout and stderr to the terminal that ran Ripple, unless they are already redirected.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // STD_OUTPUT_HANDLE and STD_ERROR_HANDLE; unset reads as NULL or INVALID_HANDLE_VALUE.
    // SAFETY: plain Win32 calls; attaching fails harmlessly when there is no parent console or one is attached.
    unsafe {
        if [-11i32, -12].into_iter().any(|h| matches!(GetStdHandle(h as u32), 0 | -1)) { AttachConsole(ATTACH_PARENT_PROCESS); }
    }
}

/// Reverse-DNS: GNOME's shortcuts portal refuses other app ids.
const APP_ID: &str = "io.github.theoneand33.Ripple";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--test-plugin") {
        // Only here: an attached GUI process dies with its terminal, and this path exits at once.
        #[cfg(windows)]
        attach_console();
        std::process::exit(plugins::test_cli(&args[1..]))
    }
    if args.first().is_some_and(|a| a == "notify") {
        #[cfg(windows)]
        attach_console();
        std::process::exit(notify::cli(&args[1..]))
    }
    if args.first().is_some_and(|a| a == "build") {
        #[cfg(windows)]
        attach_console();
        std::process::exit(builds::cli(&args[1..]))
    }
    // No console: the agent reads the hook's answer from the stdout it piped.
    if args.first().is_some_and(|a| a == "hook") { std::process::exit(agents::cli(&args[1..])) }
    #[cfg(target_os = "linux")]
    let (wayland, data_control) = {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        // Headless tools (scenes, snapshots) still drive the Island as a window.
        let (overlay, data_control) = if wayland && !rune::is_headless() { wayland_support() } else { (false, false) };
        // SAFETY: single-threaded here, before the event loop or any thread starts.
        unsafe { system::note_wayland(!overlay && std::env::var_os("DISPLAY").is_some()) };
        if wayland && !rune::is_headless() { system::install_desktop_entry(APP_ID) }
        (overlay, data_control)
    };
    rune::set_app_id(APP_ID);

    rune::run_windows_with(RunOptions { accessory: true }, move |displays| {
        let screens = Screen::all(displays);
        let store = Store::open();
        #[cfg(target_os = "linux")]
        if wayland { return overlay_island(screens, store, data_control) }
        // The Island only takes focus when clicked, never on launch (macOS and Windows).
        // Saves a note typed since the last per-second save: macOS Quit and logout, Windows logoff and shutdown.
        let mut app = App::new(island_spec()).keep_running().open_inactive().on_focus(Island::window_focus).on_quit(|s, _| s.quitting());
        let island = Host::Window(app.handle());

        let settings_state = Settings::new(store.clone(), Some(island.clone()), &screens);
        let (settings_app, settings_window) = settings_window(&mut app, settings_state, false);

        let mut state = Island::new(store, screens);
        let presenting = state.cfg.presenting;
        #[cfg(target_os = "linux")]
        { state.clipboard.focused_only = system::wayland_session() }
        state.me = Some(island.clone());
        state.settings = Some(settings_window);
        state.settings_app = Some(settings_app);
        let screen = state.screen();
        let position = (!state.screens.is_empty()).then(|| {
            let [x, y, ..] = state.placement.frame();
            (screen.position.0 + (x * screen.scale).round() as i32, screen.position.1 + (y * screen.scale).round() as i32)
        });

        let handle = island.clone();
        let app = app.init(move || state).on_window(move |window| {
            platform::adopt(window);
            let window = window.clone();
            handle.update(move |s, _| { s.set_window(window); s.place_window() });
        });
        if !rune::is_headless() { start_tray(island.clone(), presenting) }

        let mut options = WindowOptions::default().transparent(true).borderless(true).always_on_top(true)
            .resizable(false).min_size((0.0, 0.0));
        options.position = position;
        // CanJoinAllSpaces | Stationary | IgnoresCycle | FullScreenAuxiliary, at the pop-up menu level.
        let options = options.macos(|m| m.shadow(false).level(101).collection_behavior(1 | 16 | 64 | 256));
        vec![rune::AnyWindowSpec::from(WindowSpec::from_app("island", app).options(options))]
    });
}

/// A Zoom call 12:34 long, the microphone muted or not (None: no mute Ripple can set).
fn meeting_scene(s: &mut Island, muted: Option<bool>) {
    s.cfg.call_controls = true;
    s.cfg.hidden_tabs.retain(|t| *t != Tab::Call);
    s.calls_set(Some(calls::App::Zoom), muted.map(|m| ("demo".into(), Some(m))), std::time::Instant::now() - std::time::Duration::from_secs(754));
}

/// A Discord call for the scenes: four in General, one speaking, one muted and deafened.
fn discord_scene(s: &mut Island) {
    (s.cfg.discord_id, s.cfg.discord_secret) = ("1".into(), "s".into());
    let m = |id: &str, name: &str, speaking, off| discord::Member { id: id.into(), name: name.into(), avatar: None, speaking, muted: off, deafened: off };
    let members = vec![m("1", "Ada", true, false), m("2", "Bob", false, true), m("3", "Carol with a very long display name", false, false), m("4", "Dee", false, false)];
    s.discord_set(Ok(discord::Voice { channel: Some(discord::Channel { id: "c".into(), name: "General".into(), members }), mute: true, deaf: false }));
}

/// Three apps, one muted, and three outputs for the scenes.
fn sample_audio() -> audio::Audio {
    let app = |name: &str, volume, muted| audio::App { id: name.into(), name: name.into(), volume, muted, playing: true };
    let output = |name: &str, current| audio::Output { id: name.into(), name: name.into(), current };
    audio::Audio {
        apps: vec![app("Discord", 100, false), app("Firefox", 35, true), app("Some Game With A Very Long Window Name: Definitive Edition", 72, false)],
        outputs: vec![output("Built-in Audio Analogue Stereo", true), output("WH-1000XM5", false), output("Family 17h/19h HD Audio Controller Digital Stereo (HDMI 2)", false)],
    }
}
