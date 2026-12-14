//! Infer calls from the app using an input. A mic test can look like a call.
//! Only process and device metadata are needed. No audio, window titles or meeting names.

/// An app the user can be in a call with. In order of likelihood: when a meeting app and a browser
/// record at once, the call is the meeting app's.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum App {
    Teams,
    Zoom,
    Slack,
    FaceTime,
    Discord,
    /// Google Meet and any other meeting in a web page.
    Browser,
}

impl App {
    pub fn name(self) -> &'static str {
        match self {
            App::Teams => "Microsoft Teams",
            App::Zoom => "Zoom",
            App::Slack => "Slack",
            App::FaceTime => "FaceTime",
            App::Discord => "Discord",
            App::Browser => "Browser",
        }
    }

    /// The call app a process is, from its executable's path or name as the OS gives it; None for
    /// any other app. A macOS helper counts as the app bundle it sits in.
    pub fn of(process: &str) -> Option<App> {
        let lower = process.to_lowercase().replace('\\', "/");
        let parts: Vec<&str> = lower.split('/').filter(|p| !p.is_empty()).collect();
        // Bundles outermost first, then the executable: folders named like an app say nothing.
        parts.iter().filter_map(|p| p.strip_suffix(".app")).chain(parts.last().copied()).find_map(by_name)
    }
}

/// The app an executable or bundle name (lower case) belongs to.
fn by_name(name: &str) -> Option<App> {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    const BROWSERS: [&str; 18] = ["chrome", "chromium", "chromium-browser", "google-chrome", "firefox", "firefox-bin", "firefox-esr", "msedge",
        "brave", "brave-browser", "vivaldi", "vivaldi-bin", "opera", "safari", "librewolf", "floorp", "zen", "arc"];
    const BROWSER_PREFIXES: [&str; 4] = ["google chrome", "microsoft edge", "brave browser", "firefox"];
    Some(match name {
        "zoom" | "zoom.us" | "zoom workplace" | "zoomhost" | "cpthost" => App::Zoom,
        "ms-teams" | "msteams" | "teams" | "teams-for-linux" => App::Teams,
        n if n.starts_with("microsoft teams") => App::Teams,
        n if n == "slack" || n.starts_with("slack helper") => App::Slack,
        // FaceTime's audio runs in the AV conference daemon.
        "facetime" | "avconferenced" => App::FaceTime,
        n if n.starts_with("discord") || n == "vesktop" || n == "webcord" => App::Discord,
        // Safari records in WebKit's GPU process.
        "com.apple.webkit.gpu" => App::Browser,
        n if BROWSERS.contains(&n) || BROWSER_PREFIXES.iter().any(|p| n.starts_with(p)) => App::Browser,
        _ => return None,
    })
}

/// Attribute WebView2's recording to its host, using one process snapshot (pid, parent, exe).
/// Other recorders keep their own identity: a browser launched by Teams is still a browser.
#[cfg(any(windows, test))]
pub fn recording_process(mut pid: u32, processes: &[(u32, u32, String)]) -> Option<&str> {
    // At most one visit per snapshot entry; a recycled PID can make the parent chain cyclic.
    for _ in processes {
        let (_, parent, name) = processes.iter().find(|(id, _, _)| *id == pid)?;
        if !name.eq_ignore_ascii_case("msedgewebview2.exe") { return Some(name) }
        pid = *parent;
    }
    None
}

/// Prefer a desktop meeting over a browser. Don't guess which microphone to mute when an app uses several.
pub fn detect(recording: &[crate::system::Recorder]) -> Option<(App, Option<&str>)> {
    let apps = recording.iter().filter_map(|(name, id)| Some((App::of(name)?, id.as_deref())));
    let (app, input) = apps.clone().min_by_key(|&(app, _)| app)?;
    let unique = apps.filter(|&(a, _)| a == app).all(|(_, id)| id == input);
    Some((app, input.filter(|_| unique)))
}

/// A click can land after the call ended or changed inputs between polls.
pub fn set_muted(app: App, id: &str, muted: bool) -> Option<bool> {
    let (_, recording) = crate::system::microphone(true);
    let recording = recording?;
    if detect(&recording) != Some((app, Some(id))) { return None }
    crate::audio::mic_muted(id, Some(muted))
}

