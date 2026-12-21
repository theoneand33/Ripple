//! Account selection belongs to the tab. Credentials belong to a stable account slot.
use std::sync::Arc;

use super::*;
use crate::config::Account;
use crate::sync::google::{Google, Service};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Target { Notes, Tasks, Calendar, Shelf }

impl Target {
    fn slot(self, cfg: &Config) -> usize {
        match self {
            Self::Notes => cfg.sync.notes.account,
            Self::Tasks => cfg.sync.tasks.account,
            Self::Calendar => cfg.sync.calendar.account,
            Self::Shelf => cfg.sync.shelf.account,
        }
    }

    fn select(self, cfg: &mut Config, slot: usize) {
        match self {
            Self::Notes => cfg.sync.notes.account = slot,
            Self::Tasks => cfg.sync.tasks.account = slot,
            Self::Calendar => cfg.sync.calendar.account = slot,
            Self::Shelf => cfg.sync.shelf.account = slot,
        }
    }

    fn service(self) -> Option<Service> {
        match self {
            Self::Tasks => Some(Service::Tasks),
            Self::Shelf => Some(Service::Drive),
            _ => None,
        }
    }

    pub(crate) fn connect(self, cfg: &mut Config, mut google: Google) {
        let slot = cfg.accounts.iter().position(|a| matches!(a, Account::Google(g) if g.subject == google.subject && g.service == google.service));
        let i = slot.unwrap_or(cfg.accounts.len());
        if let Some(Account::Google(old)) = cfg.accounts.get_mut(i) {
            if old.identity() == google.identity() {
                google.folder = old.folder.clone();
                google.folder_verified = old.folder_verified;
            }
            google.list = old.list.clone();
            *old = google;
        } else {
            cfg.accounts.push(Account::Google(google));
        }
        self.select(cfg, i);
    }
}

pub(super) struct Editors {
    fields: Vec<[TextEdit; 6]>,
    client: TextEdit,
    secret: TextEdit,
    advanced: bool,
    pending: Option<Arc<()>>,
    error: Option<(Target, String)>,
}

impl Editors {
    pub(super) fn new(c: &Config) -> Self {
        let fields = c.accounts.iter().map(|a| {
            let mut edits = match a {
                Account::Nextcloud(n) => [&*n.url, &n.user, "", &n.list, &n.calendar, &n.shelf_folder],
                Account::Google(g) => ["", "", "", &*g.list, "", ""],
            }.map(TextEdit::new);
            edits[2] = TextEdit::new("").secure();
            edits
        }).collect();
        Self { fields, client: TextEdit::new(&c.google_client.id), secret: TextEdit::new("").secure(), advanced: false, pending: None, error: None }
    }
}

impl Settings {
    pub fn google_scene(&mut self, service: Service) {
        let (target, tab) = match service { Service::Tasks => (Target::Tasks, Tab::Tasks), Service::Drive => (Target::Shelf, Tab::Shelf) };
        self.page = Page::Tab(tab);
        target.connect(&mut self.cfg, Google::example(service));
        self.accounts = Editors::new(&self.cfg);
        self.accounts.advanced = true;
    }

    fn sign_in(&mut self, target: Target, service: Service) {
        let Some(handle) = self.me.clone() else { return };
        if self.accounts.pending.is_some() { return }
        // Switching accounts or importing settings drops this attempt. A late browser
        // callback must never finish a later sign-in, even to the same service.
        let attempt = Arc::downgrade(self.accounts.pending.insert(Arc::new(())));
        self.accounts.error = None;
        let client = self.cfg.google_client.clone();
        std::thread::spawn(move || {
            let result = client.clone().sign_in(service);
            handle.update(move |s, _| {
                if attempt.upgrade().is_none() { return }
                s.accounts.pending = None;
                if s.cfg.google_client != client { return }
                match result {
                    Err(e) => s.accounts.error = Some((target, e)),
                    Ok(g) => {
                        s.save(|c| target.connect(c, g));
                        s.accounts = Editors::new(&s.cfg);
                    }
                }
            });
        });
    }
}

