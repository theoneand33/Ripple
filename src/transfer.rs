//! Phone transfer: a small HTTP server for one transfer with a phone on the same network, through
//! the phone's browser. It offers the files chosen and nothing else, or takes files into a folder.
//!
//! It runs only while a transfer is open, on one address of this computer and a port of its own.
//! The URL holds a random token, and the first device to use it is the only one served from then
//! on. Everything else gets a bare 404 or a closed connection. It is plain HTTP, as phones refuse
//! a certificate nobody signed: others on the network could read what is sent, and the UI says so.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::url::{percent_decode, percent_encode};

pub struct Limits {
    /// The transfer closes after this long with no activity, and after `cap` whatever happens.
    pub idle: Duration,
    pub cap: Duration,
    /// How long it stays open once every file is sent: browsers ask again to preview or retry.
    pub linger: Duration,
    /// A request's head must arrive whole within `head`; a body or a download may stall for `stall`.
    pub head: Duration,
    pub stall: Duration,
    /// Received files: the largest, all together, and how many.
    pub file: u64,
    pub total: u64,
    pub files: usize,
    /// Space a received file must leave free on the disk.
    pub spare: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        const GB: u64 = 1_000_000_000;
        let secs = Duration::from_secs;
        Limits { idle: secs(300), cap: secs(3600), linger: secs(20), head: secs(10), stall: secs(60), file: 8 * GB, total: 32 * GB, files: 500, spare: GB }
    }
}

/// The longest request head read.
const HEAD: usize = 8 * 1024;
/// Connections at once, in all and from one address: a browser opens up to six.
const CONNECTIONS: usize = 24;
const PER_ADDRESS: usize = 8;
/// A file being received, until it is whole; a leading dot hides it.
const PART: (&str, &str) = (".ripple-", ".part");

/// What the transfer is for.
pub enum Job {
    Send(Vec<PathBuf>),
    /// Into this folder, made if missing.
    Receive(PathBuf),
}

/// A file on offer: addressed by its place in the list, never by name or path.
struct Offer {
    name: String,
    /// Resolved when the transfer began; a link put there since isn't followed.
    path: PathBuf,
    size: u64,
}

enum Kind { Send(Vec<Offer>), Receive(PathBuf) }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum End { Done, Cancelled, Expired }

/// A moment on both clocks: the monotonic one may stop while the computer sleeps.
#[derive(Clone, Copy)]
struct Moment(Instant, SystemTime);

impl Moment {
    fn now() -> Moment { Moment(Instant::now(), SystemTime::now()) }
    fn elapsed(self) -> Duration { self.0.elapsed().max(self.1.elapsed().unwrap_or_default()) }
}

struct Live {
    began: Moment,
    /// The served device's last activity; a stranger's knocking doesn't count.
    active: Moment,
    /// The one device served: the first to come with the token.
    client: Option<IpAddr>,
    connections: HashMap<u64, (IpAddr, TcpStream)>,
    next: u64,
    /// Sending: each file's bytes sent, and whether it was sent to its end.
    sent: Vec<(u64, bool)>,
    /// Receiving: each upload under way, as its size and the bytes so far.
    uploads: HashMap<u64, (u64, u64)>,
    /// Received: how many files and bytes, and those not collected yet.
    count: usize,
    bytes: u64,
    received: Vec<PathBuf>,
    end: Option<End>,
}

impl Live {
    /// Every file on offer was sent to its end; never when receiving.
    fn all_sent(&self) -> bool { !self.sent.is_empty() && self.sent.iter().all(|s| s.1) }
}

struct Server { kind: Kind, limits: Limits, token: String, host: String, live: Mutex<Live> }

/// What the UI shows of a transfer.
#[derive(Clone, PartialEq, Debug)]
pub struct Status {
    pub client: Option<IpAddr>,
    /// Files sent or received whole.
    pub done: usize,
    /// How much of what is moving has moved, 0 to 1; None while nothing is.
    pub progress: Option<f32>,
    /// Until it closes by itself.
    pub left: Duration,
    pub end: Option<End>,
}

/// An open transfer. Dropping it closes the port and every connection.
pub struct Transfer {
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
    /// What the QR code says.
    pub url: String,
    /// Files offered; 0 when receiving.
    pub files: usize,
    /// Chosen but left out: folders, and files that are gone.
    pub skipped: usize,
}

fn random() -> io::Result<String> {
    use base64::Engine;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// Opens a transfer on `ip`, at a port the OS picks. Blocks on the disk: call it off the UI thread.
pub fn start(ip: Ipv4Addr, job: Job, limits: Limits) -> io::Result<Transfer> {
    let (kind, skipped) = match job {
        Job::Send(paths) => {
            let chosen = paths.len();
            let offers: Vec<Offer> = paths.iter().filter_map(|p| {
                let path = p.canonicalize().ok()?;
                let size = path.metadata().ok().filter(|m| m.is_file())?.len();
                Some(Offer { name: shown(&p.file_name()?.to_string_lossy()), path, size })
            }).collect();
            if offers.is_empty() { return Err(io::Error::other("No files to send: folders can't be")) }
            let skipped = chosen - offers.len();
            (Kind::Send(offers), skipped)
        }
        Job::Receive(dir) => {
            std::fs::create_dir_all(&dir)?;
            // Left by a Ripple that was killed partway.
            for e in std::fs::read_dir(&dir)?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with(PART.0) && name.ends_with(PART.1) && e.file_type().is_ok_and(|t| t.is_file()) { let _ = std::fs::remove_file(e.path()); }
            }
            (Kind::Receive(dir), 0)
        }
    };
    let listener = TcpListener::bind((ip, 0))?;
    listener.set_nonblocking(true)?;
    let (host, token) = (listener.local_addr()?.to_string(), random()?);
    let (url, files, now) = (format!("http://{host}/{token}"), match &kind { Kind::Send(f) => f.len(), Kind::Receive(_) => 0 }, Moment::now());
    let live = Live { began: now, active: now, client: None, connections: HashMap::new(), next: 0, sent: vec![(0, false); files], uploads: HashMap::new(), count: 0, bytes: 0, received: Vec::new(), end: None };
    let server = Arc::new(Server { kind, limits, token, host, live: Mutex::new(live) });
    let thread = { let s = server.clone(); std::thread::spawn(move || run(&s, listener)) };
    Ok(Transfer { server, thread: Some(thread), url, files, skipped })
}

