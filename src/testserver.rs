//! A local HTTP server for tests: each connection is one request, answered by a handler.
//! `GET /ws...` upgrades to a WebSocket handled by `on_ws`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;

pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

pub struct Response<Body = String> {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

pub fn json(status: u16, body: serde_json::Value) -> Response {
    Response { status, headers: vec![("content-type".into(), "application/json".into())], body: body.to_string() }
}

type Handler = dyn Fn(&Request) -> Response<Vec<u8>> + Send + Sync;
type WsHandler = dyn Fn(&str) -> String + Send + Sync;

/// Serves until the test process ends; returns `http://127.0.0.1:<port>`.
pub fn serve(handler: impl Fn(&Request) -> Response + Send + Sync + 'static) -> String { serve_ws(handler, |_| String::new()) }

/// `serve`, for bodies that aren't text.
pub fn serve_bytes(handler: impl Fn(&Request) -> Response<Vec<u8>> + Send + Sync + 'static) -> String { listen(Arc::new(handler), Arc::new(|_: &str| String::new())) }

/// `serve`, with `on_ws` answering each text message on `/ws`.
pub fn serve_ws(handler: impl Fn(&Request) -> Response + Send + Sync + 'static, on_ws: impl Fn(&str) -> String + Send + Sync + 'static) -> String {
    listen(Arc::new(move |r: &Request| { let Response { status, headers, body } = handler(r); Response { status, headers, body: body.into_bytes() } }), Arc::new(on_ws))
}

fn listen(handler: Arc<Handler>, on_ws: Arc<WsHandler>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (handler, on_ws) = (handler.clone(), on_ws.clone());
            std::thread::spawn(move || connection(stream, &*handler, &*on_ws));
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn connection(stream: TcpStream, handler: &Handler, on_ws: &WsHandler) {
    let mut peek = [0u8; 8];
    if stream.peek(&mut peek).is_ok() && peek.starts_with(b"GET /ws") {
        let Ok(mut ws) = tungstenite::accept(stream) else { return };
        while let Ok(msg) = ws.read() {
            if let tungstenite::Message::Text(text) = msg {
                let _ = ws.send(tungstenite::Message::text(on_ws(text.as_str())));
            }
        }
        return;
    }
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() { return }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or_default().to_string(), parts.next().unwrap_or_default().to_string());
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).is_err() || h.trim().is_empty() { break }
        if let Some((k, v)) = h.trim_end().split_once(':') { headers.push((k.trim().to_string(), v.trim().to_string())) }
    }
    let len = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0; len];
    let _ = reader.read_exact(&mut body);
    let request = Request { method, path, headers, body: String::from_utf8_lossy(&body).into_owned() };
    let response = handler(&request);
    let mut out = format!("HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n", response.status, response.body.len());
    for (k, v) in &response.headers { out.push_str(&format!("{k}: {v}\r\n")) }
    out.push_str("\r\n");
    let mut stream = reader.into_inner();
    let _ = stream.write_all(&[out.as_bytes(), &response.body].concat());
}

/// A Google desktop grant and resource server. The first bearer only works for userinfo,
/// forcing a refresh on the first API call. No request leaves the test listener.
pub mod google {
    use super::*;
    use std::sync::Mutex;
    use serde_json::{Value, json};
    use crate::url::query_param;

    #[derive(Default)]
    pub struct State {
        pub challenge: String,
        pub scope: String,
        pub refreshes: usize,
        pub tasks: Vec<Value>,
        pub conflict: bool,
        pub files: Vec<Value>,
        pub contents: std::collections::HashMap<String, String>,
        pub trashed: Vec<String>,
        pub chunks: Vec<String>,
        pub failed_chunks: usize,
        pub folder_error: Option<String>,
        pub folder_created: bool,
    }

    pub fn start() -> (String, Arc<Mutex<State>>) {
        let state = Arc::new(Mutex::new(State::default()));
        let server = state.clone();
        let base = serve(move |r| server.lock().unwrap().handle(r));
        (base, state)
    }

