//! Notification mirroring: other apps' desktop notifications shown as Island alerts, the
//! verification code in one (or in any alert's text) picked out for the alert's Copy button,
//! and the buttons a notification offers, pressed on the app's behalf.
//! Linux reads them off the session bus as a D-Bus monitor; Windows and macOS give unpackaged
//! apps no way to read other apps' notifications, so there `watch` returns at once.
//!
//! A monitor only listens. Apps can require signals to come from the real notification
//! server, so use only the server's own methods or actions exported by the app:
//! - GNotification (`org.gtk.Notifications`, which GNOME Shell serves): the shell itself
//!   activates the app's own exported action (`org.freedesktop.Application.ActivateAction` at the
//!   app's object path). Address the original sender, never a name supplied in the payload.
//! - mako and Plasma expose InvokeAction by notification id. Only the server sends ActionInvoked.
//! - The notification portal can explicitly request text via im.reply-with-text on an
//!   exported action. The portal names the app id, which an unsandboxed caller can choose, so
//!   reply only when the app that called the portal owns that id. Never synthesize
//!   NotificationReplied or take ownership of the desktop's notification service.

use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
#[cfg(target_os = "linux")]
use std::sync::Weak;

/// A notification another app sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub app: String,
    pub summary: String,
    pub body: String,
    /// It replaces one the app sent before (`replaces_id`): a progress or track update.
    pub update: bool,
    /// Its buttons, where pressing one here can reach the app.
    pub actions: Option<Actions>,
}

/// A notification's buttons, and the way a press goes back to its app.
#[derive(Clone, Debug, PartialEq)]
pub struct Actions {
    route: Route,
    current: Current,
    pub buttons: Vec<Button>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    pub reply: bool,
    /// The action's name: a `Notify` action key, or a GNotification action without its `app.`.
    action: String,
    target: Option<Target>,
}

#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Route {
    App { sender: String, app: String },
    Server { sender: String, daemon: Daemon, id: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Daemon { Mako, Plasma }

// A queued alert can outlive the notification or be replaced under the same id.
#[derive(Clone, Debug)]
struct Current(Arc<AtomicBool>);

impl PartialEq for Current {
    fn eq(&self, other: &Self) -> bool { Arc::ptr_eq(&self.0, &other.0) }
}

#[cfg(target_os = "linux")]
type Target = Arc<zbus::zvariant::OwnedValue>;
#[cfg(not(target_os = "linux"))]
type Target = ();

/// Why a press didn't reach the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsent {
    /// The notification was dismissed or expired meanwhile.
    Gone,
    /// The bus, the app, or the server didn't answer.
    Unreachable,
}

impl Actions {
    /// The buttons of a GNotification from the app with this id, each `(label, "app.name")`.
    pub fn for_app(app_id: &str, buttons: &[(&str, &str)]) -> Option<Actions> {
        let buttons = buttons.iter().filter_map(|(label, action)| Button::app(label, action, None)).collect();
        Actions::new(Route::App { sender: app_id.into(), app: app_id.into() }, buttons)
    }

    pub fn current(&self) -> bool { self.current.0.load(Ordering::Acquire) }

    #[cfg(test)]
    pub fn close(&self) { self.current.0.store(false, Ordering::Release) }

    pub fn reply_example() -> Actions {
        let mut a = Self::for_app("org.example.Chat", &[("Send", "app.reply"), ("Mark read", "app.read")]).unwrap();
        a.buttons[0].reply = true;
        a
    }

    fn new(route: Route, buttons: Vec<Button>) -> Option<Actions> { (!buttons.is_empty()).then_some(Actions { route, buttons, current: Current(Arc::new(AtomicBool::new(true))) }) }
}

impl Button {
    /// Only an `app.` action, as GNOME Shell does: it is the one the app exports on the bus.
    fn app(label: &str, action: &str, target: Option<Target>) -> Option<Button> {
        let name = action.strip_prefix("app.")?;
        (!label.trim().is_empty() && !name.is_empty()).then(|| Button { reply: false, label: label.trim().into(), action: name.into(), target })
    }
}

impl Notice {
    /// The alert's text: the summary, else the app's name.
    pub fn title(&self) -> String {
        let summary = self.summary.trim();
        if summary.is_empty() { self.app.trim().to_string() } else { summary.to_string() }
    }

    /// The verification code it carries, from its summary and body.
    pub fn code(&self) -> Option<String> { code(&format!("{} {}", self.summary, strip_markup(&self.body))) }
}