impl Transfer {
    pub fn status(&self) -> Status {
        let l = self.server.live();
        let (done, all, so_far) = match &self.server.kind {
            Kind::Send(offers) => {
                let all: u64 = offers.iter().map(|o| o.size).sum();
                let so_far: u64 = offers.iter().zip(&l.sent).map(|(o, s)| s.0.min(o.size)).sum();
                (l.sent.iter().filter(|s| s.1).count(), all, so_far)
            }
            Kind::Receive(_) => (l.count, l.uploads.values().map(|u| u.0).sum(), l.uploads.values().map(|u| u.1).sum()),
        };
        Status {
            client: l.client,
            done,
            progress: (so_far > 0).then(|| (so_far as f64 / all.max(1) as f64) as f32),
            left: self.server.left(&l),
            end: l.end,
        }
    }

    /// The files received whole since the last call.
    pub fn received(&self) -> Vec<PathBuf> { std::mem::take(&mut self.server.live().received) }

    /// Ends the transfer; what is moving is cut off, and a file half received is removed.
    pub fn stop(&self, end: End) { self.server.finish(end) }

    /// Waits for the port and every connection to be gone, at most `wait`.
    pub fn wait_closed(&mut self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while self.thread.as_ref().is_some_and(|t| !t.is_finished()) {
            if Instant::now() >= until { return false }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

impl Drop for Transfer {
    fn drop(&mut self) { self.stop(End::Cancelled) }
}

/// Takes connections until the transfer ends, then sees every one of them closed.
fn run(s: &Arc<Server>, listener: TcpListener) {
    let mut threads: Vec<JoinHandle<()>> = Vec::new();
    while !s.ended() {
        match listener.accept() {
            Ok((stream, from)) => if let Some(id) = s.admit(&stream, from.ip()) {
                let s = s.clone();
                threads.push(std::thread::spawn(move || { let _ = s.serve(stream, from.ip(), id); s.live().connections.remove(&id); }));
            },
            Err(_) => std::thread::sleep(Duration::from_millis(30)),
        }
        threads.retain(|t| !t.is_finished());
    }
    drop(listener);
    // Again until all are gone: one may have been about to wait.
    while threads.iter().any(|t| !t.is_finished()) {
        for (_, stream) in s.live().connections.values() { cut(stream) }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Closes a connection under the thread serving it, waking the read or write it waits in.
fn cut(stream: &TcpStream) {
    let _ = stream.shutdown(Shutdown::Both);
    // On Windows a shutdown stops only what comes after it: what already waits would until its timeout.
    #[cfg(windows)]
    // SAFETY: the socket is open for as long as `stream` is borrowed; with nothing waiting the call only fails.
    unsafe { windows_sys::Win32::System::IO::CancelIoEx(std::os::windows::io::AsRawSocket::as_raw_socket(stream) as _, std::ptr::null()); }
}

struct Request { method: String, path: String, headers: Vec<(String, String)> }

impl Request {
    /// A header sent exactly once; a repeated one could mean different things to different readers.
    fn one(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter().filter(|h| h.0 == name);
        all.next().filter(|_| all.next().is_none()).map(|h| h.1.as_str())
    }
    fn has(&self, name: &str) -> bool { self.headers.iter().any(|h| h.0 == name) }
}

/// Removes a half-received file unless it was kept.
struct Part(PathBuf, bool);
impl Drop for Part { fn drop(&mut self) { if !self.1 { let _ = std::fs::remove_file(&self.0); } } }

impl Server {
    fn live(&self) -> MutexGuard<'_, Live> { self.live.lock().unwrap_or_else(|e| e.into_inner()) }

    fn finish(&self, end: End) { self.live().end.get_or_insert(end); }

    /// Until it closes by itself.
    fn left(&self, l: &Live) -> Duration {
        let quiet = if l.all_sent() { self.limits.linger } else { self.limits.idle };
        quiet.saturating_sub(l.active.elapsed()).min(self.limits.cap.saturating_sub(l.began.elapsed()))
    }

    /// Whether the transfer is over, ending it when its time is up.
    fn ended(&self) -> bool {
        let mut l = self.live();
        if l.end.is_none() {
            let sent = l.all_sent();
            if self.left(&l).is_zero() { l.end = Some(if sent { End::Done } else { End::Expired }) }
        }
        l.end.is_some()
    }

    /// A place for a connection, while there is one for its address.
    fn admit(&self, stream: &TcpStream, from: IpAddr) -> Option<u64> {
        let mut l = self.live();
        if l.client.is_some_and(|c| c != from) || l.connections.len() >= CONNECTIONS || l.connections.values().filter(|c| c.0 == from).count() >= PER_ADDRESS { return None }
        let stream = stream.try_clone().ok()?;
        l.next += 1;
        let id = l.next;
        l.connections.insert(id, (from, stream));
        Some(id)
    }

    /// One request, then the connection closes: nothing after the first can be smuggled in.
    /// A timeout always ends the connection, as Windows may lose what arrives just then.
    fn serve(&self, mut stream: TcpStream, from: IpAddr, id: u64) -> io::Result<()> {
        // Some systems hand the listener's non-blocking mode on.
        stream.set_nonblocking(false)?;
        let _ = stream.set_nodelay(true);
        stream.set_write_timeout(Some(self.limits.stall))?;
        let (head, extra) = read_head(&mut stream, self.limits.head)?;
        let Some((req, route)) = parse(&head).and_then(|r| { let route = self.route(&r)?; Some((r, route)) }).filter(|_| self.claim(from)) else { return reply(stream, "404 Not Found", "") };
        match route {
            Route::Page => { let nonce = random()?; let body = self.page(&nonce); page(stream, &nonce, &body) }
            Route::File(i) => self.send(stream, &req, i),
            Route::Upload => {
                stream.set_read_timeout(Some(self.limits.stall))?;
                match self.receive(&mut stream, &req, &extra, id) {
                    Ok(()) => reply(stream, "200 OK", "Saved"),
                    Err((status, why)) => reply(stream, status, &why),
                }
            }
            // It ends even if the phone hung up before its answer.
            Route::Done => { let answered = reply(stream, "200 OK", "Done"); self.finish(End::Done); answered }
        }
    }

    /// What a request asks for; None unless its host, token, path and method are all right.
    fn route(&self, req: &Request) -> Option<Route> {
        // A page elsewhere whose name was pointed at this address (DNS rebinding) sends its own.
        if req.one("host") != Some(&self.host) { return None }
        let mut parts = req.path.strip_prefix('/')?.splitn(2, '/');
        if !same(parts.next()?.as_bytes(), self.token.as_bytes()) { return None }
        match (&self.kind, req.method.as_str(), parts.next()) {
            (_, "GET", None) => Some(Route::Page),
            (Kind::Send(offers), "GET", Some(n)) => n.parse().ok().filter(|i: &usize| *i < offers.len() && i.to_string() == n).map(Route::File),
            (Kind::Receive(_), "POST", Some("upload")) => Some(Route::Upload),
            (Kind::Receive(_), "POST", Some("done")) => Some(Route::Done),
            _ => None,
        }
    }

    /// Whether `from` is the device served; the first one here becomes it. By address, not a
    /// cookie: a QR scanner's preview, the browser and its download manager share no cookies.
    fn claim(&self, from: IpAddr) -> bool {
        let mut l = self.live();
        if l.end.is_some() || *l.client.get_or_insert(from) != from { return false }
        l.active = Moment::now();
        true
    }

    fn send(&self, mut stream: TcpStream, req: &Request, i: usize) -> io::Result<()> {
        let Kind::Send(offers) = &self.kind else { return Ok(()) };
        let offer = &offers[i];
        let Ok((mut file, size, etag)) = open(&offer.path) else { return reply(stream, "404 Not Found", "") };
        // A range of another version of the file would join two halves that don't fit.
        let whole = req.has("if-range") && req.one("if-range") != Some(&etag);
        let range = req.one("range").filter(|_| !whole).map_or(Range::All, |r| range(r, size));
        let (status, from, len) = match range {
            Range::All => ("200 OK", 0, size),
            Range::Part(a, b) => ("206 Partial Content", a, b - a + 1),
            Range::Outside => {
                let head = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{size}\r\nContent-Length: 0\r\n{SAFE}\r\n");
                return stream.write_all(head.as_bytes());
            }
        };
        let partial = if matches!(range, Range::Part(..)) { format!("Content-Range: bytes {from}-{}/{size}\r\n", from + len - 1) } else { String::new() };
        file.seek(SeekFrom::Start(from))?;
        stream.write_all(format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nContent-Disposition: {}\r\nAccept-Ranges: bytes\r\nETag: {etag}\r\n{partial}{SAFE}\r\n",
            disposition(&offer.name),
        ).as_bytes())?;
        let (mut left, mut buf) = (len, vec![0; 64 * 1024]);
        while left > 0 {
            let most = left.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..most])?;
            // Cut short since: the length promised can't be kept, so the download fails.
            if n == 0 { return Ok(()) }
            stream.write_all(&buf[..n])?;
            left -= n as u64;
            let mut l = self.live();
            l.active = Moment::now();
            l.sent[i].0 += n as u64;
        }
        let mut l = self.live();
        if from + len == size && l.sent[i].0 >= size { l.sent[i].1 = true }
        Ok(())
    }

    /// Takes one file, the raw body of a request with its name in a header. It is written under a
    /// temporary name, and gets its own only once whole, never over another file.
    fn receive(&self, stream: &mut TcpStream, req: &Request, extra: &[u8], id: u64) -> Result<(), (&'static str, String)> {
        let Kind::Receive(dir) = &self.kind else { return Err(("404 Not Found", String::new())) };
        let failed = |e: io::Error| ("500 Internal Server Error", format!("Couldn't save it: {e}"));
        let bad = |why: &str| ("400 Bad Request", why.to_string());
        if req.has("transfer-encoding") { return Err(bad("The size must be given")) }
        let len: u64 = req.one("content-length").filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse().ok()).ok_or_else(|| bad("The size must be given"))?;
        let name = safe_name(&percent_decode(req.one("x-name").ok_or_else(|| bad("No file name"))?));
        {
            let free = crate::system::free_space(dir);
            let mut l = self.live();
            let coming: u64 = l.uploads.values().map(|u| u.0).sum();
            let to_come: u64 = l.uploads.values().map(|u| u.0 - u.1).sum();
            if len > self.limits.file { return Err(("413 Content Too Large", "That file is too large".into())) }
            if l.count + l.uploads.len() >= self.limits.files || l.bytes.saturating_add(coming).saturating_add(len) > self.limits.total { return Err(("413 Content Too Large", "That is more than one transfer takes".into())) }
            if free.is_some_and(|f| f < to_come.saturating_add(len).saturating_add(self.limits.spare)) { return Err(("507 Insufficient Storage", "The computer's disk is too full".into())) }
            l.uploads.insert(id, (len, 0));
        }
        let done = (|| {
            if req.one("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue")) { stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")? }
            let mut part = Part(dir.join(format!("{}{}{}", PART.0, random()?, PART.1)), true);
            let mut file = File::options().write(true).create_new(true).open(&part.0)?;
            part.1 = false;
            let mut body = extra.chain(stream).take(len);
            let (mut left, mut buf) = (len, vec![0; 64 * 1024]);
            while left > 0 {
                let n = body.read(&mut buf)?;
                if n == 0 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "it was cut off")) }
                file.write_all(&buf[..n])?;
                left -= n as u64;
                let mut l = self.live();
                l.active = Moment::now();
                if let Some(u) = l.uploads.get_mut(&id) { u.1 += n as u64 }
            }
            // Windows can't rename an open file.
            drop(file);
            // Under the lock, so a transfer has every file it kept by the time it ends.
            let mut l = self.live();
            if l.end.is_some() { return Err(io::Error::other("the transfer has ended")) }
            let path = keep(&part.0, dir, &name)?;
            part.1 = true;
            l.active = Moment::now();
            l.count += 1;
            l.bytes += len;
            l.received.push(path);
            Ok(())
        })();
        self.live().uploads.remove(&id);
        done.map_err(failed)
    }

    fn page(&self, nonce: &str) -> String {
        let t = &self.token;
        let body = match &self.kind {
            Kind::Send(offers) => {
                let rows: String = offers.iter().enumerate().map(|(i, o)| format!("<li><a href=\"/{t}/{i}\"><bdi>{}</bdi><small>{}</small></a></li>", escape(&o.name), size(o.size))).collect();
                format!("<h1>Files from the computer</h1><p>Tap a file to download it.</p><ul>{rows}</ul>")
            }
            Kind::Receive(_) => format!(
                "<h1>Send files to the computer</h1><p>Keep this page open until they are sent.</p><label id=pick><input type=file multiple>Choose files</label><ul id=list></ul><button id=done>Done</button><noscript><p>This page needs JavaScript.</p></noscript><script nonce=\"{nonce}\">const base=\"/{t}/\",most={};{}</script>",
                self.limits.file, include_str!("../assets/transfer.js"),
            ),
        };
        format!("<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Ripple</title><style nonce=\"{nonce}\">{}</style><body>{body}<footer>This connection isn't encrypted: others on this network could see the files.</footer></body></html>", include_str!("../assets/transfer.css"))
    }
}

