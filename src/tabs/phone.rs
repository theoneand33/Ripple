//! The Shelf's phone transfer: choosing what to send or receive, the QR code to scan, and how it
//! goes. `crate::transfer` does the moving. The transfer lives on while the Island is closed or on
//! another tab, where a live activity says that it is open.

use std::path::PathBuf;
use std::time::Duration;

use rune::{El, Pixels, SurfaceFit, col, el, icon, row, text};

use super::{Live, accent, button, pill, tool};
use crate::config::Tab;
use crate::icons;
use crate::island::Island;
use crate::transfer::{self, End, Job, Limits, Status, Transfer};

/// The QR code's side: the tab's height inside its padding.
const QR_SIDE: f32 = super::size(Tab::Shelf).1 - 28.0;

#[derive(Default)]
pub enum Phone {
    #[default]
    Closed,
    /// Asking which way, with no port open yet.
    Choosing,
    /// Opening; the number tells this start from one cancelled before it.
    Starting(u64),
    Open(Box<Open>),
}

pub struct Open {
    /// None in a headless scene, which opens no port.
    transfer: Option<Transfer>,
    pub status: Status,
    code: Option<Pixels>,
    /// Files offered; 0 when receiving.
    files: usize,
    /// Chosen files left out: folders, and files that are gone.
    skipped: usize,
}

impl Open {
    pub fn new(transfer: Option<Transfer>, url: &str, files: usize, skipped: usize, status: Status) -> Phone {
        let code = crate::qr::draw(url).map(|c| Pixels::from_rgba(c.side, c.side, c.rgba));
        Phone::Open(Box::new(Open { transfer, status, code, files, skipped }))
    }

    fn receiving(&self) -> bool { self.files == 0 }
}

fn count(n: usize) -> String { if n == 1 { "1 file".into() } else { format!("{n} files") } }

/// `4:07` until it closes.
fn left(d: Duration) -> String { let s = d.as_secs(); format!("{}:{:02}", s / 60, s % 60) }

/// How an ended transfer went, for the Shelf's header.
fn outcome(receiving: bool, files: usize, s: &Status) -> String {
    let moved = if receiving { format!("Received {}", count(s.done)) } else { format!("Sent {} of {}", s.done, count(files)) };
    match (s.end, s.done) {
        (Some(End::Done), _) if !receiving && s.done == files => format!("Sent {}", count(files)),
        (Some(End::Expired), 0) => "The transfer timed out".into(),
        (Some(End::Expired), _) => format!("{moved}, then it timed out"),
        (_, 0) => String::new(),
        _ => moved,
    }
}

impl Island {
    /// Offers `files` to a phone, replacing a transfer that is open.
    pub fn phone_send(&mut self, files: Vec<PathBuf>) { self.phone_start(move || Ok(Job::Send(files))) }

    /// Takes files from a phone into Downloads/Ripple.
    pub fn phone_receive(&mut self) {
        self.phone_start(|| crate::downloads::folder().map(|d| Job::Receive(d.join("Ripple"))).ok_or_else(|| "There is no Downloads folder to save to".into()));
    }

    fn phone_start(&mut self, job: impl FnOnce() -> Result<Job, String> + Send + 'static) {
        let Some(me) = self.me.clone() else { return };
        static STARTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let start = STARTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.phone_close();
        self.shelf.status.clear();
        self.shelf.phone = Phone::Starting(start);
        me.spawn(move || {
            let job = job()?;
            let ip = crate::system::lan_address().ok_or("No Wi-Fi or Ethernet network to reach a phone on")?;
            transfer::start(ip, job, Limits::default()).map_err(|e| e.to_string())
        }, move |s, opened: Result<Transfer, String>| {
            // Cancelled meanwhile: dropping it closes the port.
            if !matches!(s.shelf.phone, Phone::Starting(n) if n == start) { return }
            s.shelf.phone = match opened {
                Ok(t) => { let (url, files, skipped, status) = (t.url.clone(), t.files, t.skipped, t.status()); Open::new(Some(t), &url, files, skipped, status) }
                Err(e) => { s.shelf.status = e; Phone::Closed }
            };
        });
    }

    /// Ends the transfer, if one is open, as the user asks.
    pub fn phone_close(&mut self) {
        if let Phone::Open(open) = &self.shelf.phone && let Some(t) = &open.transfer { t.stop(End::Cancelled) }
        self.phone_tick();
        self.shelf.phone = Phone::Closed;
    }