/// Words that mark a text as carrying a code; a number alone ("Order 12345 shipped") is not one.
/// Whole words, so "codebase", "pinned" and "Kodi" are none.
const MARKS: [&str; 11] = ["code", "codes", "otp", "passcode", "pin", "2fa", "mfa", "login", "kod", "código", "codigo"];
/// Word starts: "verification", "authenticator", "one-time".
const MARK_STEMS: [&str; 3] = ["verif", "authenticat", "one-time"];
/// Scripts without spaces between words: matched anywhere.
const MARKS_UNSPACED: [&str; 4] = ["验证码", "驗證碼", "認証", "인증"];

/// The verification code in `text`: the first run of 4 to 8 digits ("482913", "482-913",
/// "482 913"), or of 4 to 8 capital letters and digits with both ("K7Q2P9"), in a text that
/// says it holds a code.
pub fn code(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let trim = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_string();
    // "#1234" is an issue or order number, never a code.
    let words: Vec<String> = text.split_whitespace().filter(|w| !w.starts_with('#')).map(trim).filter(|w| !w.is_empty()).collect();
    let marked = MARKS_UNSPACED.iter().any(|m| lower.contains(m))
        || lower.split_whitespace().map(trim).any(|w| MARKS.contains(&w.as_str()) || MARK_STEMS.iter().any(|m| w.starts_with(m)));
    if !marked { return None }
    let digits = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    for (i, w) in words.iter().enumerate() {
        // "482 913": a code in two halves of three.
        if w.len() == 3 && digits(w) && let Some(next) = words.get(i + 1).filter(|n| n.len() == 3 && digits(n.as_str())) {
            return Some(format!("{w}{next}"));
        }
        let parts: Vec<&str> = w.split('-').collect();
        if parts.len() > 1 && parts.iter().all(|p| digits(p)) {
            // "482-913" is one code in two halves; a date ("2026-12-05") or phone number
            // ("555-123-4567") has more parts and is none of them.
            let joined = parts.concat();
            if parts.len() == 2 && (4..=8).contains(&joined.len()) { return Some(joined) }
            continue;
        }
        // "G-482913": the code after a prefix.
        for p in parts {
            if !(4..=8).contains(&p.len()) { continue }
            let all_digits = digits(p);
            let mixed = p.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()) && p.bytes().any(|b| b.is_ascii_digit()) && p.bytes().any(|b| b.is_ascii_uppercase());
            if all_digits || mixed { return Some(p.to_string()) }
        }
    }
    None
}

/// A notification body without its markup (the spec allows <b>, <i>, <u>, <a> and <img>).
fn strip_markup(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => { in_tag = false; out.push(' ') }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
}