pub(super) fn view(s: &Settings, k: &Kit, target: Target) -> El {
    let cfg = &s.cfg;
    let fg = cfg.text();
    let selected = target.slot(cfg);
    let hint = |label: &str| text(label).font(cfg.font(12.0, 400.0)).color(fg.alpha(0.7)).wrap();
    let mut rows = vec![];
    for (i, account) in cfg.accounts.iter().enumerate() {
        let name = match account {
            Account::Nextcloud(n) if n.enabled() => format!("Nextcloud · {}", n.account()),
            Account::Nextcloud(_) => format!("Nextcloud {}", i + 1),
            Account::Google(g) if Some(g.service) == target.service() => format!("{} · {}", g.service.label(), g.email),
            _ => continue,
        };
        rows.push(if selected == i {
            text(name).key(format!("active-{i}")).font(cfg.font(14.0, 600.0)).color(fg).wrap_anywhere()
        } else {
            row().key(format!("choose-{i}")).child(Button::new(name).variant(ButtonVariant::Ghost).on_press(move |s: &mut Settings| {
                s.accounts.pending = None;
                s.accounts.error = None;
                s.save(|c| target.select(c, i));
            }).build(k))
        });
    }
    let field = |j: usize, label: &str, placeholder: &str| {
        let input = TextInput::new(&s.accounts.fields[selected][j]).width(None).label(label).placeholder(placeholder);
        let input = if j == 2 { input.secure() } else { input };
        stacked(s, label, input.on_edit(move |s: &mut Settings| &mut s.accounts.fields[selected][j])
            .on_change(move |s: &mut Settings, _| {
                let value = s.accounts.fields[selected][j].text.clone();
                s.save(|c| match &mut c.accounts[selected] {
                    Account::Nextcloud(n) => {
                        let field = [&mut n.url, &mut n.user, &mut n.password, &mut n.list, &mut n.calendar, &mut n.shelf_folder];
                        *field[j] = if j == 2 { value } else { value.trim().into() };
                    }
                    Account::Google(g) => g.list = value.trim().into(),
                });
            }).build(k))
    };
    match cfg.accounts.get(selected) {
        Some(Account::Nextcloud(n)) => {
            rows.push(hint("Tabs using this account share these credentials. Create an app password in Nextcloud under Settings → Security.").key("nextcloud-help"));
            rows.push(field(0, "Nextcloud server", "https://cloud.example.com"));
            rows.push(field(1, "Nextcloud user", "User name"));
            rows.push(field(2, "Nextcloud app password", if n.password.is_empty() { "App password" } else { "Saved" }));
            match target {
                Target::Tasks => rows.push(field(3, "Nextcloud tasks list", "The first list with tasks")),
                Target::Calendar => rows.push(field(4, "Nextcloud calendar", "The first calendar with events")),
                Target::Shelf => rows.push(field(5, "Nextcloud Shelf folder", "Ripple Shelf")),
                Target::Notes => {}
            }
        }
        Some(Account::Google(g)) => {
            if !g.connected() { rows.push(hint("Sign in again to resume syncing.").key("reconnect")) }
            if target == Target::Tasks { rows.push(field(3, "Google Tasks list", "First task list")) }
            if target == Target::Shelf && let Some(store) = cfg.shelf_account().and_then(|a| a.file_store()) {
                let caps = store.file_caps();
                if caps.trash && caps.duplicate_names {
                    rows.push(hint("Ripple Shelf keeps duplicate names. Removing a synced file moves it to Drive’s trash.").key("drive-help"));
                }
            }
        }
        None => rows.push(hint("Choose an account to sync.").key("choose")),
    }
    if let Some(service) = target.service() {
        let label = format!("Connect {}", service.label());
        if s.accounts.pending.is_some() {
            rows.push(hint("Finish Google sign-in in your browser.").key("signing-in"));
        } else {
            rows.push(found(s, &label, row().key("connect-google").child(Button::new(label.clone()).variant(ButtonVariant::Contrast)
                .on_press(move |s: &mut Settings| s.sign_in(target, service)).build(k))));
        }
        if let Some((t, e)) = &s.accounts.error && *t == target { rows.push(hint(e).key("sign-in-error")) }
        rows.push(row().key("google-client").child(Button::new("Advanced · Google OAuth").variant(ButtonVariant::Ghost)
            .on_press(|s: &mut Settings| s.accounts.advanced = !s.accounts.advanced).build(k)));
        if s.accounts.advanced || s.found.borrow().is_some() {
            rows.push(stacked(s, "Google desktop client ID", TextInput::new(&s.accounts.client).width(None).label("Google desktop client ID")
                .placeholder("…apps.googleusercontent.com").binds(|s| &mut s.accounts.client, |c, v| c.google_client.id = v.trim().into()).build(k)));
            rows.push(stacked(s, "Desktop client secret", TextInput::new(&s.accounts.secret).width(None).secure().label("Desktop client secret")
                .placeholder(if cfg.google_client.secret.is_empty() { "Client secret" } else { "Saved" })
                .binds(|s| &mut s.accounts.secret, |c, v| c.google_client.secret = v.trim().into()).build(k)));
        }
    }
    rows.push(row().key("add-nextcloud").child(Button::new("Add Nextcloud account").variant(ButtonVariant::Ghost).on_press(move |s: &mut Settings| {
        s.save(|c| {
            let slot = c.accounts.len();
            c.accounts.push(Account::Nextcloud(Default::default()));
            target.select(c, slot);
        });
        s.accounts = Editors::new(&s.cfg);
    }).build(k)));
    section(s, "accounts", "Accounts", rows)
}
