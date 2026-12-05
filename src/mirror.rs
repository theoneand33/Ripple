//! Notification mirroring: other apps' desktop notifications shown as Island alerts, and the
//! verification code in one (or in any alert's text) picked out for the alert's Copy button.
//! Linux reads them off the session bus as a D-Bus monitor; Windows and macOS give unpackaged
//! apps no way to read other apps' notifications, so there `watch` returns at once.

/// A notification another app sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub app: String,
    pub summary: String,
    pub body: String,
    /// It replaces one the app sent before (`replaces_id`): a progress or track update.
    pub update: bool,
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
    use std::collections::HashMap;
    use std::time::Duration;
    use zbus::zvariant::OwnedValue;
    type Notify = (String, u32, String, String, String, Vec<String>, HashMap<String, OwnedValue>, i32);
    loop {
        // Monitoring starts only once mirroring is on; no session bus (CI, a bare TTY) tries again later.
        if enabled() && let Ok(conn) = monitor() {
            for msg in zbus::blocking::MessageIterator::from(conn) {
                let Ok(msg) = msg else { break };
                // Turned off, the monitor stops at the next notification.
                if !enabled() { break }
                if let Ok((app, replaces, _, summary, body, ..)) = msg.body().deserialize::<Notify>() { on(Notice { app, summary, body, update: replaces != 0 }) }
            }
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// A session-bus connection that sees every `Notify` call, whoever it goes to.
#[cfg(target_os = "linux")]
fn monitor() -> zbus::Result<zbus::blocking::Connection> {
    let conn = zbus::blocking::Connection::session()?;
    let rules = ["type='method_call',interface='org.freedesktop.Notifications',member='Notify'"];
    conn.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus.Monitoring"), "BecomeMonitor", &(&rules[..], 0u32))?;
    Ok(conn)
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
        let n = Notice { app: "Messages".into(), summary: "".into(), body: "Your code is <b>482913</b>".into(), update: false };
        assert_eq!((n.title(), n.code()), ("Messages".into(), Some("482913".into())));
        let n = Notice { app: "Mail".into(), summary: "Bank".into(), body: "Statement ready".into(), update: false };
        assert_eq!((n.title(), n.code()), ("Bank".into(), None));
    }
}
