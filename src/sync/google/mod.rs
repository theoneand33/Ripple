//! Desktop OAuth grants are independent for Tasks and Drive. No listener survives sign-in.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::url::{percent_encode, query_param, random_bytes};

const CLIENT_ID: &str = "REPLACE_WITH_RIPPLE_DESKTOP_CLIENT_ID";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const USER: &str = "https://openidconnect.googleapis.com/v1/userinfo";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Service { Tasks, Drive }

impl Service {
    fn scope(self) -> &'static str {
        match self {
            Self::Tasks => "https://www.googleapis.com/auth/tasks",
            Self::Drive => "https://www.googleapis.com/auth/drive.file",
        }
    }

    pub fn label(self) -> &'static str {
        match self { Self::Tasks => "Google Tasks", Self::Drive => "Google Drive" }
    }
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopClient {
    pub id: String,
    pub secret: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Google {
    pub service: Service,
    pub subject: String,
    pub email: String,
    client: DesktopClient,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    refresh: String,
    #[serde(skip)]
    access: Access,
    #[serde(default)]
    pub folder: String,
    // Older preferences could retain a folder from a different desktop client.
    #[serde(default)]
    pub folder_verified: bool,
    #[serde(default)]
    pub list: String,
}

// Shared by worker snapshots. Expiry and renewal are not preference changes.
#[derive(Clone, Default)]
struct Access(Arc<Mutex<Option<(Instant, String)>>>);
impl PartialEq for Access { fn eq(&self, _: &Self) -> bool { true } }
impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("Access") }
}

fn form(fields: &[(&str, &str)]) -> String {
    fields.iter().map(|(key, value)| format!("{key}={}", percent_encode(value))).collect::<Vec<_>>().join("&")
}

fn agent() -> ureq::Agent {
    crate::net::config().max_redirects(0).timeout_global(Some(Duration::from_secs(60))).build().into()
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key].as_str().filter(|s| !s.is_empty()).ok_or_else(|| format!("Google omitted {key}"))
}

fn response(mut res: ureq::http::Response<ureq::Body>) -> Result<Value, String> {
    match res.status().as_u16() {
        200..=299 => {
            let body = res.body_mut().with_config().limit(32 << 20).read_to_string().map_err(|e| e.to_string())?;
            serde_json::from_str(&body).map_err(|_| "Google sent an unreadable response".into())
        }
        401 | 403 => Err("Google refused the sign-in or required permission".into()),
        n => Err(format!("Google answered {n}")),
    }
}

impl DesktopClient {
    fn exchange(&self, url: &str, fields: &[(&str, &str)]) -> Result<Value, String> {
        let mut data = fields.to_vec();
        data.push(("client_id", &self.id));
        if !self.secret.is_empty() { data.push(("client_secret", &self.secret)) }
        let res = agent().post(url).header("content-type", "application/x-www-form-urlencoded")
            .send(form(&data)).map_err(|_| "Could not reach Google sign-in")?;
        if res.status().as_u16() == 400 { return Err("Google refused the sign-in. Check the desktop client and sign in again.".into()) }
        response(res)
    }

    pub fn sign_in(mut self, service: Service) -> Result<Google, String> {
        if self.id.is_empty() { self.id = CLIENT_ID.into() }
        if self.id.starts_with("REPLACE_") { return Err("Enter your Google desktop client ID and secret under Advanced.".into()) }
        self.authorize(service, TOKEN, USER, crate::system::open_external)
    }

    fn authorize(self, service: Service, token: &str, user: &str, open: impl FnOnce(&str)) -> Result<Google, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let redirect = format!("http://{}/", listener.local_addr().map_err(|e| e.to_string())?);
        let verifier = URL_SAFE_NO_PAD.encode(random_bytes::<32>()?);
        let state = URL_SAFE_NO_PAD.encode(random_bytes::<24>()?);
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let query = form(&[
            ("client_id", &self.id), ("redirect_uri", &redirect), ("response_type", "code"),
            ("scope", &format!("openid email {}", service.scope())), ("access_type", "offline"),
            ("prompt", "consent select_account"), ("state", &state),
            ("code_challenge", &challenge), ("code_challenge_method", "S256"),
        ]);
        open(&format!("https://accounts.google.com/o/oauth2/v2/auth?{query}"));
        let code = callback(listener, &state)?;
        let grant = self.exchange(token, &[("grant_type", "authorization_code"), ("code", &code),
            ("redirect_uri", &redirect), ("code_verifier", &verifier)])?;
        if !field(&grant, "scope")?.split_whitespace().any(|s| s == service.scope()) {
            return Err(format!("Allow {} access and sign in again", service.label()))
        }
        let access = field(&grant, "access_token")?;
        let profile = response(agent().get(user).header("authorization", format!("Bearer {access}"))
            .call().map_err(|_| "Could not read the Google account")?)?;
        let account = Google {
            client: self, subject: field(&profile, "sub")?.into(), email: field(&profile, "email")?.into(),
            service, refresh: field(&grant, "refresh_token")?.into(), access: Default::default(),
            folder: String::new(), folder_verified: false, list: String::new(),
        };
        account.cache(&grant)?;
        Ok(account)
    }
}