/// A call's length as the Island shows it: "4:05", "1:02:03".
pub fn duration(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_os_names_its_call_apps() {
        for (process, app) in [
            ("zoom", Some(App::Zoom)),
            ("C:\\Users\\a\\AppData\\Roaming\\Zoom\\bin\\Zoom.exe", Some(App::Zoom)),
            ("/Applications/zoom.us.app/Contents/MacOS/zoom.us", Some(App::Zoom)),
            ("C:\\Program Files\\WindowsApps\\MSTeams_x64\\ms-teams.exe", Some(App::Teams)),
            ("/Applications/Microsoft Teams.app/Contents/Helpers/Microsoft Teams WebView.app/Contents/MacOS/x", Some(App::Teams)),
            ("teams-for-linux", Some(App::Teams)),
            ("slack", Some(App::Slack)),
            ("/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper", Some(App::Slack)),
            ("/usr/libexec/avconferenced", Some(App::FaceTime)),
            ("Discord.exe", Some(App::Discord)),
            ("chrome", Some(App::Browser)),
            ("/Applications/Google Chrome.app/Contents/Frameworks/x/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper", Some(App::Browser)),
            ("C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe", Some(App::Browser)),
            ("/System/Library/Frameworks/WebKit.framework/Versions/A/XPCServices/com.apple.WebKit.GPU.xpc/Contents/MacOS/com.apple.WebKit.GPU", Some(App::Browser)),
            ("Firefox", Some(App::Browser)),
            ("obs", None),
            ("/home/teams/bin/audacity", None),
            ("", None),
        ] {
            assert_eq!(App::of(process), app, "{process}");
        }
    }

    #[test]
    fn a_meeting_app_wins_over_a_browser_and_other_recorders_are_no_call() {
        let apps = |names: &[&str]| names.iter().enumerate().map(|(i, n)| (n.to_string(), Some(i.to_string()))).collect::<Vec<_>>();
        assert_eq!(detect(&apps(&["firefox", "zoom"])), Some((App::Zoom, Some("1"))));
        assert_eq!(detect(&apps(&["zoom", "zoom"])), Some((App::Zoom, None)));
        assert_eq!(detect(&apps(&["obs", "audacity"])), None);
        assert_eq!(detect(&[]), None);
    }

    #[test]
    fn webview_recording_belongs_to_its_host_without_reclassifying_other_processes() {
        let processes = [
            (1, 0, "ms-teams.exe".into()),
            (2, 1, "msedgewebview2.exe".into()),
            (3, 2, "MSEdgeWebView2.exe".into()),
            (4, 1, "chrome.exe".into()),
            (5, 1, "audacity.exe".into()),
            (6, 5, "msedgewebview2.exe".into()),
        ];
        for (pid, expected) in [(1, Some(App::Teams)), (3, Some(App::Teams)), (4, Some(App::Browser)), (5, None), (6, None)] {
            let recorder = recording_process(pid, &processes).unwrap();
            let recording = vec![(recorder.to_owned(), Some("mic".into()))];
            assert_eq!(detect(&recording), expected.map(|app| (app, Some("mic"))), "pid {pid}");
        }
        assert_eq!(recording_process(99, &processes), None);
        assert_eq!(recording_process(1, &[(1, 99, "msedgewebview2.exe".into())]), None, "missing host");
        assert_eq!(recording_process(1, &[(1, 2, "msedgewebview2.exe".into()), (2, 1, "msedgewebview2.exe".into())]), None, "recycled parent PID");
    }

    #[test]
    fn durations_show_hours_only_once_there_are_some() {
        assert_eq!((duration(0.0), duration(245.9), duration(3723.0), duration(-3.0)), ("0:00".into(), "4:05".into(), "1:02:03".into(), "0:00".into()));
    }

    // Run the actual poll and click paths against pactl in a child with an isolated PATH.
    #[cfg(target_os = "linux")]
    #[test]
    fn mute_follows_the_recording_input() {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};
        if std::env::var_os("RIPPLE_CALL_FIXTURE").is_some() {
            assert_eq!(std::env::var_os("PATH").unwrap(), std::env::current_dir().unwrap().as_os_str());
            assert!(std::path::Path::new("pactl").is_file());
            let (active, apps) = crate::system::microphone(true);
            assert!(active);
            assert_eq!(detect(&apps.unwrap()), Some((App::Zoom, Some("42"))));
            assert_eq!(crate::audio::mic_muted("42", None), Some(false));
            assert_eq!(set_muted(App::Zoom, "42", true), Some(true));
            assert_eq!(set_muted(App::Slack, "42", false), None);
            assert_eq!(set_muted(App::Zoom, "12", false), None);
            assert_eq!(crate::audio::mic_muted("42", None), Some(true));
            assert_eq!(set_muted(App::Zoom, "42", false), Some(false));
            // A failed enumeration keeps no call conclusion; a successful empty one ends it.
            fs::write("recorders", "failed").unwrap();
            assert_eq!(crate::system::microphone(true), (true, None), "fallback still reports mic use");
            assert_eq!(set_muted(App::Zoom, "42", true), None, "unknown input cannot be muted");
            assert_eq!(crate::audio::mic_muted("42", None), Some(false));
            fs::write("recorders", "empty").unwrap();
            assert_eq!(crate::system::microphone(true), (false, Some(vec![])));
            return
        }
        let dir = std::env::temp_dir().join(format!("ripple-call-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        std::os::unix::fs::symlink("/usr/bin/env", dir.join("env")).unwrap();
        let pactl = dir.join("pactl");
        fs::write(&pactl, r#"#!/bin/sh
if [ -f recorders ]; then
  read recording < recorders
  case "$*" in
    "-f json list source-outputs")
      case "$recording" in failed) exit 1 ;; empty) echo '[]'; exit 0 ;; esac ;;
    "list short source-outputs") echo '7 42 zoom'; exit 0 ;;
  esac
fi
case "$*" in
  "-f json list sources") echo '[{"index":42,"name":"headset"}]' ;;
  "-f json list source-outputs") echo '[{"source":42,"properties":{"application.process.binary":"zoom"}}]' ;;
  "set-source-mute 42 1") echo yes > state ;;
  "set-source-mute 42 0") echo no > state ;;
  "get-source-mute 42") read mute < state || mute=no; echo "Mute: $mute" ;;
  *) exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(&pactl, fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap()).current_dir(&dir)
            .env("PATH", &dir).env("RIPPLE_CALL_FIXTURE", "1")
            .args(["--exact", "calls::tests::mute_follows_the_recording_input"]).status().unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(status.success());
    }
}