    /// Once a second: shelves what arrived, and closes a transfer that ended.
    pub fn phone_tick(&mut self) -> bool {
        let Phone::Open(open) = &mut self.shelf.phone else { return false };
        let Some(t) = &open.transfer else { return false };
        // Read first: a file that lands between the two is still collected.
        let status = t.status();
        let received = t.received();
        let changed = open.status != status;
        open.status = status;
        let ended = open.status.end.map(|_| outcome(open.receiving(), open.files, &open.status));
        if !received.is_empty() {
            self.shelf_put(&received, &[], |shelf| { shelf.retain(|f| !received.contains(f)); shelf.splice(0..0, received.iter().cloned()); });
        }
        if let Some(outcome) = ended { self.shelf.status = outcome; self.shelf.phone = Phone::Closed }
        changed
    }

    /// Before Ripple quits: the port closes and a half-received file goes, or it would stay.
    pub fn phone_quit(&mut self) {
        let Phone::Open(open) = &mut self.shelf.phone else { return };
        let Some(t) = &mut open.transfer else { return };
        t.stop(End::Cancelled);
        t.wait_closed(Duration::from_secs(2));
        self.phone_tick();
    }
}

/// An open transfer's live activity: a port is open, for how long, and how far it is.
pub fn live(s: &Island) -> Option<Live> {
    let Phone::Open(open) = &s.shelf.phone else { return None };
    let progress = open.status.progress;
    let label = progress.map_or_else(|| left(open.status.left), |p| format!("{:.0}%", (p * 100.0).floor()));
    let spoken = match progress { Some(_) => format!("Phone transfer, {label} done"), None => format!("Phone transfer open, closes in {label}") };
    Some(Live { key: "phone-transfer", glyph: &icons::SMARTPHONE, tint: accent::blue(), label, spoken, progress })
}