#[derive(Debug, PartialEq)]
enum Route { Page, File(usize), Upload, Done }

#[derive(Debug, PartialEq)]
enum Range { All, Part(u64, u64), Outside }

/// On every answer: nothing is cached, sniffed, framed, embedded elsewhere, or told to another site.
const SAFE: &str = "Connection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'\r\n";

/// A short plain answer. What is left of the request is read for a moment: closing on unread
/// bytes resets the connection, and the browser would never see the answer.
fn reply(mut stream: TcpStream, status: &str, text: &str) -> io::Result<()> {
    let kind = if text.is_empty() { "" } else { "Content-Type: text/plain; charset=utf-8\r\n" };
    stream.write_all(format!("HTTP/1.1 {status}\r\n{kind}Content-Length: {}\r\n{SAFE}\r\n{text}", text.len()).as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let (until, mut buf) = (Instant::now() + Duration::from_secs(2), [0; 8192]);
    while let Some(left) = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        stream.set_read_timeout(Some(left))?;
        if stream.read(&mut buf)? == 0 { break }
    }
    Ok(())
}

fn page(mut stream: TcpStream, nonce: &str, body: &str) -> io::Result<()> {
    let safe = SAFE.replace("default-src 'none';", &format!("default-src 'none'; style-src 'nonce-{nonce}'; script-src 'nonce-{nonce}'; connect-src 'self'; base-uri 'none'; form-action 'none';"));
    stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n{safe}\r\n{body}", body.len()).as_bytes())
}