fn callback(listener: TcpListener, state: &str) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + Duration::from_secs(300);
    while Instant::now() < until {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            // TcpListener has no portable accept timeout. Bound the wait if the browser closes.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => { std::thread::sleep(Duration::from_millis(75)); continue }
            Err(e) => return Err(e.to_string()),
        };
        // Accepted sockets can inherit the listener's nonblocking mode on Windows.
        stream.set_nonblocking(false).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(3))).map_err(|e| e.to_string())?;
        let mut line = String::new();
        if BufReader::new((&stream).take(16384)).read_line(&mut line).is_err() { continue }
        let Some(path) = line.strip_prefix("GET /?").and_then(|l| l.split_whitespace().next()) else { continue };
        let url = format!("?{path}");
        if query_param(&url, "state").as_deref() != Some(state) { continue }
        let code = query_param(&url, "code").filter(|s| !s.is_empty());
        let message = if code.is_some() { "Return to Ripple to finish signing in." } else { "Google sign-in cancelled." };
        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{message}");
        return code.ok_or_else(|| "Google sign-in cancelled".into())
    }
    Err("Google sign-in timed out".into())
}

impl Google {
    pub fn example(service: Service) -> Self {
        Self { service, email: "alex@example.com".into(), subject: "scene".into(), client: Default::default(),
            refresh: String::new(), access: Default::default(), folder: String::new(), folder_verified: false, list: String::new() }
    }

    // drive.file scopes the folder and its file IDs to the desktop client.
    pub fn identity(&self) -> String {
        match self.service {
            Service::Drive => format!("google:{}:{}", self.subject, self.client.id),
            Service::Tasks => format!("google:{}", self.subject),
        }
    }

    pub fn connected(&self) -> bool { !self.refresh.is_empty() }

    pub fn redact(&mut self) {
        self.refresh.clear();
        self.client.secret.clear();
        self.access = Default::default();
    }

    fn cache(&self, grant: &Value) -> Result<String, String> {
        let token = field(grant, "access_token")?.to_owned();
        let seconds = grant["expires_in"].as_u64().unwrap_or(0).min(86400).saturating_sub(60);
        *self.access.0.lock().unwrap() = Some((Instant::now() + Duration::from_secs(seconds), token.clone()));
        Ok(token)
    }

    fn bearer(&self, url: &str) -> Result<String, String> {
        if let Some((expiry, token)) = &*self.access.0.lock().unwrap() && Instant::now() < *expiry {
            return Ok(token.clone())
        }
        self.cache(&self.client.exchange(url, &[("grant_type", "refresh_token"), ("refresh_token", &self.refresh)])?)
    }
}

mod tasks;
mod drive;

struct Api<'a> {
    account: &'a Google,
    base: &'a str,
    token: &'a str,
    agent: ureq::Agent,
}

impl<'a> Api<'a> {
    fn new(account: &'a Google, base: &'a str, token: &'a str) -> Self {
        Self { account, base, token, agent: agent() }
    }

    fn request(&self, method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<ureq::http::Response<ureq::Body>, String> {
        let send = || {
            let access = self.account.bearer(self.token)?;
            let mut request = ureq::http::Request::builder().method(method).uri(url).header("authorization", format!("Bearer {access}"));
            for (k, v) in headers { request = request.header(*k, *v) }
            let request = request.body(body).map_err(|_| "Invalid Google request")?;
            self.agent.run(request).map_err(|_| "Could not reach Google".to_string())
        };
        let res = send()?;
        // A token can expire early. A rejected request made no changes and is safe to repeat once.
        if res.status().as_u16() == 401 {
            self.account.access.0.lock().unwrap().take();
            return send()
        }
        Ok(res)
    }

    fn json(&self, method: &str, path: &str, body: &Value, etag: Option<&str>) -> Result<Value, String> {
        let mut headers = vec![("content-type", "application/json")];
        if let Some(tag) = etag { headers.push(("if-match", tag)) }
        let data = if body.is_null() { String::new() } else { body.to_string() };
        let res = self.request(method, &format!("{}{path}", self.base), &headers, data.as_bytes())?;
        response(res)
    }

    fn pages(&self, path: &str, key: &str) -> Result<Vec<Value>, String> {
        let mut next = path.to_owned();
        let mut rows = Vec::new();
        loop {
            let page = self.json("GET", &next, &Value::Null, None)?;
            // An absent collection means empty. An invalid one must never be merged as deletions.
            if page["incompleteSearch"] == true { return Err("Google Drive returned an incomplete listing".into()) }
            if !page.is_object() { return Err("Invalid Google listing".into()) }
            if let Some(items) = page.get(key) {
                rows.extend_from_slice(items.as_array().ok_or("Invalid Google listing")?);
            }
            let Some(token) = page["nextPageToken"].as_str().filter(|s| !s.is_empty()) else { break };
            next = format!("{path}&pageToken={}", percent_encode(token));
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests;
