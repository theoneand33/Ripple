//! One streamed answer from the AI provider set in Settings, for every tab that asks it: who the
//! request goes to, the thread it streams on, and what its failures say.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::island::Island;
use crate::net::{Finish, Service};

/// The provider set in Settings, or what it still needs there.
pub fn service(cfg: &Config) -> Result<Service, &'static str> {
    let provider = cfg.provider();
    let key = cfg.api_key().to_string();
    let url = cfg.ai_url();
    if key.is_empty() && !provider.key_hint.is_empty() { return Err("Enter your API key in settings") }
    if !key.is_empty() && !url.starts_with("https://") { return Err("Use an https:// Base URL with an API key") }
    let model = if cfg.ai_model.trim().is_empty() { provider.model.to_string() } else { cfg.ai_model.clone() };
    Ok(Service { url, model, key })
}

/// Who gets what is sent, for the user: the provider, and the server when the Base URL names another.
pub fn recipient(cfg: &Config) -> String {
    let (label, url) = (cfg.provider().label, cfg.ai_url());
    if url == cfg.provider().url { return label.into() }
    let server = crate::url::origin(&url);
    format!("{label} at {}", server.split_once("://").map_or(server, |(_, host)| host))
}

/// What a stream hands over, in order: pieces of text, then one end.
pub enum Event {
    Text(String),
    End(Result<Finish, String>),
}

/// An answer on its way. Dropping it stops the request, and nothing more of it is handed over.
pub struct Stream(Arc<AtomicBool>);

impl Drop for Stream {
    fn drop(&mut self) { self.0.store(true, Ordering::Relaxed) }
}

impl Island {
    /// Sends `question` to `service` under the system `prompt`, after the earlier (question, answer)
    /// pairs, and gives `on` the answer as it streams.
    pub fn stream_ai(&self, service: Service, prompt: String, history: Vec<(String, String)>, question: String, on: impl Fn(&mut Island, Event) + Clone + Send + 'static) -> Stream {
        let dropped = Arc::new(AtomicBool::new(false));
        let stream = Stream(dropped.clone());
        let Some(me) = self.me.clone() else { return stream };
        std::thread::spawn(move || run(&service, &prompt, &history, &question, &dropped, |event| {
            let (on, dropped) = (on.clone(), dropped.clone());
            // Looked at again on the UI thread, where streams are dropped: what was already queued goes too.
            me.update(move |s, _| if !dropped.load(Ordering::Relaxed) { on(s, event) });
        }));
        stream
    }
}

/// The request itself, until its end or until `dropped`.
fn run(service: &Service, prompt: &str, history: &[(String, String)], question: &str, dropped: &AtomicBool, send: impl Fn(Event)) {
    let result = crate::net::ask_ai(service, prompt, history, question, |text| {
        send(Event::Text(text.to_string()));
        !dropped.load(Ordering::Relaxed)
    });
    send(Event::End(match result {
        Ok(Some(finish)) => Ok(finish),
        Ok(None) => Err("No response received. Check your settings.".into()),
        Err(e) => Err(format!("Error: {e}")),
    }));
}

/// An event stream answering with `deltas`, then `finish` as the reason it ended.
#[cfg(test)]
pub fn test_answer(deltas: &[&str], finish: &str) -> crate::testserver::Response {
    use serde_json::json;
    let mut body: String = deltas.iter().map(|d| format!("data: {}\n\n", json!({ "choices": [{ "delta": { "content": d } }] }))).collect();
    body += &format!("data: {}\n\ndata: [DONE]\n\n", json!({ "choices": [{ "delta": {}, "finish_reason": finish }] }));
    crate::testserver::Response { status: 200, headers: vec![("content-type".into(), "text/event-stream".into())], body }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// What `run` hands over: the text, and how it ended.
    fn answer(url: String, dropped: bool) -> (String, Vec<Result<Finish, String>>) {
        let (text, ends) = (Mutex::new(String::new()), Mutex::new(Vec::new()));
        run(&Service { url, model: "m".into(), key: String::new() }, "p", &[], "q", &AtomicBool::new(dropped), |e| match e {
            Event::Text(t) => text.lock().unwrap().push_str(&t),
            Event::End(end) => ends.lock().unwrap().push(end),
        });
        (text.into_inner().unwrap(), ends.into_inner().unwrap())
    }

    #[test]
    fn an_answer_says_how_it_ended() {
        let base = crate::testserver::serve(|r| match r.path.split('/').nth(1) {
            Some("whole") => test_answer(&["Bon", "jour"], "stop"),
            Some("cut") => test_answer(&["Bon"], "length"),
            Some("none") => test_answer(&[], "stop"),
            _ => crate::testserver::Response { status: 429, headers: vec![], body: String::new() },
        });
        assert_eq!(answer(format!("{base}/whole"), false), ("Bonjour".into(), vec![Ok(Finish::Whole)]));
        assert_eq!(answer(format!("{base}/cut"), false), ("Bon".into(), vec![Ok(Finish::Cut)]));
        assert_eq!(answer(format!("{base}/none"), false).1, [Err("No response received. Check your settings.".into())]);
        assert_eq!(answer(format!("{base}/busy"), false).1, [Err("Error: API Error: 429 Too Many Requests".into())]);
        assert_eq!(answer(format!("{base}/whole"), true).0, "Bon", "a dropped stream is read no further");
    }

    #[test]
    fn a_service_needs_its_key_and_keeps_it_off_plain_http() {
        let mut cfg = Config::default();
        assert_eq!(service(&cfg), Err("Enter your API key in settings"));
        cfg.set_api_key(" gsk ");
        assert_eq!(service(&cfg).map(|s| (s.url, s.key)), Ok((cfg.provider().url.into(), "gsk".into())));
        assert_eq!(service(&Config { ai_url: "http://lan/v1".into(), ..cfg.clone() }), Err("Use an https:// Base URL with an API key"));
        assert_eq!(service(&Config { ai_provider: "ollama".into(), ..cfg }).map(|s| s.key), Ok(String::new()), "another provider's key stays here");
    }

    #[test]
    fn switching_providers_keeps_each_key_with_its_provider() {
        let mut cfg = serde_json::from_str::<Config>(r#"{"ai_provider":"openrouter","api_key":"dummy-router"}"#).unwrap().normalized();
        assert_eq!(service(&cfg).unwrap().key, "dummy-router");
        cfg.ai_provider = "groq".into();
        assert_eq!(service(&cfg), Err("Enter your API key in settings"));
        cfg.set_api_key("dummy-groq");
        let exported = crate::config::export(&cfg);
        assert!(!exported.contains(r#""api_key""#));
        let mut cfg = crate::config::import(&exported).unwrap();
        assert_eq!(service(&cfg).unwrap().key, "dummy-groq");
        cfg.set_api_key("");
        assert!(service(&cfg).is_err());
        cfg.ai_provider = "openrouter".into();
        assert_eq!(service(&cfg).unwrap().key, "dummy-router");
    }

    #[test]
    fn the_recipient_names_a_server_of_the_users_own() {
        let cfg = Config { ai_provider: "ollama".into(), ..Config::default() };
        assert_eq!(recipient(&cfg), "Ollama");
        assert_eq!(recipient(&Config { ai_url: "http://gpu-box:11434/v1/".into(), ..cfg }), "Ollama at gpu-box:11434");
    }
}