/// A request's head, and what came after it. All of it must arrive within `within`, so a client
/// that trickles bytes holds its connection no longer than a silent one.
fn read_head(stream: &mut TcpStream, within: Duration) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let (until, mut head, mut buf) = (Instant::now() + within, Vec::new(), [0; 2048]);
    loop {
        let left = until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or(io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left))?;
        let n = stream.read(&mut buf)?;
        if n == 0 { return Err(io::ErrorKind::UnexpectedEof.into()) }
        // The end may straddle two reads.
        let from = head.len().saturating_sub(3);
        head.extend_from_slice(&buf[..n]);
        if let Some(end) = head[from..].windows(4).position(|w| w == b"\r\n\r\n").map(|i| from + i) {
            if end > HEAD { return Err(io::ErrorKind::InvalidData.into()) }
            let extra = head.split_off(end + 4);
            head.truncate(end);
            return Ok((head, extra));
        }
        if head.len() > HEAD { return Err(io::ErrorKind::InvalidData.into()) }
    }
}

fn parse(head: &[u8]) -> Option<Request> {
    let head = std::str::from_utf8(head).ok().filter(|h| h.is_ascii())?;
    let mut lines = head.split("\r\n");
    let first: Vec<&str> = lines.next()?.split(' ').collect();
    let [method, path, "HTTP/1.1" | "HTTP/1.0"] = first[..] else { return None };
    let headers = lines.map(|l| {
        let (name, value) = l.split_once(':')?;
        let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        (token && !value.contains(['\r', '\n', '\0'])).then(|| (name.to_ascii_lowercase(), value.trim().to_string()))
    }).collect::<Option<Vec<_>>>()?;
    Some(Request { method: method.into(), path: path.into(), headers })
}

/// Equal, in a time that doesn't tell how much of `a` was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && std::hint::black_box(a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y))) == 0
}

/// The one range `header` asks for of `size` bytes. One it can't read means the whole file.
fn range(header: &str, size: u64) -> Range {
    let number = |s: &str| if s.bytes().all(|b| b.is_ascii_digit()) { s.parse::<u64>().ok() } else { None };
    let Some((a, b)) = header.strip_prefix("bytes=").and_then(|r| r.split_once('-')) else { return Range::All };
    match (a.is_empty(), b.is_empty(), number(a), number(b)) {
        (true, false, _, Some(last)) => if last == 0 || size == 0 { Range::Outside } else { Range::Part(size.saturating_sub(last), size - 1) },
        (false, true, Some(a), _) => if a >= size { Range::Outside } else { Range::Part(a, size - 1) },
        (false, false, Some(a), Some(b)) if a <= b => if a >= size { Range::Outside } else { Range::Part(a, b.min(size - 1)) },
        _ => Range::All,
    }
}

