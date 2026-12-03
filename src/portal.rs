//! xdg-desktop-portal's Screenshot interface, which the colour picker and screen capture share.
//! Blocks until the desktop answers; call it off the UI thread.

use std::collections::HashMap;
use std::time::Duration;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

/// Calls `method` on `org.freedesktop.portal.Screenshot` and waits up to `limit` for the
/// user: its results, or None when they cancel or don't answer in time.
pub fn screenshot(method: &str, mut options: HashMap<&str, Value<'_>>, limit: Duration) -> zbus::Result<Option<HashMap<String, OwnedValue>>> {
    let conn = zbus::blocking::Connection::session()?;
    // Listen on the request's path before asking, so a quick answer isn't missed.
    // A new token per request, so an answer to one given up on never answers the next.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = format!("ripple_{}_{}_{n}", method.to_lowercase(), std::process::id());
    let sender = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let request = |path: String| -> zbus::Result<zbus::blocking::Proxy<'static>> {
        zbus::blocking::proxy::Builder::new(&conn)
            .destination("org.freedesktop.portal.Desktop")?
            .path(path)?
            .interface("org.freedesktop.portal.Request")?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
    };
    let expected = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let mut responses = request(expected.clone())?.receive_signal("Response")?;
    options.insert("handle_token", Value::from(token.clone()));
    let handle: OwnedObjectPath = conn
        .call_method(Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop", Some("org.freedesktop.portal.Screenshot"), method, &("", options))?
        .body().deserialize()?;
    // Portals older than handle_token answer on a path of their own.
    if handle.as_str() != expected { responses = request(handle.to_string())?.receive_signal("Response")? }
    // The iterator has no timeout: wait on a thread, and on giving up close the connection,
    // which ends the iterator and so the thread.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(responses.next()); });
    let answer = match rx.recv_timeout(limit) {
        Ok(Some(answer)) => answer,
        _ => { let _ = conn.close(); return Ok(None) }
    };
    let (code, results): (u32, HashMap<String, OwnedValue>) = answer.body().deserialize()?;
    Ok((code == 0).then_some(results))
}