/// The Shelf's place for the transfer; None while there is none.
pub fn view(s: &Island, all: usize, selected: Vec<PathBuf>) -> Option<El> {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.6 * fg.a);
    let small = |t: String| text(t).font(s.cfg.font(12.0, 400.0).lh(16.0)).color(muted).w_full().wrap();
    let title = |t: String| text(t).font(s.cfg.font(17.0, 700.0).lh(22.0)).color(fg).w_full().wrap();
    let open = match &s.shelf.phone {
        Phone::Closed => return None,
        Phone::Choosing => {
            let some = !selected.is_empty();
            let label = if some { format!("Send {} selected", selected.len()) } else if all == 1 { "Send 1 file".into() } else { format!("Send all {all}") };
            return Some(col().key("phone-choose").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(10.0)
                .child(row().key("phone-header").w_full().h(28.0).gap(8.0).center_y()
                    .child(tool(s, "phone-back", &icons::CHEVRON_LEFT, "Back to the Shelf").on_press(|s: &mut Island| s.shelf.phone = Phone::Closed))
                    .child(text("Phone transfer").font(s.cfg.font(17.0, 700.0)).color(fg))
                    .child(icon(&icons::SMARTPHONE, 16.0).color(muted).a11y_hidden()))
                .child(small("Shows a QR code to scan with a phone on the same network. No app needed. Until it ends, this computer accepts that one phone.".into()))
                .child(small("It isn't encrypted: others on the network could see the files. Use a network you trust.".into()))
                .child(el().grow(1.0))
                .child(row().key("phone-ways").w_full().gap(8.0)
                    .child(button(s, "phone-send", &label, all > 0).on_press(move |s: &mut Island| {
                        let files = if selected.is_empty() { s.cfg.shelf.clone() } else { selected.clone() };
                        if !files.is_empty() { s.phone_send(files) }
                    }))
                    .child(button(s, "phone-receive", "Receive files", true).on_press(Island::phone_receive))));
        }
        Phone::Starting(_) => {
            return Some(col().key("phone-starting").w_full().h_full().center().gap(12.0)
                .child(text("Opening the transfer…").font(s.cfg.font(15.0, 600.0)).color(fg))
                .child(pill(s, "phone-cancel", "Cancel").on_press(Island::phone_close)));
        }
        Phone::Open(open) => open,
    };
    let st = &open.status;
    let mut now = match (st.client, st.progress) {
        (None, _) => format!("Scan with the phone's camera, on the same network.{}", if cfg!(windows) { " If Windows asks, allow Ripple." } else { "" }),
        (Some(ip), None) if open.receiving() && st.done == 0 => format!("{ip} is connected: choose files there."),
        (Some(ip), None) if !open.receiving() => format!("{ip} is connected. Tap a file there."),
        (Some(_), p) => {
            let done = if open.receiving() { format!("{} received in Downloads/Ripple", count(st.done)) } else { format!("{} of {} sent", st.done, count(open.files)) };
            p.map_or_else(|| done.clone(), |p| format!("{done}, {:.0}%", (p * 100.0).floor()))
        }
    };
    if open.skipped > 0 && st.client.is_none() { now += &format!(" Left out: {} (folders or missing).", open.skipped) }
    if open.receiving() && st.client.is_none() { now += " Files go to Downloads/Ripple." }
    let end = if st.progress.is_some_and(|p| p < 1.0) { "Stop" } else if st.done > 0 { "Done" } else { "Cancel" };
    let mut side = col().key("phone-side").grow(1.0).min_w(0.0).h_full().gap(6.0)
        .child(title(if open.receiving() { "Receive from a phone".into() } else { format!("Send {} to a phone", count(open.files)) }))
        .child(small(now).key("phone-now"));
    if let Some(p) = st.progress {
        side = side.child(el().key("phone-progress").role("progressbar").label("Transferred").range_value(f64::from(p * 100.0), 0.0, 100.0).w_full().h(6.0).radius(3.0).fill(fg.alpha(0.15 * fg.a))
            .child(el().h(6.0).w_frac(p.clamp(0.0, 1.0)).radius(3.0).fill(accent::blue()).a11y_hidden()));
    }
    let side = side.child(small("Not encrypted: others on this network could see the files.".into()))
        .child(el().grow(1.0))
        .child(row().key("phone-foot").w_full().gap(10.0).center_y()
            .child(pill(s, "phone-end", end).on_press(Island::phone_close))
            .child(text(format!("Closes in {}", left(st.left))).key("phone-left").font(s.cfg.font(12.0, 500.0).features("'tnum' 1")).color(muted)));
    let code = el().key("phone-code").role("img").label("QR code to scan with the phone").w(QR_SIDE).shrink().min_w(0.0).h_full().radius(s.cfg.radius(12.0));
    Some(row().key("phone-open").w_full().h_full().px(14.0).pt(14.0).pb(14.0).gap(14.0)
        .child(side)
        .child(match &open.code { Some(c) => code.pixels_fit(c, SurfaceFit::Fit), None => code }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use std::io::{Read, Write};

    fn upload(t: &Transfer, name: &str) -> String {
        let (host, token) = t.url.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut s = std::net::TcpStream::connect(host).unwrap();
        s.write_all(format!("POST /{token}/upload HTTP/1.1\r\nHost: {host}\r\nX-Name: {name}\r\nContent-Length: 2\r\n\r\nhi").as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn received_files_join_the_shelf_and_closing_keeps_the_last() {
        let dir = std::env::temp_dir().join(format!("ripple-phone-{}", std::process::id()));
        let mut s = Island::new(Store::memory(Config { shelf: vec!["/old".into()], ..Config::default() }), Vec::new());
        assert!(!s.phone_tick() && live(&s).is_none());
        // An earlier a.txt synced, and has since left the Shelf.
        s.save(|c| c.nextcloud.shelf_record = vec![crate::config::ShelfSynced { path: dir.join("a.txt"), ..Default::default() }]);
        let t = transfer::start(std::net::Ipv4Addr::LOCALHOST, Job::Receive(dir.clone()), Limits { spare: 0, ..Limits::default() }).unwrap();
        let (url, status) = (t.url.clone(), t.status());
        s.shelf.phone = Open::new(Some(t), &url, 0, 0, status);
        assert!(live(&s).is_some(), "an open port always shows");
        let send = |s: &Island, name: &str| { let Phone::Open(o) = &s.shelf.phone else { panic!() }; assert!(upload(o.transfer.as_ref().unwrap(), name).contains("200 OK")) };
        send(&s, "a.txt");
        assert!(s.phone_tick());
        assert_eq!(s.cfg.shelf, [dir.join("a.txt"), "/old".into()]);
        assert!(!s.shelf_synced(&dir.join("a.txt")), "a new file, not the one that synced");
        send(&s, "b.txt");
        s.phone_close();
        assert_eq!(s.cfg.shelf, [dir.join("b.txt"), dir.join("a.txt"), "/old".into()], "one that came since the last look");
        assert!(matches!(s.shelf.phone, Phone::Closed) && live(&s).is_none() && s.shelf.status == "Received 2 files");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ended_transfer_says_how_it_went() {
        let status = |end, done| Status { client: None, done, progress: None, left: Duration::ZERO, end: Some(end) };
        for (receiving, files, end, done, says) in [
            (false, 2, End::Done, 2, "Sent 2 files"), (false, 2, End::Cancelled, 1, "Sent 1 of 2 files"), (false, 1, End::Cancelled, 0, ""),
            (false, 1, End::Expired, 0, "The transfer timed out"), (true, 0, End::Expired, 3, "Received 3 files, then it timed out"), (true, 0, End::Done, 1, "Received 1 file"),
        ] { assert_eq!(outcome(receiving, files, &status(end, done)), says) }
    }
}