    impl State {
        fn handle(&mut self, r: &Request) -> Response {
            use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
            use sha2::{Digest, Sha256};
            let path = r.path.split('?').next().unwrap();
            let param = |key| query_param(&format!("?{}", r.body), key).unwrap_or_default();
            if path == "/token" && r.method == "POST" && param("client_id") == "desktop" && param("client_secret") == "client-secret" {
                if param("grant_type") == "authorization_code" && param("code") == "good" &&
                    URL_SAFE_NO_PAD.encode(Sha256::digest(param("code_verifier"))) == self.challenge {
                    return json(200, json!({"refresh_token":"refresh-private","access_token":"first-private","expires_in":3600,"scope":self.scope}))
                }
                if param("grant_type") == "refresh_token" && param("refresh_token") == "refresh-private" {
                    self.refreshes += 1;
                    return json(200, json!({"access_token":"fresh-private","expires_in":3600}))
                }
                return json(400, Value::Null)
            }
            if path == "/userinfo" && r.header("authorization") == Some("Bearer first-private") {
                return json(200, json!({"sub":"123","email":"ripple@example.test"}))
            }
            if r.header("authorization") != Some("Bearer fresh-private") { return json(401, Value::Null) }
            let body = || serde_json::from_str::<Value>(&r.body).unwrap_or_default();
            let query = |key| query_param(&r.path, key).unwrap_or_default();
            match (&*r.method, path) {
                ("GET", "/users/@me/lists") if query("pageToken") == "next +" => json(200, json!({"items":[{"id":"work","title":"Work"}]})),
                ("GET", "/users/@me/lists") => json(200, json!({"items":[{"id":"other","title":"Other"}],"nextPageToken":"next +"})),
                ("GET", "/lists/work/tasks") if query("showCompleted") == "false" => {
                    let open = self.tasks.iter().filter(|v| v["status"] != "completed").collect::<Vec<_>>();
                    json(200, json!({"items":open}))
                }
                ("POST", "/lists/work/tasks") => {
                    let mut row = body();
                    row["id"] = json!(format!("new{}", self.tasks.len()));
                    row["etag"] = json!("created");
                    self.tasks.push(row.clone());
                    json(200, row)
                }
                ("PATCH", path) if path.starts_with("/lists/work/tasks/") => {
                    let id = path.rsplit('/').next().unwrap();
                    let Some(row) = self.tasks.iter_mut().find(|v| v["id"] == id) else { return json(404, Value::Null) };
                    if self.conflict || r.header("if-match") != row["etag"].as_str() { return json(412, Value::Null) }
                    for (key, value) in body().as_object().unwrap() { row[key] = value.clone() }
                    row["etag"] = json!("changed");
                    json(200, row.clone())
                }
                ("GET", "/drive/v3/files") if query("q").contains("appProperties") => json(200, json!({"files":[]})),
                ("POST", "/drive/v3/files") if body()["name"] == "Ripple Shelf" => {
                    self.folder_created = true;
                    json(200, json!({"id":"shelf"}))
                }
                ("GET", "/drive/v3/files/legacy") if self.folder_error.is_some() =>
                    json(403, json!({"error":{"errors":[{"reason":self.folder_error}]}})),
                ("GET", "/drive/v3/files/shelf") => json(200, json!({"id":"shelf","trashed":false,"mimeType":"application/vnd.google-apps.folder"})),
                ("GET", "/drive/v3/files") if query("q").contains("'shelf' in parents") && query("fields").contains("md5Checksum") => {
                    json(200, json!({"files":self.files}))
                }
                ("GET", path) if query("alt") == "media" => {
                    let id = path.rsplit('/').next().unwrap();
                    if let Some(data) = self.contents.get(id) { Response { status: 200, headers: vec![], body: data.clone() } }
                    else { json(404, Value::Null) }
                }
                ("PATCH", path) if path.starts_with("/drive/v3/files/") && body()["trashed"] == true => {
                    let id = path.rsplit('/').next().unwrap();
                    self.trashed.push(id.into());
                    self.files.retain(|v| v["id"] != id);
                    json(200, json!({"id":id}))
                }
                ("POST" | "PATCH", path) if path.starts_with("/upload/drive/v3/files") && query("uploadType") == "multipart" => {
                    let Some(boundary) = r.header("content-type").and_then(|s| s.split_once("boundary=")).map(|(_, b)| format!("--{b}")) else { return json(400, Value::Null) };
                    let parts = r.body.split(&boundary).collect::<Vec<_>>();
                    let content = |i: usize| parts[i].split_once("\r\n\r\n").unwrap().1.strip_suffix("\r\n").unwrap();
                    let meta: Value = serde_json::from_str(content(1)).unwrap();
                    let id = if r.method == "PATCH" { path.rsplit('/').next().unwrap().to_string() }
                        else if meta["parents"] == json!(["shelf"]) { format!("uploaded{}", self.contents.len()) }
                        else { return json(400, Value::Null) };
                    let data = content(2);
                    self.contents.insert(id.clone(), data.into());
                    let file = json!({"id":id,"name":meta["name"],"size":data.len().to_string(),"md5Checksum":format!("hash-{data}")});
                    if let Some(old) = self.files.iter_mut().find(|v| v["id"] == id) {
                        old["md5Checksum"] = file["md5Checksum"].clone();
                        old["size"] = file["size"].clone();
                    } else { self.files.push(file.clone()) }
                    json(200, file)
                }
                ("POST", "/upload/drive/v3/files") if query("uploadType") == "resumable" => {
                    let mut res = json(200, Value::Null);
                    res.headers.push(("location".into(), format!("http://{}/session", r.header("host").unwrap())));
                    res
                }
                ("PUT", "/session") => {
                    self.chunks.push(r.header("content-range").unwrap_or_default().into());
                    if r.body.is_empty() { return json(308, Value::Null) }
                    if self.failed_chunks > 0 {
                        self.failed_chunks -= 1;
                        return json(503, Value::Null)
                    }
                    if r.header("content-range").is_some_and(|range| range.starts_with("bytes 0-")) {
                        return Response { status: 308, headers: vec![("range".into(), "bytes=0-2097151".into())], body: String::new() }
                    }
                    if r.body.len() != 4194304 || !r.body.starts_with("resume") { return json(400, Value::Null) }
                    json(200, json!({"id":"large","md5Checksum":"large-hash"}))
                }
                _ => json(404, Value::Null),
            }
        }
    }
}