/// Reports each notification another app sends while `enabled` says so. Blocks for good.
#[cfg(target_os = "linux")]
pub fn watch(enabled: impl Fn() -> bool, on: impl Fn(Notice)) {
    use std::time::Duration;
    loop {
        // Monitoring starts only once mirroring is on; no session bus (CI, a bare TTY) tries again later.
        if enabled() && let Ok(conn) = zbus::blocking::Connection::session() {
            let mut stream = Stream::new(server(&conn));
            if let Ok(conn) = monitor(conn, stream.server.as_ref()) {
                for msg in zbus::blocking::MessageIterator::from(conn) {
                    let Ok(msg) = msg else { break };
                    // Turned off, the monitor stops at the next notification.
                    if !enabled() { break }
                    if msg.header().member().is_some_and(|m| m.as_str() == "NameOwnerChanged") { break }
                    if let Some(n) = stream.read(&msg) { on(n) }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[cfg(target_os = "linux")]
const SERVER: &str = "org.freedesktop.Notifications";
#[cfg(target_os = "linux")]
const GTK: &str = "org.gtk.Notifications";

#[cfg(target_os = "linux")]
const PORTAL: &str = "org.freedesktop.impl.portal.Notification";

/// The portal apps call; its sender is the app itself, where the backend's call comes from the portal.
#[cfg(target_os = "linux")]
const FRONTEND: &str = "org.freedesktop.portal.Notification";

#[cfg(target_os = "linux")]
const PATH: &str = "/org/freedesktop/Notifications";

#[cfg(target_os = "linux")]
fn server(conn: &zbus::blocking::Connection) -> Option<(String, Daemon)> {
    // Don't start a daemon just because the user enabled mirroring.
    let sender = name_owner(conn, SERVER)?;
    let reply = conn.call_method(Some(sender.as_str()), PATH, Some(SERVER), "GetServerInformation", &()).ok()?;
    let (name, _, _, _) = reply.body().deserialize::<(String, String, String, String)>().ok()?;
    let daemon = match name.as_str() {
        "mako" => Daemon::Mako,
        "Plasma" => {
            // Older Plasma versions have no watcher action method.
            let xml = conn.call_method(Some(sender.as_str()), PATH, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &()).ok()?;
            if !xml.body().deserialize::<String>().ok()?.contains("InvokeAction") { return None }
            Daemon::Plasma
        }
        _ => return None,
    };
    Some((sender, daemon))
}

#[cfg(target_os = "linux")]
fn name_owner(conn: &zbus::blocking::Connection, name: &str) -> Option<String> {
    let reply = conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"), "GetNameOwner", &(name,)).ok()?;
    reply.body().deserialize::<String>().ok()
}

#[cfg(target_os = "linux")]
fn monitor(conn: zbus::blocking::Connection, server: Option<&(String, Daemon)>) -> zbus::Result<zbus::blocking::Connection> {
    let mut rules = vec![
        "type='method_call',interface='org.freedesktop.Notifications',member='Notify'",
        "type='method_call',interface='org.gtk.Notifications',member='AddNotification'",
        "type='method_call',interface='org.freedesktop.portal.Notification',member='AddNotification'",
        "type='method_call',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.impl.portal.Notification',member='AddNotification'",
        "type='method_call',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.impl.portal.Notification',member='RemoveNotification'",
        "type='method_call',interface='org.gtk.Notifications',member='RemoveNotification'",
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.Notifications'",
    ];
    let (returns, errors, closed);
    if let Some((sender, _)) = server {
        returns = format!("type='method_return',sender='{sender}'");
        errors = format!("type='error',sender='{sender}'");
        closed = format!("type='signal',sender='{sender}',interface='{SERVER}',member='NotificationClosed'");
        rules.extend([returns.as_str(), errors.as_str(), closed.as_str()]);
    }
    conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus.Monitoring"), "BecomeMonitor", &(&rules[..], 0u32))?;
    Ok(conn)
}

#[cfg(target_os = "linux")]
#[derive(PartialEq, Eq, Hash)]
enum Key { Portal(String, String), Gtk(String, String), Server(u32) }

#[cfg(target_os = "linux")]
struct Stream {
    server: Option<(String, Daemon)>,
    // A serial is unique only within the sending connection.
    pending: std::collections::HashMap<(String, u32), (Notice, Vec<Button>)>,
    live: std::collections::HashMap<Key, Weak<AtomicBool>>,
    /// Portal notifications shown with a reply box: the backend forwards each to the server
    /// as well, and that copy must not show a second alert.
    forwarded: Vec<(std::time::Instant, String, String)>,
    /// Apps' calls to the portal, oldest first: who sent each notification id. The portal
    /// names the app id itself, which an unsandboxed caller can choose.
    callers: Vec<(std::time::Instant, String, String)>,
}

#[cfg(target_os = "linux")]
impl Drop for Stream {
    fn drop(&mut self) {
        for live in self.live.values().filter_map(Weak::upgrade) { live.store(false, Ordering::Release) }
    }
}

#[cfg(target_os = "linux")]
impl Stream {
    fn new(server: Option<(String, Daemon)>) -> Self {
        Self { server, pending: Default::default(), live: Default::default(), forwarded: Vec::new(), callers: Vec::new() }
    }

    fn retire(&mut self, key: &Key) {
        if let Some(old) = self.live.remove(key).and_then(|w| w.upgrade()) { old.store(false, Ordering::Release) }
    }

    fn replace(&mut self, key: Key, actions: Option<&Actions>) {
        self.retire(&key);
        self.live.retain(|_, w| w.strong_count() > 0);
        if let Some(a) = actions { self.live.insert(key, Arc::downgrade(&a.current.0)); }
    }

    /// Whether this text is the forwarded copy of a portal notification already shown.
    fn forwarded(&mut self, summary: &str, body: &str) -> bool {
        self.forwarded.retain(|(t, ..)| t.elapsed() < std::time::Duration::from_secs(5));
        let Some(i) = self.forwarded.iter().position(|(_, s, b)| s == summary && b == body) else { return false };
        self.forwarded.remove(i);
        true
    }

    fn read(&mut self, msg: &zbus::Message) -> Option<Notice> {
        self.read_with(msg, |app| {
            // The monitor cannot send. Pin the portal's app id to its current unique
            // owner so a restarted app cannot receive an old conversation's draft.
            let conn = zbus::blocking::Connection::session().ok()?;
            name_owner(&conn, app)
        })
    }

    fn read_with(&mut self, msg: &zbus::Message, owner: impl Fn(&str) -> Option<String>) -> Option<Notice> {
        use std::collections::HashMap;
        use zbus::zvariant::OwnedValue;
        type Notify = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);
        let header = msg.header();
        let sender = header.sender()?.to_string();
        if let Some((owner, daemon)) = &self.server && *owner == sender {
            if let Some(serial) = header.reply_serial() {
                let (mut n, buttons) = self.pending.remove(&(header.destination()?.to_string(), serial.get()))?;
                if header.message_type() == zbus::message::Type::MethodReturn && let Ok(id @ 1..) = msg.body().deserialize::<u32>() {
                    n.actions = Actions::new(Route::Server { sender, daemon: *daemon, id }, buttons);
                    self.replace(Key::Server(id), n.actions.as_ref());
                }
                return Some(n)
            }
            if header.member()?.as_str() == "NotificationClosed" {
                let (id, _) = msg.body().deserialize::<(u32, u32)>().ok()?;
                self.replace(Key::Server(id), None);
                return None
            }
        }
        match (header.interface()?.as_str(), header.member()?.as_str()) {
            (FRONTEND, "AddNotification") => {
                let (id, _) = msg.body().deserialize::<(String, HashMap<String, OwnedValue>)>().ok()?;
                self.callers.retain(|(t, ..)| t.elapsed() < std::time::Duration::from_secs(5));
                if self.callers.len() >= 64 { self.callers.remove(0); }
                self.callers.push((std::time::Instant::now(), sender, id));
                None
            }
            (SERVER, "Notify") => {
                let (app, replaces, _, summary, body, actions, ..) = msg.body().deserialize::<Notify>().ok()?;
                if self.forwarded(&summary, &body) { return None }
                let n = Notice { app, summary, body, update: replaces != 0, actions: None };
                let Some((owner, _)) = &self.server else { return Some(n) };
                let dest = header.destination()?.as_str();
                if dest != SERVER && dest != owner { return Some(n) }
                if replaces != 0 { self.replace(Key::Server(replaces), None) }
                let buttons: Vec<_> = actions.chunks_exact(2)
                    .filter(|kv| !["", "default", "inline-reply"].contains(&kv[0].as_str()) && !kv[1].trim().is_empty())
                    .map(|kv| Button { reply: false, label: kv[1].trim().into(), action: kv[0].clone(), target: None }).collect();
                // Don't wait for a return the caller opted out of, or grow without bound on lost returns.
                if buttons.is_empty() || header.primary().flags().contains(zbus::message::Flags::NoReplyExpected) { return Some(n) }
                if self.pending.len() >= 64 { self.pending.clear() }
                self.pending.insert((sender, header.primary().serial_num().get()), (n, buttons));
                None
            }
            (PORTAL, "RemoveNotification") => {
                let (app, id) = msg.body().deserialize::<(String, String)>().ok()?;
                self.replace(Key::Portal(app, id), None);
                None
            }
            (GTK, "RemoveNotification") => {
                let (_, id) = msg.body().deserialize::<(String, String)>().ok()?;
                self.replace(Key::Gtk(sender, id), None);
                None
            }
            (interface @ (GTK | PORTAL), "AddNotification") => {
                let (app, id, fields) = msg.body().deserialize::<(String, String, HashMap<String, OwnedValue>)>().ok()?;
                let text = |k: &str| fields.get(k).and_then(|v| v.downcast_ref::<&str>().ok()).unwrap_or_default().to_string();
                let portal = interface == PORTAL;
                if !portal && self.forwarded(&text("title"), &text("body")) { return None }
                let key = if portal { Key::Portal(app.clone(), id.clone()) } else { Key::Gtk(sender.clone(), id.clone()) };
                self.retire(&key);
                let message = portal && text("category") == "im.received";
                let mut buttons: Vec<_> = match fields.get("buttons").map(|v| plain(v)) {
                    Some(zbus::zvariant::Value::Array(list)) => list.iter().filter_map(|v| gtk_button(v, message)).collect(),
                    _ => Vec::new(),
                };
                // Plasma handles these natively. Other backends can forward them
                // through Notify or GTK, where we already pick up ordinary buttons.
                let native = header.destination().is_some_and(|d| d.as_str() == "org.freedesktop.impl.portal.desktop.plasmanotify");
                let sender = if portal {
                    // The portal forwards calls in order, so this is the oldest call with this id.
                    // Take it on every forward, so no app's call is left behind for another's to match.
                    let caller = self.callers.iter().position(|(_, _, i)| *i == id).map(|i| self.callers.remove(i).1);
                    if !native && !buttons.iter().any(|b| b.reply) { return None }
                    buttons.sort_by_key(|b| !b.reply);
                    // A single input must have exactly one recipient.
                    if buttons.get(1).is_some_and(|b| b.reply) { return None }
                    // Reply only where the app id's owner is the app that called the portal.
                    let owner = if buttons.is_empty() { None } else { owner(&app) };
                    owner.filter(|o| caller.as_ref() == Some(o))
                } else { Some(sender) };
                let actions = sender.and_then(|sender| Actions::new(Route::App { sender, app: app.clone() }, buttons));
                self.replace(key, actions.as_ref());
                if portal && !native { self.forwarded.push((std::time::Instant::now(), text("title"), text("body"))) }
                Some(Notice { summary: text("title"), body: text("body"), update: false, actions, app })
            }
            _ => None,
        }
    }
}

/// A value without the variants around it, as `a{sv}` entries come.
#[cfg(target_os = "linux")]
fn plain<'a>(v: &'a zbus::zvariant::Value<'a>) -> &'a zbus::zvariant::Value<'a> {
    match v { zbus::zvariant::Value::Value(inner) => plain(inner), v => v }
}

/// A GNotification button: `label`, `action`, and an optional `target`.
#[cfg(target_os = "linux")]
fn gtk_button(button: &zbus::zvariant::Value, message: bool) -> Option<Button> {
    use zbus::zvariant::Value;
    let Value::Dict(fields) = plain(button) else { return None };
    let field = |k: &str| fields.iter().find(|(key, _)| matches!(plain(key), Value::Str(s) if s.as_str() == k)).map(|(_, v)| plain(v));
    let text = |k: &str| match field(k) { Some(Value::Str(s)) => Some(s.as_str().to_string()), _ => None };
    let target = match field("target") {
        None => None,
        Some(v) if !v.value_signature().to_string().contains('h') => Some(Arc::new(v.try_to_owned().ok()?)),
        Some(_) => return None, // A file descriptor belongs to the original message.
    };
    let reply = text("purpose").as_deref() == Some("im.reply-with-text");
    if reply && !message { return None }
    let label = if reply { "Send".into() } else { text("label")? };
    let mut button = Button::app(&label, &text("action")?, target)?;
    button.reply = reply;
    Some(button)
}

/// Presses button `i` of `actions` for the user, over the session bus. Blocks.
#[cfg(target_os = "linux")]
pub fn act(actions: &Actions, i: usize, response: Option<&str>) -> Result<(), Unsent> {
    let conn = zbus::blocking::Connection::session().map_err(|_| Unsent::Unreachable)?;
    act_over(&conn, actions, i, response)
}

#[cfg(not(target_os = "linux"))]
pub fn act(_actions: &Actions, _i: usize, _response: Option<&str>) -> Result<(), Unsent> { Err(Unsent::Unreachable) }

/// `act` over `conn`, the way the app's notification server would press it.
#[cfg(target_os = "linux")]
pub fn act_over(conn: &zbus::blocking::Connection, actions: &Actions, i: usize, response: Option<&str>) -> Result<(), Unsent> {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    let button = actions.buttons.get(i).ok_or(Unsent::Gone)?;
    if !actions.current() || button.reply != response.is_some() || response.is_some_and(|s| s.trim().is_empty()) { return Err(Unsent::Gone) }
    match &actions.route {
        Route::App { sender, app } => {
            let path = format!("/{}", app.replace('.', "/").replace('-', "_"));
            let response = response.map(Value::from);
            let target: Vec<&Value> = button.target.iter().map(|t| &***t).chain(response.as_ref()).collect();
            let platform: HashMap<&str, Value> = HashMap::new();
            conn.call_method(Some(sender.as_str()), path.as_str(), Some("org.freedesktop.Application"), "ActivateAction", &(button.action.as_str(), target, platform))
                .map(|_| ()).map_err(|_| Unsent::Unreachable)
        }
        Route::Server { sender, daemon, id } => {
            let (path, interface) = match daemon {
                Daemon::Mako => ("/fr/emersion/Mako", "fr.emersion.Mako"),
                Daemon::Plasma => (PATH, "org.kde.NotificationManager"),
            };
            conn.call_method(Some(sender.as_str()), path, Some(interface), "InvokeAction", &(*id, button.action.as_str()))
                .map(|_| ()).map_err(|_| Unsent::Unreachable)
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn watch(_enabled: impl Fn() -> bool, _on: impl Fn(Notice)) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_found_only_in_a_text_that_says_it_holds_one() {
        assert_eq!(code("Your verification code is 482913"), Some("482913".into()));
        assert_eq!(code("G-482913 is your Google verification code."), Some("482913".into()));
        assert_eq!(code("Use code 482 913 within 10 minutes"), Some("482913".into()));
        assert_eq!(code("Your login code: 4829-13"), Some("482913".into()));
        assert_eq!(code("Sign-in code K7Q2P9. Don't share it."), Some("K7Q2P9".into()));
        assert_eq!(code("您的验证码是 739201"), Some("739201".into()));
        assert_eq!(code("Order 12345 has shipped"), None, "no word says it is a code");
        assert_eq!(code("Shopping list: 1234 apples"), None, "\"pin\" only at a word's start");
        assert_eq!(code("Security alert: call 555-123-4567 at 12:30"), None, "a phone number and a time are no code");
        assert_eq!(code("Your code is ready"), None);
        assert_eq!(code("PR #1234 needs a code review"), None, "a #number is no code");
        assert_eq!(code("Pinned message from 5551234"), None, "whole words only: \"pinned\" is not \"pin\"");
        assert_eq!(code("Security update installed 2026"), None);
        assert_eq!(code("Your PIN: 7391"), Some("7391".into()));
        assert_eq!(code("New login on 2026-12-05 from Chrome"), None, "a date is no code");
        assert_eq!(code("Payment verified 12-05-2026"), None);
        assert_eq!(code("On 2026-12-05 use login code 482913"), Some("482913".into()), "the code, not the date before it");
    }

    #[test]
    fn a_notice_reads_its_summary_and_body_without_markup() {
        let n = Notice { app: "Messages".into(), summary: "".into(), body: "Your code is <b>482913</b>".into(), update: false, actions: None };
        assert_eq!((n.title(), n.code()), ("Messages".into(), Some("482913".into())));
        let n = Notice { app: "Mail".into(), summary: "Bank".into(), body: "Statement ready".into(), update: false, actions: None };
        assert_eq!((n.title(), n.code()), ("Bank".into(), None));
    }

    #[cfg(target_os = "linux")]
    mod bus {
        use super::super::*;
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};
        use zbus::zvariant::{OwnedValue, Value};

        fn notify(actions: &[&str]) -> zbus::Message {
            let hints: HashMap<&str, Value> = HashMap::new();
            zbus::Message::method_call("/org/freedesktop/Notifications", "Notify").unwrap().interface(SERVER).unwrap().destination(SERVER).unwrap().sender(":1.2").unwrap()
                .build(&("Chat", 0u32, "", "Ana", "Lunch?", actions.to_vec(), hints, -1i32)).unwrap()
        }

        fn add_notification(buttons: Vec<HashMap<&'static str, Value<'static>>>) -> zbus::Message {
            let mut fields: HashMap<&str, Value> = HashMap::new();
            fields.insert("title", Value::from("Ana"));
            fields.insert("body", Value::from("Lunch?"));
            fields.insert("buttons", Value::from(buttons));
            zbus::Message::method_call("/org/gtk/Notifications", "AddNotification").unwrap().interface(GTK).unwrap().sender(":1.2").unwrap()
                .build(&("org.example.Chat", "msg-7", fields)).unwrap()
        }

        fn button(label: &'static str, action: &'static str, target: Option<Value<'static>>) -> HashMap<&'static str, Value<'static>> {
            let mut b = HashMap::from([("label", Value::from(label)), ("action", Value::from(action))]);
            if let Some(t) = target { b.insert("target", t); }
            b
        }

        /// A client connection whose peer serves `iface` at `path`, the way the app or mako would.
        fn peer<I: zbus::object_server::Interface>(path: &'static str, iface: I) -> (zbus::blocking::Connection, zbus::blocking::Connection) {
            let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
            let guid = zbus::Guid::generate();
            let server = std::thread::spawn(move || zbus::blocking::connection::Builder::async_io_unix_stream(a).server(guid).unwrap().p2p()
                .serve_at(path, iface).unwrap().build().unwrap());
            let client = zbus::blocking::connection::Builder::async_io_unix_stream(b).p2p().build().unwrap();
            (client, server.join().unwrap())
        }

        #[derive(Default, Clone)]
        struct App(Arc<Mutex<Vec<(String, Vec<OwnedValue>)>>>);

        #[zbus::interface(name = "org.freedesktop.Application")]
        impl App {
            fn activate_action(&self, name: String, target: Vec<OwnedValue>, _platform: HashMap<String, OwnedValue>) {
                self.0.lock().unwrap().push((name, target));
            }
        }

        #[derive(Clone)]
        struct Mako(Arc<Mutex<Vec<(u32, String)>>>);

        #[zbus::interface(name = "fr.emersion.Mako")]
        impl Mako {
            fn invoke_action(&self, id: u32, action: String) { self.0.lock().unwrap().push((id, action)) }
        }

        struct Plasma(Mako);

        #[zbus::interface(name = "org.kde.NotificationManager")]
        impl Plasma {
            fn invoke_action(&self, id: u32, action: String) { self.0.invoke_action(id, action) }
        }

        fn reply(msg: &zbus::Message, id: u32) -> zbus::Message {
            zbus::Message::method_return(&msg.header()).unwrap().sender(":1.3").unwrap().build(&id).unwrap()
        }

        fn labels(n: &Notice) -> Vec<String> { n.actions.iter().flat_map(|a| a.buttons.iter().map(|b| b.label.clone())).collect() }

        #[test]
        fn only_an_exported_portal_reply_gets_text_and_withdrawal_stops_it() {
            let app = App::default();
            let (conn, _server) = peer("/org/example/Chat", app.clone());
            let mut send = button("", "app.respond", Some(Value::from("room-1")));
            send.insert("purpose", Value::from("im.reply-with-text"));
            let mut local = send.clone();
            local.insert("action", Value::from("local"));
            let fields = HashMap::from([
                ("title", Value::from("Ana")),
                ("category", Value::from("im.received")),
                ("buttons", Value::from(vec![button("Read", "app.read", None), local, send])),
            ]);
            let call = |name| zbus::Message::method_call("/org/freedesktop/portal/desktop", name).unwrap()
                .interface(PORTAL).unwrap().sender(":1.4").unwrap();
            let msg = call("AddNotification").build(&("org.example.Chat", "msg", fields.clone())).unwrap();
            let mut stream = Stream::new(None);
            let sent = |caller| zbus::Message::method_call("/org/freedesktop/portal/desktop", "AddNotification").unwrap()
                .interface(FRONTEND).unwrap().sender(caller).unwrap().build(&("msg", HashMap::<&str, Value>::new())).unwrap();
            let owner = |name: &str| (name == "org.example.Chat").then(|| ":1.2".into());
            let mut spoofed = Stream::new(None);
            assert!(spoofed.read_with(&sent(":1.9"), owner).is_none());
            assert_eq!(spoofed.read_with(&msg, owner).unwrap().actions, None, "another app naming Chat's id gets no reply route");
            let mut stale = Stream::new(None);
            let plain = call("AddNotification").build(&("org.example.Chat", "msg", HashMap::from([("title", Value::from("Ana"))]))).unwrap();
            assert!(stale.read_with(&sent(":1.2"), owner).is_none());
            assert!(stale.read_with(&plain, owner).is_none(), "Chat's own notification, with no reply");
            assert!(stale.read_with(&sent(":1.9"), owner).is_none());
            assert_eq!(stale.read_with(&msg, owner).unwrap().actions, None, "Chat's earlier call vouches for no other app's");
            let mut queued = Stream::new(None);
            for caller in [":1.9", ":1.2"] { assert!(queued.read_with(&sent(caller), owner).is_none()) }
            assert_eq!(queued.read_with(&msg, owner).unwrap().actions, None, "the first forward is the other app's call");
            assert!(queued.read_with(&msg, owner).unwrap().actions.is_some(), "the second is Chat's");
            assert!(stream.read_with(&sent(":1.2"), owner).is_none());
            let n = stream.read_with(&msg, owner).unwrap();
            assert_eq!(labels(&n), ["Send", "Read"]);
            let actions = n.actions.unwrap();
            assert!(act_over(&conn, &actions, 0, Some(" ")).is_err());
            assert!(act_over(&conn, &actions, 1, Some("test")).is_err());
            assert_eq!(act_over(&conn, &actions, 0, Some("test")), Ok(()));
            let got = app.0.lock().unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "respond");
            assert_eq!(got[0].1.len(), 2);
            assert!(got[0].1[0].downcast_ref::<&str>().unwrap() == "room-1");
            assert!(got[0].1[1].downcast_ref::<&str>().unwrap() == "test");
            drop(got);
            let forwarded = zbus::Message::method_call("/org/freedesktop/Notifications", "Notify").unwrap().interface(SERVER).unwrap().destination(SERVER).unwrap().sender(":1.5").unwrap()
                .build(&("Chat", 0u32, "", "Ana", "", Vec::<&str>::new(), HashMap::<&str, Value>::new(), -1i32)).unwrap();
            assert!(stream.read(&forwarded).is_none(), "the backend's forwarded copy shows no second alert");
            assert!(stream.read(&forwarded).is_some(), "only once");
            stream.read(&call("RemoveNotification").build(&("org.example.Chat", "msg")).unwrap());
            assert_eq!(act_over(&conn, &actions, 0, Some("test")), Err(Unsent::Gone));
        }

        #[test]
        fn a_notify_offers_its_buttons_only_where_mako_can_press_them() {
            let msg = notify(&["default", "Open", "inline-reply", "Reply", "read", "Mark read", "later", " "]);
            let mut stream = Stream::new(Some((":1.3".into(), Daemon::Mako)));
            assert!(stream.read(&msg).is_none());
            let n = stream.read(&reply(&msg, 7)).unwrap();
            assert_eq!((n.title(), labels(&n)), ("Ana".into(), vec!["Mark read".to_string()]), "a click, a reply and a blank label are no buttons");
            assert_eq!(Stream::new(None).read(&msg).unwrap().actions, None, "GNOME Notify, dunst: nothing could press them");
        }

        #[test]
        fn a_gnotification_offers_its_app_actions() {
            let n = Stream::new(None).read(&add_notification(vec![
                button("Reply", "app.reply", Some(Value::from("room-1"))),
                button("Mute", "app.mute", Some(Value::from(1.5f64))),
                button("Close", "win.close", None),
                button("Mark read", "app.mark-read", None),
            ])).unwrap();
            assert_eq!((n.app.as_str(), n.title(), n.body.as_str()), ("org.example.Chat", "Ana".to_string(), "Lunch?"));
            assert_eq!(labels(&n), ["Reply", "Mute", "Mark read"], "a window action is left out");
        }

        #[test]
        fn a_press_runs_the_apps_own_action_at_its_object_path() {
            let app = App::default();
            let (conn, _server) = peer("/org/example/Chat", app.clone());
            let mut stream = Stream::new(None);
            let n = stream.read(&add_notification(vec![button("Reply", "app.reply", Some(Value::from("room-1"))), button("Mark read", "app.mark-read", None)])).unwrap();
            let actions = n.actions.unwrap();
            assert_eq!(act_over(&conn, &actions, 0, None), Ok(()));
            assert_eq!(act_over(&conn, &actions, 1, None), Ok(()));
            let got = app.0.lock().unwrap().iter().map(|(name, t)| (name.clone(), t.iter().map(|v| String::try_from(v.try_clone().unwrap()).unwrap()).collect::<Vec<_>>())).collect::<Vec<_>>();
            assert_eq!(got, [("reply".to_string(), vec!["room-1".to_string()]), ("mark-read".to_string(), vec![])]);
        }

        #[test]
        fn identical_notices_use_their_own_ids_and_dismissal_retires_the_button() {
            for daemon in [Daemon::Mako, Daemon::Plasma] {
                let invoked = Arc::new(Mutex::new(Vec::new()));
                let mock = Mako(invoked.clone());
                let (conn, _server) = match daemon {
                    Daemon::Mako => peer("/fr/emersion/Mako", mock),
                    Daemon::Plasma => peer(PATH, Plasma(mock)),
                };
                let mut stream = Stream::new(Some((":1.3".into(), daemon)));
                let a = notify(&["read", "Mark read"]);
                let b = notify(&["read", "Mark read"]);
                assert!(stream.read(&a).is_none() && stream.read(&b).is_none());
                let second = stream.read(&reply(&b, 9)).unwrap().actions.unwrap();
                let first = stream.read(&reply(&a, 4)).unwrap().actions.unwrap();
                let closed = zbus::Message::signal(PATH, SERVER, "NotificationClosed").unwrap().sender(":1.3").unwrap().build(&(9u32, 2u32)).unwrap();
                stream.read(&closed);
                assert_eq!(act_over(&conn, &second, 0, None), Err(Unsent::Gone));
                assert_eq!(act_over(&conn, &first, 0, None), Ok(()));
                assert_eq!(*invoked.lock().unwrap(), [(4, "read".to_string())]);
            }
        }
    }
}
