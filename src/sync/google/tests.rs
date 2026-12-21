use super::*;
use crate::config::{self, Account, Config, Item};
use crate::sync::{Kind, apply, remove};
use crate::task::Task;
use crate::testserver::google::{State, start};
use serde_json::json;
use std::fs;

fn login(service: Service) -> (Google, String, Arc<Mutex<State>>) {
    let (base, server) = start();
    let client = DesktopClient { id: "desktop".into(), secret: "client-secret".into() };
    let mut google = client.authorize(service, &format!("{base}/token"), &format!("{base}/userinfo"), |auth| {
        let param = |k| query_param(auth, k).unwrap();
        assert_eq!(param("code_challenge_method"), "S256");
        assert_eq!(param("access_type"), "offline");
        assert_eq!(param("scope"), format!("openid email {}", service.scope()));
        let mut fake = server.lock().unwrap();
        fake.challenge = param("code_challenge");
        fake.scope = param("scope");
        let redirect = param("redirect_uri");
        let host = redirect.strip_prefix("http://127.0.0.1:").unwrap().trim_end_matches('/');
        for (state, code) in [("wrong".to_string(), "bad"), (param("state"), "good")] {
            let mut stream = std::net::TcpStream::connect(format!("127.0.0.1:{host}")).unwrap();
            write!(stream, "GET /?code={code}&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        }
    }).unwrap();
    assert_eq!(google.email, "ripple@example.test");
    google.list = "Work".into();
    (google, base, server)
}

#[test]
fn oauth_refresh_is_cached_and_only_preferences_keep_the_grant() {
    let (g, base, server) = login(Service::Tasks);
    let mut cfg = Config { google_client: g.client.clone(), ..Default::default() };
    cfg.accounts.push(Account::Google(g.clone()));
    cfg.sync.tasks.account = 1;
    let token = format!("{base}/token");
    let api = Api::new(&g, &base, &token);
    for _ in 0..2 {
        assert_eq!(api.tasks(&[], &[], (2026,1,1)).error, None);
    }
    assert_eq!(server.lock().unwrap().refreshes, 1);
    let prefs = serde_json::to_string(&cfg).unwrap();
    assert!(prefs.contains("refresh-private") && !prefs.contains(r#""fresh-private""#) && !prefs.contains("first-private"));
    let export = config::export(&cfg);
    assert!(!export.contains("private") && !export.contains("client-secret"));
    let restored = config::import(&export).unwrap();
    assert!(!Kind::Tasks.account(&restored).unwrap().enabled());
}

#[test]
fn tasks_merge_edits_preserve_notes_and_complete_the_previous_repeat() {
    let (g, base, server) = login(Service::Tasks);
    let token = format!("{base}/token");
    let api = Api::new(&g, &base, &token);
    let today = (2026,1,1);
    server.lock().unwrap().tasks.push(json!({"id":"one","title":"Bins","due":"2026-01-01T00:00:00Z","etag":"original",
        "notes":"Keep this\nRipple: call Joe\nRipple: !! 17:00 every:week"}));
    let mut cfg = Config { tasks: vec![Item::new("! Local due:2026-02-28T12:30 every:month@31")], ..Default::default() };
    let sync = |cfg: &mut Config| {
        let (items, pending) = Kind::Tasks.lists(cfg);
        let out = api.tasks(items, pending, today);
        assert_eq!(out.error, None);
        apply(items, pending, out);
    };
    sync(&mut cfg);
    assert_eq!(cfg.tasks[1].text, "!! Bins due:2026-01-01T17:00 every:week");
    assert_eq!(server.lock().unwrap().tasks[1]["notes"], "Ripple: ! 12:30 every:month@31");
    cfg.tasks[1].text = "!!! Bins due:2026-01-01T18:00 every:week".into();
    server.lock().unwrap().conflict = true;
    let failed = api.tasks(&cfg.tasks, &[], today);
    assert_eq!(failed.error.as_deref(), Some("Google answered 412"));
    assert!(failed.server.is_none());
    server.lock().unwrap().conflict = false;
    sync(&mut cfg);
    assert_eq!(server.lock().unwrap().tasks[0]["notes"], "Keep this\nRipple: call Joe\nRipple: !!! 18:00 every:week");
    server.lock().unwrap().tasks[1]["title"] = json!("Renamed");
    sync(&mut cfg);
    assert_eq!(cfg.tasks[0].text, "! Renamed due:2026-02-28T12:30 every:month@31");
    let key = cfg.tasks[1].key;
    let (_, task) = remove(&mut cfg, Kind::Tasks, key).unwrap();
    cfg.tasks.push(Item::new(Task::parse(&task.text, today).next(today).unwrap().to_string()));
    sync(&mut cfg);
    assert!(cfg.sync.tasks.pending.is_empty());
    assert_eq!(cfg.tasks[1].text, "!!! Bins due:2026-01-08T18:00 every:week");
    assert_eq!(server.lock().unwrap().tasks[0]["status"], "completed");
    assert_eq!(server.lock().unwrap().tasks[2]["notes"], "Ripple: !!! 18:00 every:week");
    server.lock().unwrap().tasks[1]["status"] = json!("completed");
    sync(&mut cfg);
    assert_eq!(cfg.tasks.len(), 1);
}

#[test]
fn drive_pairs_duplicate_names_by_id_skips_docs_and_trashes_only_the_removed_copy() {
    let (mut g, base, server) = login(Service::Drive);
    let token = format!("{base}/token");
    let dir = std::env::temp_dir().join(format!("ripple-drive-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let local = dir.join("mine.txt");
    fs::write(&local, "upload").unwrap();
    let cache = dir.join("cache");
    {
        let mut fake = server.lock().unwrap();
        for id in ["one", "two"] {
            fake.files.push(json!({"id":id,"name":"same.txt","size":"3","md5Checksum":id}));
            fake.contents.insert(id.into(), id.into());
        }
        fake.files.push(json!({"id":"doc","name":"Doc","mimeType":"application/vnd.google-apps.document"}));
    }
    let first = Api::new(&g, &base, &token).files(std::slice::from_ref(&local), &[], &cache);
    assert_eq!(first.error, None);
    assert!(server.lock().unwrap().folder_created);
    g.folder = first.folder_id.unwrap();
    assert_eq!(g.folder, "shelf");
    let api = Api::new(&g, &base, &token);
    let records = first.synced.unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(first.downloaded.len(), 2);
    let a = &first.downloaded[0];
    let b = &first.downloaded[1];
    assert_ne!(a, b);
    assert_eq!(fs::read_to_string(a).unwrap(), "one");
    assert_eq!(fs::read_to_string(b).unwrap(), "two");
    {
        let mut fake = server.lock().unwrap();
        assert_eq!(fake.contents[&records[0].id], "upload");
        fake.files[1]["md5Checksum"] = json!("new");
        fake.contents.insert("two".into(), "TWO".into());
    }
    fs::write(&local, "updated").unwrap();
    let keep = [local.clone(), b.clone()];
    let second = api.files(&keep, &records, &cache);
    assert_eq!(second.error, None);
    assert_eq!(server.lock().unwrap().trashed, ["one"]);
    assert_eq!(fs::read_to_string(b).unwrap(), "TWO");
    assert_eq!(server.lock().unwrap().contents[&records[0].id], "updated");
    server.lock().unwrap().files.retain(|v| v["id"] != "two");
    let third = api.files(&keep, &second.synced.unwrap(), &cache);
    assert_eq!(third.error, None);
    assert_eq!(third.gone, [b.clone()]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn drive_resumes_at_the_byte_acknowledged_by_the_server() {
    let (g, base, server) = login(Service::Drive);
    let token = format!("{base}/token");
    let dir = std::env::temp_dir().join(format!("ripple-resume-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut data = vec![b'x'; 6 << 20];
    data[2097152..2097158].copy_from_slice(b"resume");
    let file = dir.join("large");
    fs::write(&file, data).unwrap();
    let out = Api::new(&g, &base, &token).files(&[file], &[], &dir);
    assert_eq!(out.error, None);
    assert_eq!(out.synced.unwrap()[0].id, "large");
    assert_eq!(server.lock().unwrap().chunks, ["bytes 0-4194303/6291456","bytes 2097152-6291455/6291456"]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn replacing_a_removed_shelf_file_never_readopts_the_trashed_id() {
    let (mut g, base, server) = login(Service::Drive);
    let token = format!("{base}/token");
    let dir = std::env::temp_dir().join(format!("ripple-replace-{}", std::process::id()));
    let original = dir.join("a/photo");
    let replacement = dir.join("b/photo");
    for file in [&original, &replacement] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "identical").unwrap();
    }
    let first = Api::new(&g, &base, &token).files(&[original], &[], &dir);
    g.folder = first.folder_id.unwrap();
    let records = first.synced.unwrap();
    let id = records[0].id.clone();
    let second = Api::new(&g, &base, &token).files(&[replacement], &records, &dir);
    assert_eq!(second.error, None);
    assert_eq!(server.lock().unwrap().trashed, [id.clone()]);
    let paired = second.synced.unwrap();
    assert_eq!(paired.len(), 1);
    assert_ne!(paired[0].id, id);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn drive_reconnect_keeps_the_folder_only_for_the_same_client() {
    let (g, base, server) = login(Service::Drive);
    let mut cfg = Config::default();
    let mut old = g.clone();
    old.client.id = "previous".into();
    let same = old.clone();
    old.folder = "private".into();
    cfg.sync.shelf.synced_with = format!("google:{}", old.subject);
    cfg.accounts.push(Account::Google(old));
    cfg = cfg.normalized();
    let slots = cfg.accounts.len();
    let shelf = crate::settings::Target::Shelf;
    shelf.connect(&mut cfg, same);
    let Some(Account::Google(saved)) = cfg.shelf_account() else { panic!() };
    assert_eq!(saved.folder, "private");
    assert_eq!(cfg.shelf_account().unwrap().identity(), cfg.sync.shelf.synced_with);

    shelf.connect(&mut cfg, g);
    assert_eq!(cfg.accounts.len(), slots);
    let Some(Account::Google(saved)) = cfg.shelf_account() else { panic!() };
    let out = Api::new(saved, &base, &format!("{base}/token")).files(&[], &[], &std::env::temp_dir());
    assert_eq!(out.error, None);
    assert_eq!(out.folder_id.as_deref(), Some("shelf"));
    assert!(server.lock().unwrap().folder_created);
    assert_ne!(cfg.shelf_account().unwrap().identity(), cfg.sync.shelf.synced_with);
}

#[test]
fn drive_restarts_once_when_the_first_chunk_never_arrived() {
    let (g, base, server) = login(Service::Drive);
    let token = format!("{base}/token");
    let api = Api::new(&g, &base, &token);
    let dir = std::env::temp_dir().join(format!("ripple-restart-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut data = vec![b'x'; 6 << 20];
    data[2097152..2097158].copy_from_slice(b"resume");
    let files = [dir.join("large")];
    fs::write(&files[0], data).unwrap();
    server.lock().unwrap().failed_chunks = 1;
    let out = api.files(&files, &[], &dir);
    assert_eq!(out.error, None);
    assert_eq!(out.synced.unwrap()[0].id, "large");
    let first = "bytes 0-4194303/6291456";
    let status = "bytes */6291456";
    {
        let mut fake = server.lock().unwrap();
        assert_eq!(fake.chunks, [first, status, first, "bytes 2097152-6291455/6291456"]);
        fake.chunks.clear();
        fake.failed_chunks = 2;
    }
    let stalled = api.files(&files, &[], &dir);
    assert_eq!(stalled.error.as_deref(), Some("Google Drive upload stalled"));
    assert_eq!(server.lock().unwrap().chunks, [first, status, first, status]);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn drive_upgrade_recovers_an_inaccessible_legacy_folder_without_removing_local_files() {
    let (mut g, base, server) = login(Service::Drive);
    let dir = std::env::temp_dir().join(format!("ripple-upgrade-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("local");
    fs::write(&file, "keep").unwrap();
    let mut cfg = Config::default();
    g.folder = "private".into();
    cfg.sync.shelf.synced_with = format!("google:{}", g.subject);
    cfg.sync.shelf.record.push(config::ShelfSynced { id: "private-file".into(), path: file.clone(), ..Default::default() });
    cfg.sync.shelf.account = cfg.accounts.len();
    cfg.accounts.push(Account::Google(g));
    let cfg = cfg.normalized();
    let Some(Account::Google(saved)) = cfg.shelf_account() else { panic!() };
    let out = Api::new(saved, &base, &format!("{base}/token")).files(&[file], &cfg.sync.shelf.record, &dir);
    assert_eq!(out.error, None);
    assert_eq!(out.folder_id.as_deref(), Some("shelf"));
    assert!(out.gone.is_empty());
    let synced = out.synced.unwrap();
    assert_eq!(synced.len(), 1);
    assert_eq!(server.lock().unwrap().contents[&synced[0].id], "keep");

    let mut verified = saved.clone();
    verified.folder_verified = true;
    let lost = Api::new(&verified, &base, &format!("{base}/token")).files(&[], &[], &dir);
    assert_eq!(lost.error.as_deref(), Some("Google answered 404"));
    assert!(lost.synced.is_none());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn drive_only_recovers_a_legacy_403_for_missing_app_access() {
    let (mut g, base, server) = login(Service::Drive);
    g.folder = "legacy".into();
    let token = format!("{base}/token");
    for (verified, reason, recover) in [
        (false, "domainPolicy", false),
        (true, "appNotAuthorizedToFile", false),
        (false, "appNotAuthorizedToFile", true),
    ] {
        g.folder_verified = verified;
        server.lock().unwrap().folder_error = Some(reason.into());
        let out = Api::new(&g, &base, &token).files(&[], &[], &std::env::temp_dir());
        assert_eq!(out.error.is_none(), recover, "{reason}, verified={verified}");
        assert_eq!(server.lock().unwrap().folder_created, recover);
    }
}