/// Opens a file on offer, if it is still a regular file there: its size, and a tag for this version of it.
fn open(path: &Path) -> io::Result<(File, u64, String)> {
    let mut options = File::options();
    options.read(true);
    // A link put there since isn't followed, and a pipe doesn't wait for a writer.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(not(unix))]
    if !path.symlink_metadata()?.is_file() { return Err(io::ErrorKind::NotFound.into()) }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() { return Err(io::ErrorKind::NotFound.into()) }
    let at = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).unwrap_or_default().as_nanos();
    Ok((file, meta.len(), format!("\"{:x}-{at:x}\"", meta.len())))
}

/// Gives the finished `part` its name in `dir`, or `name 2.ext` and up when that is taken. The name
/// is taken with an empty file first, as a rename alone would write over one already there.
fn keep(part: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let (stem, ext) = name.rfind('.').filter(|&i| i > 0).map_or((name, ""), |i| name.split_at(i));
    for n in 1..10_000 {
        let path = dir.join(if n == 1 { name.to_string() } else { format!("{stem} {n}{ext}") });
        match File::options().write(true).create_new(true).open(&path) {
            Ok(_) => return std::fs::rename(part, &path).map(|()| path.clone()).inspect_err(|_| { let _ = std::fs::remove_file(&path); }),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many files have that name"))
}

/// A character that shows nothing, or reorders the text around it: `gpj.exe` could read `exe.jpg`.
fn unseen(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// A local file's name as the phone sees it.
fn shown(name: &str) -> String { name.chars().filter(|c| !unseen(*c)).collect() }

/// A file name from the phone, made one every OS takes as a plain visible file in the folder it is joined to.
fn safe_name(name: &str) -> String {
    /// Bytes: file systems take 255, and ` 2` or so may be added.
    const LONGEST: usize = 200;
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = name.chars().filter(|c| !unseen(*c)).map(|c| if "<>:\"|?*".contains(c) { '_' } else { c }).collect();
    let edges = |s: &str| s.trim_start_matches(|c: char| c == '.' || c.is_whitespace()).trim_end_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    let mut name = edges(&clean);
    if name.len() > LONGEST {
        // The extension says what it is, so the cut comes before it.
        let ext = name.rfind('.').map(|i| name[i..].to_string()).filter(|e| e.len() <= 20).unwrap_or_default();
        name.truncate(name.floor_char_boundary(LONGEST - ext.len()));
        name = edges(&(name.trim_end_matches(|c: char| c == '.' || c.is_whitespace()).to_string() + &ext));
    }
    // Names Windows takes as devices, whatever the extension.
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let port = stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_ascii_digit() || "¹²³".contains(c)));
    if port || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") { name.insert(0, '_') }
    if name.is_empty() { "file".into() } else { name }
}

/// Download, under `name`: in ASCII for old browsers, and whole in UTF-8 (RFC 6266).
fn disposition(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || " .-_()".contains(c) { c } else { '_' }).collect();
    // RFC 8187 leaves these out of what may stand unencoded.
    let full = percent_encode(name).replace('\'', "%27").replace('(', "%28").replace(')', "%29").replace('*', "%2A");
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{full}")
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Ipv4Addr = Ipv4Addr::LOCALHOST;
    const SOON: Duration = Duration::from_secs(20);

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-transfer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn limits() -> Limits { Limits { spare: 0, ..Limits::default() } }
    fn receive(dir: &Path, limits: Limits) -> Transfer { start(HOME, Job::Receive(dir.into()), limits).unwrap() }
    fn connect(t: &Transfer) -> TcpStream {
        let s = TcpStream::connect(&t.server.host).unwrap();
        s.set_read_timeout(Some(SOON)).unwrap();
        s
    }
    /// What the server answers to raw bytes; empty when it only closes.
    fn raw(t: &Transfer, bytes: &[u8]) -> String {
        let mut s = connect(t);
        // It may answer, or close, before it has read everything.
        let _ = s.write_all(bytes);
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }
    /// A request for `path` after the token.
    fn ask(t: &Transfer, method: &str, path: &str, headers: &str, body: &str) -> String {
        raw(t, format!("{method} /{}{path} HTTP/1.1\r\nHost: {}\r\n{headers}\r\n{body}", t.server.token, t.server.host).as_bytes())
    }
    fn upload(t: &Transfer, name: &str, body: &str) -> String {
        ask(t, "POST", "/upload", &format!("X-Name: {}\r\nContent-Length: {}\r\n", percent_encode(name), body.len()), body)
    }
    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        n.sort();
        n
    }
    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + SOON;
        while !f() { assert!(Instant::now() < end, "never: {what}"); std::thread::sleep(Duration::from_millis(5)) }
    }
    const GONE: &str = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n";
    const ELSE: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 9, 9, 9));

    #[test]
    fn only_the_right_host_token_path_and_method_get_anything() {
        let dir = temp("refuse");
        std::fs::write(dir.join("secret.txt"), "secret").unwrap();
        std::fs::write(dir.join("a.txt"), "chosen").unwrap();
        let t = start(HOME, Job::Send(vec![dir.join("a.txt"), dir.clone(), dir.join("gone")]), limits()).unwrap();
        assert_eq!((t.files, t.skipped), (1, 2), "a folder and a missing file are left out");
        let (token, host) = (t.server.token.clone(), t.server.host.clone());
        assert!(token.len() == 22 && t.url == format!("http://{host}/{token}"), "128 bits");
        let get = |path: &str, host: &str| raw(&t, format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes());
        let mut wrong = token.clone().into_bytes();
        wrong[21] = if wrong[21] == b'A' { b'Q' } else { b'A' };
        let wrong = String::from_utf8(wrong).unwrap();
        for path in ["/", "/favicon.ico", &format!("/{wrong}"), &format!("/{wrong}/0"), &format!("/{}", &token[..21]), &format!("/{token}x"), &format!("//{token}"), &format!("http://{host}/{token}"), "*"] {
            assert!(get(path, &host).starts_with(GONE), "{path}");
        }
        for h in ["evil.example", "localhost", "127.0.0.1", "", &format!("{host}."), &format!("{host}\r\nHost: {host}")] { assert!(get(&format!("/{token}"), h).starts_with(GONE), "{h}") }
        assert!(raw(&t, format!("GET /{token} HTTP/1.1\r\n\r\n").as_bytes()).starts_with(GONE), "no host");
        assert_eq!(t.status().client, None, "none of them is the phone");
        for path in ["/", "/1", "/00", "/+0", "/-1", "/0/", "/a.txt", "/../secret.txt", "/%2e%2e/secret.txt", "/0?x", "/18446744073709551616", "/upload", "/done"] {
            assert!(ask(&t, "GET", path, "", "").starts_with(GONE), "{path}");
        }
        for method in ["HEAD", "POST", "PUT", "OPTIONS", "DELETE", "TRACE", "get"] {
            for path in ["", "/0", "/upload", "/done"] { assert!(ask(&t, method, path, "", "").starts_with(GONE), "{method} {path}") }
        }
        for bytes in [&b"\r\n\r\n"[..], b"GET\r\n\r\n", b"\x16\x03\x01\x02\x00\r\n\r\n", b"GET / HTTP/2\r\n\r\n"] { assert!(raw(&t, bytes).starts_with(GONE)) }
        assert!(ask(&t, "GET", "", " folded: x\r\n", "").starts_with(GONE) && ask(&t, "GET", "", "no colon\r\n", "").starts_with(GONE));
        assert!(!ask(&t, "GET", "", &format!("X: {}\r\n", "x".repeat(HEAD)), "").contains("200 OK"), "a head too long");
        assert_eq!(t.status().client, None);

        let page = ask(&t, "GET", "", "", "");
        assert!(page.starts_with("HTTP/1.1 200 OK") && page.contains("a.txt") && !page.contains("secret") && !page.contains(dir.to_str().unwrap()));
        let file = ask(&t, "GET", "/0", "", "");
        assert!(file.ends_with("\r\n\r\nchosen"));
        for answer in [&page, &file, &get("/", &host)] {
            for header in ["Connection: close", "Cache-Control: no-store", "Referrer-Policy: no-referrer", "X-Content-Type-Options: nosniff", "Content-Security-Policy: default-src 'none';"] { assert!(answer.contains(header), "{header}") }
            assert!(!answer.contains("Access-Control") && !answer.contains("unsafe"));
        }
        assert!(start(HOME, Job::Send(vec![dir.clone()]), limits()).is_err(), "nothing but folders opens no port");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_first_device_is_the_only_one() {
        let dir = temp("bind");
        let t = receive(&dir, limits());
        // The phone's scanner, browser and download manager all come from its address.
        for _ in 0..3 { assert!(ask(&t, "GET", "", "", "").contains("200 OK")) }
        assert_eq!(t.status().client, Some(IpAddr::V4(HOME)));
        assert!(!t.server.claim(ELSE), "a second device with the link");
        let s = connect(&t);
        assert!(t.server.admit(&s, ELSE).is_none(), "isn't even read");
        assert!(upload(&t, "a.txt", "a").contains("200 OK"), "and takes nothing from the first");

        let t = receive(&dir, limits());
        assert!(t.server.claim(ELSE));
        assert_eq!(ask(&t, "GET", "", "", ""), "", "now this one is the second");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_comes_whole_in_parts_and_only_while_it_is_one() {
        let dir = temp("send");
        let (name, shy) = ("Ünï \"q\" <b>'.txt", dir.join("later"));
        // Windows takes no quotes or angle brackets in a name.
        let name = if cfg!(windows) { "Ünï 'q'.txt" } else { name };
        std::fs::write(dir.join(name), "0123456789").unwrap();
        std::fs::write(&shy, "x").unwrap();
        std::fs::write(dir.join("empty"), "").unwrap();
        let t = start(HOME, Job::Send(vec![dir.join(name), shy.clone(), dir.join("empty")]), Limits { linger: Duration::from_millis(300), ..limits() }).unwrap();
        let page = ask(&t, "GET", "", "", "");
        assert!(!page.contains("<b>") && page.contains(&escape(name)), "{page}");
        let get = |headers: &str| ask(&t, "GET", "/0", headers, "");
        let part = get("Range: bytes=0-1\r\n");
        assert!(part.starts_with("HTTP/1.1 206") && part.contains("Content-Range: bytes 0-1/10\r\n") && part.ends_with("\r\n\r\n01"));
        assert!(get("Range: bytes=-3\r\n").ends_with("\r\n\r\n789") && get("Range: bytes=8-99\r\n").ends_with("\r\n\r\n89"));
        assert_eq!(t.status().done, 0, "parts of it are not all of it");
        let etag = part.split("ETag: ").nth(1).unwrap().split("\r\n").next().unwrap();
        assert!(get(&format!("Range: bytes=5-\r\nIf-Range: {etag}\r\n")).ends_with("\r\n\r\n56789"));
        assert!(get("Range: bytes=5-\r\nIf-Range: \"other\"\r\n").ends_with("\r\n\r\n0123456789"), "a changed file starts over");
        assert!(get("Range: bytes=10-\r\n").starts_with("HTTP/1.1 416"));
        for odd in ["bytes=5-2", "bytes=a-", "bytes=0-1,4-5", "lines=1-2", "bytes=-", "bytes=+1-2"] { assert!(get(&format!("Range: {odd}\r\n")).starts_with("HTTP/1.1 200"), "{odd}") }
        let whole = get("");
        assert!(whole.contains("Content-Length: 10\r\n") && whole.contains("Content-Type: application/octet-stream\r\n"));
        assert!(whole.contains("Content-Disposition: attachment; filename=\"_n_ ") && whole.contains("; filename*=UTF-8''%C3%9Cn%C3%AF%20%"), "{whole}");

        // Swapped since for a link to a file not chosen, then for a folder.
        std::fs::remove_file(&shy).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", &shy).unwrap();
            assert!(ask(&t, "GET", "/1", "", "").starts_with(GONE));
            std::fs::remove_file(&shy).unwrap();
            // Opening a pipe would wait for a writer.
            let pipe = std::ffi::CString::new(shy.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
            assert!(ask(&t, "GET", "/1", "", "").starts_with(GONE));
            std::fs::remove_file(&shy).unwrap();
        }
        std::fs::create_dir(&shy).unwrap();
        assert!(ask(&t, "GET", "/1", "", "").starts_with(GONE));
        std::fs::remove_dir(&shy).unwrap();
        std::fs::write(&shy, "back").unwrap();
        assert!(ask(&t, "GET", "/1", "", "").ends_with("back"));
        assert_eq!((t.status().done, t.status().end), (2, None));
        assert!(t.status().left > Duration::from_secs(200));
        assert!(ask(&t, "GET", "/2", "", "").contains("Content-Length: 0\r\n"));
        until("the time left says so", || t.status().left < Duration::from_secs(1));
        until("it ends by itself once all are sent", || t.status().end == Some(End::Done));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn uploads_land_whole_under_safe_names_and_never_over_a_file() {
        let dir = temp("receive").join("Ripple");
        let t = receive(&dir, limits());
        std::fs::write(dir.join("photo.jpg"), "mine").unwrap();
        assert!(upload(&t, "photo.jpg", "new").contains("200 OK") && upload(&t, "photo.jpg", "newer").contains("200 OK"));
        assert!(upload(&t, "../../evil.sh", "x").contains("200 OK") && upload(&t, "", "").contains("200 OK"));
        assert_eq!(names(&dir), ["evil.sh", "file", "photo 2.jpg", "photo 3.jpg", "photo.jpg"]);
        assert_eq!(std::fs::read_to_string(dir.join("photo.jpg")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(dir.join("photo 3.jpg")).unwrap(), "newer");
        assert_eq!(names(dir.parent().unwrap()), ["Ripple"], "nothing left the folder");
        assert_eq!(t.received(), ["photo 2.jpg", "photo 3.jpg", "evil.sh", "file"].map(|n| dir.join(n)));
        assert!(t.received().is_empty() && t.status().done == 4);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("evil.sh")).unwrap().permissions()) & 0o111, 0, "nothing received can run");

        // A size that is missing, odd, repeated or chunked.
        for headers in ["", "Content-Length: -1\r\n", "Content-Length: +1\r\n", "Content-Length: 1\r\nContent-Length: 2\r\n", "Content-Length: 99999999999999999999\r\n", "Transfer-Encoding: chunked\r\n", "Transfer-Encoding: chunked\r\nContent-Length: 1\r\n"] {
            assert!(ask(&t, "POST", "/upload", &format!("X-Name: a\r\n{headers}"), "1").starts_with("HTTP/1.1 400"), "{headers}");
        }
        assert!(ask(&t, "POST", "/upload", "Content-Length: 1\r\n", "1").starts_with("HTTP/1.1 400"), "no name");
        // Bytes past the size aren't the file's, nor another request.
        assert!(ask(&t, "POST", "/upload", "X-Name: cut\r\nContent-Length: 2\r\n", "okPOST /x HTTP/1.1\r\n\r\n").matches("HTTP/1.1").count() == 1);
        assert_eq!(std::fs::read_to_string(dir.join("cut")).unwrap(), "ok");
        // curl waits to be told to go on.
        assert!(ask(&t, "POST", "/upload", "X-Name: e\r\nContent-Length: 1\r\nExpect: 100-continue\r\n", "e").starts_with("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK"));

        // Hung up halfway: nothing stays.
        let before = names(&dir);
        let mut s = connect(&t);
        s.write_all(format!("POST /{}/upload HTTP/1.1\r\nHost: {}\r\nX-Name: half\r\nContent-Length: 100\r\n\r\nhalf", t.server.token, t.server.host).as_bytes()).unwrap();
        until("it is being written, hidden", || names(&dir).len() == before.len() + 1 && t.status().progress.is_some());
        assert!(names(&dir)[0].starts_with(PART.0) && t.status().progress == Some(0.04));
        drop(s);
        until("the half is gone", || names(&dir) == before);
        assert_eq!(t.status().progress, None);

        assert!(ask(&t, "POST", "/done", "Content-Length: 0\r\n", "").contains("200 OK"));
        until("it is over", || t.status().end == Some(End::Done));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn uploads_stop_at_every_limit() {
        let dir = temp("limits");
        let t = receive(&dir, Limits { file: 5, total: 8, files: 3, ..limits() });
        assert!(upload(&t, "big", "123456").starts_with("HTTP/1.1 413"));
        assert!(upload(&t, "a", "12345").contains("200 OK"));
        assert!(upload(&t, "b", "1234").starts_with("HTTP/1.1 413"), "9 of 8 in all");
        assert!(upload(&t, "c", "1").contains("200 OK") && upload(&t, "d", "1").contains("200 OK"));
        assert!(upload(&t, "e", "1").starts_with("HTTP/1.1 413"), "a fourth file");
        assert_eq!(names(&dir), ["a", "c", "d"]);
        // What is still on its way counts too.
        let t = receive(&dir, Limits { total: 8, ..limits() });
        let mut s = connect(&t);
        s.write_all(format!("POST /{}/upload HTTP/1.1\r\nHost: {}\r\nX-Name: slow\r\nContent-Length: 7\r\n\r\n", t.server.token, t.server.host).as_bytes()).unwrap();
        until("it has begun", || !t.server.live().uploads.is_empty());
        assert!(upload(&t, "f", "12").starts_with("HTTP/1.1 413"));
        let t = receive(&dir, Limits { spare: u64::MAX, ..limits() });
        assert!(upload(&t, "g", "1").starts_with("HTTP/1.1 507"), "a full disk");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn slow_silent_and_many_connections_are_cut_off() {
        let dir = temp("slow");
        let t = receive(&dir, Limits { head: Duration::from_millis(400), stall: Duration::from_millis(400), ..limits() });
        // One byte now and then doesn't buy time.
        let (mut s, began) = (connect(&t), Instant::now());
        while s.write_all(b"G").is_ok() && !t.server.live().connections.is_empty() | (began.elapsed() < Duration::from_millis(200)) {
            assert!(began.elapsed() < SOON, "a trickle held on");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut s = connect(&t);
        s.write_all(format!("POST /{}/upload HTTP/1.1\r\nHost: {}\r\nX-Name: x\r\nContent-Length: 9\r\n\r\nx", t.server.token, t.server.host).as_bytes()).unwrap();
        assert!({ let mut out = String::new(); let _ = s.read_to_string(&mut out); out.starts_with("HTTP/1.1 500") }, "a body that stalls");
        assert!(names(&dir).is_empty());

        let t = receive(&dir, limits());
        let idle: Vec<TcpStream> = (0..PER_ADDRESS).map(|_| connect(&t)).collect();
        until("all are in", || t.server.live().connections.len() == PER_ADDRESS);
        assert_eq!(ask(&t, "GET", "", "", ""), "", "one too many is closed");
        drop(idle);
        until("their places are free", || t.server.live().connections.is_empty());
        assert!(ask(&t, "GET", "", "", "").contains("200 OK"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn it_expires_and_every_end_closes_the_port() {
        let dir = temp("end");
        let closed = |t: &mut Transfer| {
            assert!(t.wait_closed(SOON), "a thread stayed");
            assert!(TcpStream::connect(&t.server.host).is_err(), "the port stayed open");
            assert_eq!(Arc::strong_count(&t.server), 1);
        };
        let quick = Duration::from_millis(300);
        let mut t = receive(&dir, Limits { idle: quick, ..limits() });
        // A stranger's requests don't keep it open.
        until("it expires", || { raw(&t, b"GET / HTTP/1.1\r\n\r\n"); t.status().end.is_some() });
        assert_eq!(t.status().end, Some(End::Expired));
        closed(&mut t);
        // Nor does the phone, past the cap.
        let mut t = receive(&dir, Limits { cap: quick, ..limits() });
        until("it reaches the cap", || { ask(&t, "GET", "", "", ""); t.status().end.is_some() });
        closed(&mut t);

        // Cancelled with an upload halfway, a connection that says nothing, and a download nobody reads.
        let mut t = receive(&dir, limits());
        let mut s = connect(&t);
        s.write_all(format!("POST /{}/upload HTTP/1.1\r\nHost: {}\r\nX-Name: x\r\nContent-Length: 9\r\n\r\nx", t.server.token, t.server.host).as_bytes()).unwrap();
        let _silent = connect(&t);
        until("both are in", || names(&dir).len() == 1 && t.server.live().connections.len() == 2);
        t.stop(End::Cancelled);
        closed(&mut t);
        assert!(names(&dir).is_empty() && t.received().is_empty());
        std::fs::File::create(dir.join("big")).unwrap().set_len(50_000_000).unwrap();
        let mut t = start(HOME, Job::Send(vec![dir.join("big")]), limits()).unwrap();
        let mut s = connect(&t);
        s.write_all(format!("GET /{}/0 HTTP/1.1\r\nHost: {}\r\n\r\n", t.server.token, t.server.host).as_bytes()).unwrap();
        until("it is under way", || t.status().progress.is_some());
        t.stop(End::Cancelled);
        closed(&mut t);
        assert_eq!(t.status().done, 0);

        // Dropping it is enough; what a killed Ripple left is cleared by the next.
        std::fs::write(dir.join(".ripple-x.part"), "half").unwrap();
        let t = receive(&dir, limits());
        assert_eq!(names(&dir), ["big"]);
        let server = t.server.clone();
        drop(t);
        until("the thread lets go", || Arc::strong_count(&server) == 1);
        assert!(TcpStream::connect(&server.host).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_from_the_phone_are_made_safe() {
        for (from, to) in [
            ("IMG 1.jpg", "IMG 1.jpg"), ("Zoë 日本語 🎉.png", "Zoë 日本語 🎉.png"),
            ("../../etc/passwd", "passwd"), ("C:\\Windows\\win.ini", "win.ini"), ("a/", "file"), ("..", "file"), ("", "file"), (" . ", "file"),
            (".bashrc", "bashrc"), ("..\u{200b}.x", "x"), ("a.txt. . ", "a.txt"), ("a\0b\r\nc\u{7f}.txt", "abc.txt"),
            ("photo\u{202e}gpj.exe", "photogpj.exe"), ("a\u{2066}b\u{feff}", "ab"), ("file.txt:evil.exe", "file.txt_evil.exe"), ("a<b>|?*\".c", "a_b_____.c"),
            ("CON", "_CON"), ("nul.txt", "_nul.txt"), ("Com1.tar.gz", "_Com1.tar.gz"), ("LPT¹", "_LPT¹"), ("aux .c", "_aux .c"), ("CONIN$", "_CONIN$"), ("console.txt", "console.txt"), ("COM10", "COM10"),
        ] { assert_eq!(safe_name(from), to, "{from:?}") }
        let long = safe_name(&format!("{}.jpeg", "é".repeat(400)));
        assert!(long.len() <= 200 && long.ends_with("é.jpeg"));
        assert!(safe_name(&format!("a.{}", "b".repeat(400))).len() <= 200);
        let long = safe_name(&format!("{} . .{}", "a".repeat(194), "b".repeat(90)));
        assert!(!long.ends_with(['.', ' ']), "{long}");
    }
}
