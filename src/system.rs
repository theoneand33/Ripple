//! What Ripple asks the OS: now playing, battery, camera and microphone use,
//! CPU, memory, disk and network load, launching apps and links. Everything here blocks, so callers run it off the UI thread.

use std::ffi::OsString;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::command::tokenize_args;
use crate::config::QuickApp;
use crate::desktop::{self, Switch};

/// `WAYLAND_DISPLAY` as Ripple was started with it; set only in a Wayland session.
static WAYLAND_DISPLAY: OnceLock<OsString> = OnceLock::new();

/// Records the Wayland session, if any. With `xwayland`, Ripple's own windows go on XWayland:
/// `WAYLAND_DISPLAY` is unset for them, and apps Ripple starts still get it.
///
/// # Safety
/// With `xwayland`, no other thread may be running, as for `std::env::remove_var`.
#[cfg(target_os = "linux")]
pub unsafe fn note_wayland(xwayland: bool) {
    let Some(display) = std::env::var_os("WAYLAND_DISPLAY") else { return };
    let _ = WAYLAND_DISPLAY.set(display);
    // SAFETY: the caller guarantees no other thread runs.
    if xwayland { unsafe { std::env::remove_var("WAYLAND_DISPLAY") } }
}

/// The session is Wayland: XWayland's active window doesn't follow native Wayland windows.
#[cfg(target_os = "linux")]
pub fn wayland_session() -> bool { WAYLAND_DISPLAY.get().is_some() }

/// No console flashes up for a child process.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    if let Some(display) = WAYLAND_DISPLAY.get() { cmd.env("WAYLAND_DISPLAY", display); }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, CREATE_NO_WINDOW);
    cmd
}

/// A status tool that runs longer than this is killed, so a hung one can't stall its poller.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Trimmed stdout, or None when the program is missing, failed or ran past `TIMEOUT`.
pub(crate) fn output(program: &str, args: &[&str]) -> Option<String> {
    command_output(command(program).args(args), TIMEOUT)
}

/// Trimmed stdout with a caller-supplied deadline, including reading the stdout pipe.
pub(crate) fn command_output(cmd: &mut Command, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // Read stdout on its own thread: a full pipe would otherwise block the child forever.
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || { let mut out = Vec::new(); let _ = stdout.read_to_end(&mut out); let _ = tx.send(out); });
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => { let _ = child.kill(); let _ = child.wait(); return None }
        }
    };
    // A process the child left behind can hold stdout open long after it exits: wait only until the same deadline.
    let out = rx.recv_timeout(timeout.saturating_sub(started.elapsed())).ok()?;
    status.success().then(|| String::from_utf8_lossy(&out).trim().to_string())
}

/// Starts a program Ripple doesn't wait for, in its own process group so it outlives Ripple.
fn spawn(mut cmd: Command) {
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | 0x0000_0200); // | CREATE_NEW_PROCESS_GROUP
    }
    match cmd.spawn() {
        // Reaps the child when it exits; otherwise it stays a zombie until Ripple quits.
        Ok(mut child) => { std::thread::spawn(move || { let _ = child.wait(); }); }
        Err(e) => eprintln!("Ripple: could not start {:?}: {e}", cmd.get_program()),
    }
}

/// Text inside a PowerShell single-quoted string: PowerShell ends one at any of these quotes.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn ps_quote(text: &str) -> String {
    text.chars().flat_map(|c| match c {
        '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => vec![c, c],
        c => vec![c],
    }).collect()
}

/// Runs each script it reads (one base64 UTF-16LE line) and answers with its output as one
/// base64 UTF-8 line. It quits when Ripple closes its stdin.
#[cfg(windows)]
const PS_SERVER: &str = r#"
while ($true) {
  $line = [Console]::In.ReadLine()
  if ($null -eq $line) { exit }
  $out = try {
    $script = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($line))
    (& ([scriptblock]::Create($script)) | ForEach-Object { "$_" }) -join "`n"
  } catch { '' }
  [Console]::Out.WriteLine([Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($out.Trim())))
  [Console]::Out.Flush()
}
"#;

#[cfg(windows)]
struct PsServer {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
}

#[cfg(windows)]
fn start_ps_server() -> Option<PsServer> {
    use std::io::BufRead;
    let mut child = command("powershell").args(["-NoProfile", "-EncodedCommand", &ps_encode(PS_SERVER)])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let (stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let (send, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) { if send.send(line).is_err() { break } });
    Some(PsServer { child, stdin, lines })
}

/// Runs a PowerShell script in one long-lived PowerShell: the pollers run several a second, and
/// starting a PowerShell for each costs a few hundred ms of CPU. Calls run one at a time, so slow
/// one-off scripts use their own process. Trimmed output, or "" on failure; a script that runs past
/// `TIMEOUT` (or a dead process) takes the process down, and the next call starts another.
#[cfg(windows)]
pub(crate) fn powershell(script: &str) -> String {
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    powershell_in(&SERVER, script)
}

#[cfg(windows)]
type PsSlot = std::sync::Mutex<Option<PsServer>>;

/// Now playing: WinRT calls that can hang get a process of their own, so a stuck
/// one doesn't hold up the camera, mic and Bluetooth pollers.
#[cfg(windows)]
fn powershell_media(script: &str) -> String {
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    powershell_in(&SERVER, script)
}

#[cfg(windows)]
fn powershell_in(slot: &PsSlot, script: &str) -> String {
    use base64::Engine;
    use std::io::Write;
    let mut server = slot.lock().unwrap_or_else(|e| e.into_inner());
    if server.is_none() { *server = start_ps_server() }
    let Some(ps) = server.as_mut() else { return String::new() };
    let answer = writeln!(ps.stdin, "{}", ps_encode(script)).and_then(|_| ps.stdin.flush()).ok()
        .and_then(|_| ps.lines.recv_timeout(TIMEOUT).ok())
        .and_then(|line| base64::engine::general_purpose::STANDARD.decode(line.trim()).ok());
    match answer {
        Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        None => {
            if let Some(mut ps) = server.take() { let _ = ps.child.kill(); let _ = ps.child.wait(); }
            String::new()
        }
    }
}

/// A script as `-EncodedCommand` takes it: base64 of its UTF-16LE.
#[cfg(windows)]
fn ps_encode(script: &str) -> String {
    use base64::Engine;
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

#[cfg(windows)]
fn start_process(target: &str) {
    let mut cmd = command("powershell");
    cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &format!("Start-Process '{}'", ps_quote(target))]);
    spawn(cmd);
}

// --- Now playing ---

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Track {
    pub name: String,
    pub artist: String,
    /// `https:`, `file:` or `data:` URL of the cover, when the player gives one.
    pub artwork_url: Option<String>,
    pub playing: bool,
    pub paused: bool,
    /// The app it plays in, which a cover press opens; empty when unknown.
    pub source: String,
    /// Position and length in whole seconds, when the player reports a length.
    pub progress: Option<(u32, u32)>,
    /// The player it plays in, as `media` and `media_control` name it: an MPRIS instance, an
    /// app's id. Never launched; empty when unknown.
    pub player: String,
    /// Every player playing, and this one, when that makes more than one: the Island offers a choice.
    pub players: Vec<String>,
}

impl Track {
    /// The player after this one in `players`, round to the first; None with no choice.
    pub fn next_player(&self) -> Option<&str> {
        let at = self.players.iter().position(|p| *p == self.player).map_or(0, |i| i + 1);
        self.players.get(at % self.players.len().max(1)).map(String::as_str)
    }
}

/// The players to choose between: those playing, and the one shown, in the order given; none
/// when that is only one.
fn choices<'a>(players: impl IntoIterator<Item = (&'a str, bool)>, shown: &str) -> Vec<String> {
    let list: Vec<String> = players.into_iter().filter(|(id, playing)| *playing || *id == shown).map(|(id, _)| id.to_string()).collect();
    if list.len() > 1 { list } else { Vec::new() }
}

/// A player's name to show, from its id: `spotify`, `chromium.instance42`, `Spotify.exe`,
/// `Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic`.
pub fn player_name(id: &str) -> String {
    let id = id.split('!').next().unwrap_or(id);
    let id = id.split(".instance").next().unwrap_or(id);
    let id = id.split('_').next().unwrap_or(id);
    let id = match id.len().checked_sub(4).and_then(|i| Some(i).zip(id.get(i..))) {
        Some((i, ext)) if i > 0 && ext.eq_ignore_ascii_case(".exe") => &id[..i],
        _ => id,
    };
    let id = id.rsplit('.').next().unwrap_or(id);
    let mut chars = id.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Position and length as the player gives them, in seconds, as `Track::progress`.
fn progress(position: Option<f64>, length: Option<f64>) -> Option<(u32, u32)> {
    let length = length.filter(|l| l.is_finite() && *l >= 1.0)?;
    let position = position.filter(|p| p.is_finite()).unwrap_or(0.0).clamp(0.0, length);
    Some((position as u32, length as u32))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
}

/// One `playerctl -a` line per player: `instance||status||title||artist||album||artUrl||position||length`.
const PLAYERCTL_FORMAT: &str = "{{playerInstance}}||{{status}}||{{title}}||{{artist}}||{{album}}||{{mpris:artUrl}}||{{position}}||{{mpris:length}}";

/// `playerctl -a` output for every player. One player that can't be reached (a browser tab or
/// KDE Connect device that just went away) makes `-a` exit 1 and stop, hiding the one that plays:
/// then ask each player alone.
#[cfg(target_os = "linux")]
fn playerctl_all() -> Option<String> {
    output("playerctl", &["-a", "metadata", "--format", PLAYERCTL_FORMAT]).or_else(|| {
        let lines: Vec<String> = output("playerctl", &["-l"])?.lines()
            .filter_map(|name| output("playerctl", &["-p", name.trim(), "metadata", "--format", PLAYERCTL_FORMAT]))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    })
}

/// The players with a title in `playerctl -a` output, each as its fields.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn players(out: &str) -> Vec<Vec<&str>> {
    out.lines().map(|l| l.split("||").collect::<Vec<_>>()).filter(|p| p.len() >= 5 && !p[2].trim().is_empty()).collect()
}

/// The player to show: `prefer` while it plays, or is paused with nothing else playing, else the first one playing, else
/// the first paused one, else any. `playerctl` alone takes the first player, often an idle tab.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn pick_player<'a>(players: &'a [Vec<&'a str>], prefer: &str) -> Option<&'a Vec<&'a str>> {
    let status = |want: &str| players.iter().find(|p| p[1].eq_ignore_ascii_case(want));
    let paused_alone = |p: &&Vec<&str>| p[1].eq_ignore_ascii_case("paused") && status("playing").is_none();
    players.iter().find(|p| !prefer.is_empty() && p[0] == prefer && (p[1].eq_ignore_ascii_case("playing") || paused_alone(p)))
        .or_else(|| status("playing")).or_else(|| status("paused")).or_else(|| players.first())
}

/// What plays now: in `prefer` (a `Track::player`) while it plays, or is paused with nothing else playing.
#[cfg(target_os = "linux")]
pub fn media(prefer: &str) -> Option<Track> {
    let out = playerctl_all()?;
    let all = players(&out);
    let p = pick_player(&all, prefer)?;
    let status = p[1].to_lowercase();
    let micros = |i: usize| p.get(i).and_then(|v| v.trim().parse::<f64>().ok()).map(|v| v / 1e6);
    Some(Track {
        name: p[2].into(),
        artist: p[3].into(),
        artwork_url: p.get(5).filter(|u| !u.is_empty()).map(|u| u.to_string()),
        playing: status == "playing",
        paused: status == "paused",
        // Not the MPRIS name: any bus client can claim one, and a cover press would launch it.
        source: String::new(),
        // playerctl reports microseconds.
        progress: progress(micros(6), micros(7)),
        player: p[0].into(),
        players: choices(all.iter().map(|q| (q[0], q[1].eq_ignore_ascii_case("playing"))), p[0]),
    })
}

/// AppleScript that sets `spotifyRunning` and `musicRunning`, leaving at most one true while
/// both run, and `spotifyState` and `musicState` then. `prefer` wins while it isn't stopped;
/// otherwise Music wins only while Spotify is not playing.
#[cfg(target_os = "macos")]
fn pick_player_script(prefer: &str) -> String {
    // A fixed word, never the caller's text: it is spliced into the script.
    let prefer = match prefer { "Spotify" => "Spotify", "Music" => "Music", _ => "" };
    format!(r#"
set spotifyState to ""
set musicState to ""
tell application "System Events"
    set spotifyRunning to (name of every process) contains "Spotify"
    set musicRunning to (name of every process) contains "Music"
end tell
if spotifyRunning and musicRunning then
    try
        tell application "Spotify" to set spotifyState to player state as string
        tell application "Music" to set musicState to player state as string
        if "{prefer}" is "Music" and (musicState is "playing" or (musicState is "paused" and spotifyState is not "playing")) then
            set spotifyRunning to false
        else if "{prefer}" is "Spotify" and (spotifyState is "playing" or (spotifyState is "paused" and musicState is not "playing")) then
            set musicRunning to false
        else if musicState is "playing" and spotifyState is not "playing" then
            set spotifyRunning to false
        end if
    end try
end if
"#)
}

#[cfg(target_os = "macos")]
pub fn media(prefer: &str) -> Option<Track> {
    const SCRIPT: &str = r#"
if spotifyRunning then
    try
        tell application "Spotify"
            set mediaState to player state as string
            set songName to name of current track
            set artistName to artist of current track
            set albumName to album of current track
            try
                set artUrl to artwork url of current track
            on error
                set artUrl to ""
            end try
            set posText to ""
            set lenText to ""
            try
                set posText to (player position as integer) as string
                set lenText to ((duration of current track) div 1000) as string
            end try
        end tell
        return "Spotify" & "||" & mediaState & "||" & songName & "||" & artistName & "||" & albumName & "||" & artUrl & "||" & posText & "||" & lenText & "||" & spotifyState & "||" & musicState
    on error
        return "Error"
    end try
else if musicRunning then
    try
        tell application "Music"
            set mediaState to player state as string
            set songName to name of current track
            set artistName to artist of current track
            set albumName to album of current track
            set posText to ""
            set lenText to ""
            try
                set posText to (player position as integer) as string
                set lenText to (duration of current track as integer) as string
            end try
        end tell
        return "Music" & "||" & mediaState & "||" & songName & "||" & artistName & "||" & albumName & "||" & "" & "||" & posText & "||" & lenText & "||" & spotifyState & "||" & musicState
    on error
        return "Error"
    end try
else
    return "None"
end if"#;
    let out = output("osascript", &["-e", &format!("{}{SCRIPT}", pick_player_script(prefer))])?;
    let parts: Vec<&str> = out.split("||").collect();
    if parts.len() < 4 { return None }
    let playing = parts[1] == "playing";
    let seconds = |i: usize| parts.get(i).and_then(|v| v.trim().parse::<f64>().ok());
    Some(Track {
        name: parts[2].into(),
        artist: parts[3].into(),
        artwork_url: parts.get(5).filter(|u| !u.is_empty()).map(|u| u.to_string()),
        playing,
        paused: !playing,
        source: parts[0].into(),
        progress: progress(seconds(6), seconds(7)),
        player: parts[0].into(),
        // Each state is read only while both apps run.
        players: choices([("Spotify", parts.get(8) == Some(&"playing")), ("Music", parts.get(9) == Some(&"playing"))], parts[0]),
    })
}

/// PowerShell that sets `$session` to the media session the Island shows: `prefer`'s (an app id)
/// while it plays, or is paused with nothing else playing, else one playing, else Windows' current one; and `$playing` to
/// the ids of those playing.
#[cfg(windows)]
fn windows_session(prefer: &str) -> String {
    format!("Add-Type -AssemblyName System.Runtime.WindowsRuntime; $manager = [Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType = WindowsRuntime]::RequestAsync().GetAwaiter().GetResult(); $sessions = @($manager.GetSessions()); $playing = @($sessions | Where-Object {{ $_.GetPlaybackInfo().PlaybackStatus -eq 'Playing' }}); $session = $sessions | Where-Object {{ $_.SourceAppUserModelId -eq '{}' -and (\"$($_.GetPlaybackInfo().PlaybackStatus)\" -eq 'Playing' -or ($playing.Count -eq 0 -and \"$($_.GetPlaybackInfo().PlaybackStatus)\" -eq 'Paused')) }} | Select-Object -First 1; if (-not $session) {{ $session = $playing | Select-Object -First 1 }}; if (-not $session) {{ $session = $manager.GetCurrentSession() }}; ", ps_quote(prefer))
}

#[cfg(windows)]
pub fn media(prefer: &str) -> Option<Track> {
    const SCRIPT: &str = concat!("if ($session) { $props = $session.TryGetMediaPropertiesAsync().GetAwaiter().GetResult(); $playback = $session.GetPlaybackInfo(); $status = $playback.PlaybackStatus; $timeline = $session.GetTimelineProperties(); $position = $timeline.Position; if ($status.ToString() -eq 'Playing' -and $timeline.LastUpdatedTime.Year -gt 2000) { $position += [DateTimeOffset]::Now - $timeline.LastUpdatedTime }; $length = $timeline.EndTime - $timeline.StartTime; $thumbnail = $props.Thumbnail; $key = [string]$session.SourceAppUserModelId + '|' + $props.Title + '|' + $props.Artist + '|' + $props.AlbumTitle + '|' + $timeline.EndTime; if ($key -ne $global:artKey) { $global:art = ''; if ($thumbnail) { try { $stream = $thumbnail.OpenReadAsync().GetAwaiter().GetResult(); $buffer = New-Object byte[] $stream.Size; $reader = New-Object Windows.Storage.Streams.DataReader $stream; $reader.LoadAsync($stream.Size).GetAwaiter().GetResult() | Out-Null; $reader.ReadBytes($buffer); $global:art = 'data:image/png;base64,' + [Convert]::ToBase64String($buffer); $global:artKey = $key; $reader.Close(); $stream.Close(); } catch { } } }; $artwork = $global:art; $info = @{ Title = $props.Title; Artist = $props.Artist; Album = $props.AlbumTitle; Status = $status.ToString().ToLower(); Source = $session.SourceAppUserModelId; Artwork = $artwork; Position = $position.TotalSeconds; Length = $length.TotalSeconds; Players = @($playing | ForEach-Object { [string]$_.SourceAppUserModelId }) }; return $info | ConvertTo-Json -Compress; } return 'null';");
    // The cover is read once per track (`$global:art` lasts in the shared PowerShell); a player sets it after the title, so an empty one is retried.
    let out = powershell_media(&format!("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {}{SCRIPT}", windows_session(prefer)));
    if let Ok(data) = serde_json::from_str::<serde_json::Value>(&out)
        && data.is_object()
    {
        let field = |k: &str| data[k].as_str().unwrap_or_default().to_string();
        let playing = field("Status") == "playing";
        return Some(Track {
            name: field("Title"),
            artist: field("Artist"),
            artwork_url: Some(field("Artwork")).filter(|a| !a.is_empty()),
            playing,
            paused: !playing,
            source: field("Source"),
            progress: progress(data["Position"].as_f64(), data["Length"].as_f64()),
            player: field("Source"),
            players: choices(data["Players"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(|p| (p, true)), &field("Source")),
        });
    }
    // No media session: fall back to Spotify's window title ("Artist - Song").
    let out = powershell_media("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Process | Where-Object {$_.ProcessName -eq 'Spotify'} | Select-Object -ExpandProperty MainWindowTitle");
    let title = out.lines().map(str::trim).find(|l| l.contains(" - "))?;
    let (artist, song) = title.split_once(" - ")?;
    Some(Track { name: song.into(), artist: artist.into(), playing: true, source: "Spotify".into(), ..Track::default() })
}

/// Sends `cmd` to `player` (the shown `Track::player`), not to whichever the OS would pick.
pub fn media_control(cmd: MediaCommand, player: &str) {
    #[cfg(target_os = "linux")]
    {
        let arg = match cmd { MediaCommand::PlayPause => "play-pause", MediaCommand::Next => "next", MediaCommand::Previous => "previous" };
        if player.is_empty() { output("playerctl", &[arg]) } else { output("playerctl", &["-p", player, arg]) };
    }
    #[cfg(target_os = "macos")]
    {
        // A fixed word, never user text: it is spliced into the script.
        let verb = match cmd { MediaCommand::PlayPause => "playpause", MediaCommand::Next => "next track", MediaCommand::Previous => "previous track" };
        let script = format!(r#"{}
if spotifyRunning then
    tell application "Spotify" to {verb}
else if musicRunning then
    tell application "Music" to {verb}
end if"#, pick_player_script(player));
        output("osascript", &["-e", &script]);
    }
    #[cfg(windows)]
    {
        let method = match cmd { MediaCommand::PlayPause => "TryTogglePlayPauseAsync", MediaCommand::Next => "TrySkipNextAsync", MediaCommand::Previous => "TrySkipPreviousAsync" };
        // A one-off process: a click mustn't wait behind the media poll's shared one.
        let _ = output("powershell", &["-NoProfile", "-EncodedCommand", &ps_encode(&format!("{}if ($session) {{ $session.{method}().GetAwaiter().GetResult() | Out-Null }}", windows_session(player)))]);
    }
}

// --- Desktop drags ---

/// Calls `on(true)` when a drag and drop starts anywhere on the desktop, and `on(false)` once
/// its mouse button comes up. Blocks for good; run it on its own thread.
pub fn watch_drags(on: impl Fn(bool)) {
    #[cfg(target_os = "linux")]
    {
        // shortcut: X11 (and XWayland) drags only; native Wayland has no global drag signal.
        let _ = x11_drags(&on);
    }
    #[cfg(target_os = "macos")]
    { crate::mac::watch_drags(on) }
    #[cfg(windows)]
    { if let Err(e) = windows_drags(&on) { eprintln!("Ripple: desktop drags go unseen: {e}") } }
}

/// Where a press is on its way to being a file drag (Windows).
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Press {
    Up,
    /// Down at `from`; `watch` when it began over another app's window (not Ripple's, nor a full screen app).
    Down { from: (i32, i32), watch: bool },
    /// Moved past half the drag threshold: the drop target is kept under the pointer.
    Sensing,
    /// The drop target was offered files; the Shelf is open until the button comes up.
    Drag,
}

/// One tick: the press after it, and `Some(started)` when a file drag starts or ends. `watch` is
/// read only for a new press; `files` says the drop target was offered files since the last tick.
#[cfg(any(windows, test))]
fn press_step(press: Press, held: bool, at: (i32, i32), threshold: (i32, i32), watch: bool, files: bool) -> (Press, Option<bool>) {
    match (press, held) {
        (Press::Drag, false) => (Press::Up, Some(false)),
        (_, false) => (Press::Up, None),
        (Press::Up, true) => (Press::Down { from: at, watch }, None),
        // Half the threshold: the target is in place before the app starts its drag at the full one.
        (Press::Down { from, watch: true }, true) if (at.0 - from.0).abs() * 2 > threshold.0 || (at.1 - from.1).abs() * 2 > threshold.1 => (Press::Sensing, None),
        (Press::Sensing, true) if files => (Press::Drag, Some(true)),
        (press, true) => (press, None),
    }
}

/// Windows has no global drag signal, but OLE asks whichever window is under the pointer whether
/// it takes a drag. So while a button is held and moved, a nearly clear window with a drop target
/// follows the pointer; when OLE offers it files, a drag has started, from any app. It accepts
/// nothing and hides, so the drag carries on to the windows beneath. A press that isn't a drag
/// (selecting text, moving a window) keeps the mouse captured by its own window, so the sensor
/// takes none of its input.
#[cfg(windows)]
fn windows_drags(on: &impl Fn(bool)) -> windows::core::Result<()> {
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Ole::{IDropTarget, OleInitialize, RegisterDragDrop};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GUITHREADINFO, GetCursorPos, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId, HWND_TOPMOST, LWA_ALPHA, MSG,
        MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW, SM_CXDRAG, SM_CYDRAG, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        SetLayeredWindowAttributes, SetWindowPos, ShowWindow, TranslateMessage, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP, WindowFromPoint,
    };
    unsafe extern "system" fn proc(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: the arguments Windows passed in.
        unsafe { DefWindowProcW(window, msg, w, l) }
    }
    /// The sensor's side, in pixels: wide enough that the pointer stays on it between ticks.
    const SIDE: i32 = 64;
    // SAFETY: Win32 calls on this thread's own window, with valid pointers that outlive each call.
    unsafe {
        // The drop target lives in this thread's apartment: OLE's calls to it arrive as this thread's messages.
        OleInitialize(None)?;
        let instance: HINSTANCE = GetModuleHandleW(PCWSTR::null())?.into();
        let class = w!("RippleDragSensor");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: instance, lpszClassName: class, ..Default::default() });
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let sensor = CreateWindowExW(ex, class, w!(""), WS_POPUP, 0, 0, SIDE, SIDE, None, None, Some(instance), None)?;
        // Nearly clear but not fully, which hit-testing (and so OLE) would pass over.
        SetLayeredWindowAttributes(sensor, COLORREF(0), 1, LWA_ALPHA)?;
        let files = Arc::new(AtomicBool::new(false));
        RegisterDragDrop(sensor, &IDropTarget::from(DragSensor(files.clone())))?;
        let threshold = (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG));
        let own = std::process::id();
        let (mut press, mut shown) = (Press::Up, false);
        loop {
            // A tick, or sooner when a message (one of OLE's calls) arrives.
            MsgWaitForMultipleObjects(None, false, 15, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let held = [VK_LBUTTON, VK_RBUTTON].into_iter().any(|key| GetAsyncKeyState(i32::from(key.0)) < 0);
            let mut at = POINT::default();
            if GetCursorPos(&mut at).is_err() { continue }
            let watch = press == Press::Up && held && {
                let mut pid = 0u32;
                GetWindowThreadProcessId(WindowFromPoint(at), Some(&raw mut pid));
                pid != own && !crate::platform::fullscreen()
            };
            let (next, change) = press_step(press, held, (at.x, at.y), threshold, watch, files.load(Ordering::Relaxed));
            press = next;
            if press != Press::Sensing { files.store(false, Ordering::Relaxed) }
            // Only while another window holds the mouse capture, as every OLE drag source does:
            // an app that doesn't capture its presses would otherwise send its moves and release here.
            let mut gui = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
            let captured = GetGUIThreadInfo(0, &mut gui).is_ok() && !gui.hwndCapture.0.is_null() && gui.hwndCapture != sensor;
            if press == Press::Sensing && captured {
                let _ = SetWindowPos(sensor, Some(HWND_TOPMOST), at.x - SIDE / 2, at.y - SIDE / 2, SIDE, SIDE, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                shown = true;
            } else if shown {
                let _ = ShowWindow(sensor, SW_HIDE);
                shown = false;
            }
            if let Some(started) = change { on(started) }
        }
    }
}

/// The drop target under the pointer while a press is sensed: notes whether a drag offers files
/// (CF_HDROP) and takes nothing.
#[cfg(windows)]
#[windows::core::implement(windows::Win32::System::Ole::IDropTarget, Agile = false)]
struct DragSensor(std::sync::Arc<std::sync::atomic::AtomicBool>);

#[cfg(windows)]
impl windows::Win32::System::Ole::IDropTarget_Impl for DragSensor_Impl {
    fn DragEnter(&self, data: windows::core::Ref<windows::Win32::System::Com::IDataObject>, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
        let format = FORMATETC { cfFormat: windows::Win32::System::Ole::CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        // SAFETY: `format` outlives the call.
        let files = data.as_ref().is_some_and(|d| unsafe { d.QueryGetData(&format) } == windows::Win32::Foundation::S_OK);
        self.0.store(files, std::sync::atomic::Ordering::Relaxed);
        refuse(effect);
        Ok(())
    }
    fn DragOver(&self, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        refuse(effect);
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> { Ok(()) }
    fn Drop(&self, _: windows::core::Ref<windows::Win32::System::Com::IDataObject>, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
        refuse(effect);
        Ok(())
    }
}

/// Tells OLE the sensor takes no drop.
#[cfg(windows)]
fn refuse(effect: *mut windows::Win32::System::Ole::DROPEFFECT) {
    // SAFETY: OLE passes a valid pointer, or null.
    if !effect.is_null() { unsafe { *effect = windows::Win32::System::Ole::DROPEFFECT_NONE } }
}

/// A drag source owns `XdndSelection` from its start (XDND); the pointer's buttons say when it ends.
#[cfg(target_os = "linux")]
fn x11_drags(on: &impl Fn(bool)) -> Result<(), Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, KeyButMask};
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    conn.xfixes_query_version(5, 0)?.reply()?;
    let dnd = conn.intern_atom(false, b"XdndSelection")?.reply()?.atom;
    let (types, uris) = (conn.intern_atom(false, b"XdndTypeList")?.reply()?.atom, conn.intern_atom(false, b"text/uri-list")?.reply()?.atom);
    conn.xfixes_select_selection_input(root, dnd, SelectionEventMask::SET_SELECTION_OWNER)?.check()?;
    let buttons = KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3;
    loop {
        let Event::XfixesSelectionNotify(e) = conn.wait_for_event()? else { continue };
        if e.owner == x11rb::NONE { continue }
        // A source with more than three types lists them here; one without files (text, a tab) is skipped.
        let listed = conn.get_property(false, e.owner, types, AtomEnum::ATOM, 0, 256)?.reply()?;
        if listed.type_ != x11rb::NONE && !listed.value32().is_some_and(|mut t| t.any(|a| a == uris)) { continue }
        on(true);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let held = conn.query_pointer(root)?.reply()?.mask.intersects(buttons);
            if drag_ended(held, || pointer_grabbed(&conn, root)) { break }
        }
        on(false);
    }
}

/// An X drag is over once the server sees its button come up, or once no client holds the pointer
/// grab every XDND source keeps for the drag. XWayland misses the release when it lands on a native
/// Wayland window (that window has the pointer then), but the source still ends its drag and lets go
/// of the grab when the compositor reports the drop or cancel. `grabbed` is asked only while held.
#[cfg(any(target_os = "linux", test))]
fn drag_ended(held: bool, grabbed: impl FnOnce() -> bool) -> bool { !held || !grabbed() }

/// Some client holds the pointer grab: grabbing it here is refused. A grab that succeeds is let go at once.
#[cfg(target_os = "linux")]
fn pointer_grabbed(conn: &impl x11rb::connection::Connection, root: u32) -> bool {
    use x11rb::protocol::xproto::{ConnectionExt as _, EventMask, GrabMode, GrabStatus};
    let Ok(Ok(reply)) = conn.grab_pointer(false, root, EventMask::NO_EVENT, GrabMode::ASYNC, GrabMode::ASYNC, x11rb::NONE, x11rb::NONE, x11rb::CURRENT_TIME).map(|c| c.reply()) else {
        // The server didn't answer: count the grab as held, as the button mask still is.
        return true;
    };
    if reply.status == GrabStatus::SUCCESS {
        let _ = conn.ungrab_pointer(x11rb::CURRENT_TIME).map(|c| c.check());
        return false;
    }
    true
}

// --- Camera, microphone ---

pub fn camera_in_use() -> bool {
    #[cfg(target_os = "linux")]
    {
        let devices: Vec<String> = std::fs::read_dir("/dev").into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("video"))
            .map(|n| format!("/dev/{n}"))
            .collect();
        if devices.is_empty() { return false }
        // fuser prints the PIDs holding a device on stdout, and exits non-zero when there are none.
        let args: Vec<&str> = devices.iter().map(String::as_str).collect();
        command("fuser").args(&args).stdin(Stdio::null()).stderr(Stdio::null()).output()
            .is_ok_and(|o| !String::from_utf8_lossy(&o.stdout).trim().is_empty())
    }
    #[cfg(target_os = "macos")]
    {
        // Any CoreMediaIO device (built-in, USB or virtual) some process is capturing from.
        #[repr(C)]
        struct Address { selector: u32, scope: u32, element: u32 }
        #[link(name = "CoreMediaIO", kind = "framework")]
        unsafe extern "C" {
            fn CMIOObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const std::ffi::c_void, size: *mut u32) -> i32;
            fn CMIOObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const std::ffi::c_void, size: u32, used: *mut u32, data: *mut std::ffi::c_void) -> i32;
        }
        // 'dev#' kCMIOHardwarePropertyDevices, 'gone' kCMIODevicePropertyDeviceIsRunningSomewhere, 'glob' global scope.
        const GLOBAL: u32 = u32::from_be_bytes(*b"glob");
        let devices_at = Address { selector: u32::from_be_bytes(*b"dev#"), scope: GLOBAL, element: 0 };
        let running_at = Address { selector: u32::from_be_bytes(*b"gone"), scope: GLOBAL, element: 0 };
        // SAFETY: 1 is kCMIOObjectSystemObject; every buffer is sized as the call is told.
        unsafe {
            let mut size = 0u32;
            if CMIOObjectGetPropertyDataSize(1, &devices_at, 0, std::ptr::null(), &mut size) != 0 { return false }
            let mut ids = vec![0u32; size as usize / 4];
            let mut used = 0u32;
            if CMIOObjectGetPropertyData(1, &devices_at, 0, std::ptr::null(), (ids.len() * 4) as u32, &mut used, ids.as_mut_ptr().cast()) != 0 { return false }
            ids.truncate(used as usize / 4);
            ids.iter().any(|&id| {
                let mut running = 0u32;
                CMIOObjectGetPropertyData(id, &running_at, 0, std::ptr::null(), 4, &mut used, (&raw mut running).cast()) == 0 && running != 0
            })
        }
    }
    #[cfg(windows)]
    { capability_in_use("webcam") }
}

/// A recording process and its input device ID, if the OS can identify a single input.
pub type Recorder = (String, Option<String>);

/// Keep the privacy dot even where we can't identify the recorder. An unavailable reading is
/// distinct from a successful, empty reading: callers must not end a call on a failed query.
pub fn microphone(identify: bool) -> (bool, Option<Vec<Recorder>>) {
    if let Some(apps) = recorders(identify) { return (!apps.is_empty(), Some(apps)) }
    (microphone_fallback(), None)
}

fn microphone_fallback() -> bool {
    #[cfg(target_os = "linux")]
    // pactl before PulseAudio 16 has no JSON: any stream recording counts (one line each).
    { output("pactl", &["list", "short", "source-outputs"]).is_some_and(|o| !o.is_empty()) }
    #[cfg(target_os = "macos")]
    {
        // Older macOS has no process objects: any device with input streams that is running. That is
        // device-wide (a headset playing music counts too); a missed recording is worse than a stray dot.
        let Some(devices) = core_audio::list(1, &core_audio::at(b"dev#", b"glob")) else { return false };
        devices.iter().any(|&d| core_audio::size_of(d, &core_audio::at(b"stm#", b"inpt")).is_some_and(|n| n > 0) && core_audio::value(d, b"gone").is_some_and(|v| v != 0))
    }
    #[cfg(windows)]
    { capability_in_use("microphone") }
}

/// Which processes record, never what. None on older pactl or macOS without process info.
fn recorders(identify: bool) -> Option<Vec<Recorder>> {
    #[cfg(target_os = "linux")]
    {
        let json = |what: &str| output("env", &["LC_ALL=C.UTF-8", "pactl", "-f", "json", "list", what]);
        json("source-outputs").zip(json("sources")).and_then(|(streams, sources)| pulse_recorders(&streams, &sources, std::process::id(), identify))
    }
    #[cfg(target_os = "macos")]
    {
        // Per process (macOS 14.2+): one with an input stream running, so a device busy only playing
        // (a headset's music, a loopback driver) doesn't count. Ripple's own process is skipped.
        let processes = core_audio::list(1, &core_audio::at(b"prs#", b"glob"))?;
        let own = std::process::id();
        Some(processes.iter()
            .filter(|&&p| core_audio::value(p, b"piri").is_some_and(|v| v != 0))
            .filter_map(|&p| {
                let pid = core_audio::value(p, b"ppid");
                if pid == Some(own) { return None }
                if !identify { return Some(Recorder::default()) }
                // kAudioProcessPropertyDevices, scoped to inputs.
                let inputs = core_audio::list(p, &core_audio::at(b"pdv#", b"inpt")).unwrap_or_default();
                let id = (inputs.len() == 1).then(|| inputs[0].to_string());
                Some((pid.and_then(pid_path).unwrap_or_default(), id))
            })
            .collect())
    }
    #[cfg(windows)]
    { capture_sessions(identify).ok() }
}

/// A process's executable, from its pid.
#[cfg(target_os = "macos")]
fn pid_path(pid: u32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as the call is told.
    let n = unsafe { libc::proc_pidpath(pid as i32, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned())
}

/// CoreAudio's property reads. 1 is kAudioObjectSystemObject.
#[cfg(target_os = "macos")]
mod core_audio {
    #[repr(C)]
    pub struct Address { selector: u32, scope: u32, element: u32 }
    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const std::ffi::c_void, size: *mut u32) -> i32;
        fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const std::ffi::c_void, size: *mut u32, data: *mut std::ffi::c_void) -> i32;
    }
    // 'prs#' kAudioHardwarePropertyProcessObjectList, 'piri' kAudioProcessPropertyIsRunningInput, 'ppid' kAudioProcessPropertyPID;
    // 'dev#' kAudioHardwarePropertyDevices, 'stm#' kAudioDevicePropertyStreams, 'gone' kAudioDevicePropertyDeviceIsRunningSomewhere;
    // scopes 'glob' (global) and 'inpt' (input).
    pub fn at(selector: &[u8; 4], scope: &[u8; 4]) -> Address { Address { selector: u32::from_be_bytes(*selector), scope: u32::from_be_bytes(*scope), element: 0 } }
    // SAFETY (all three): a size query, and reads into buffers of the size the call is given.
    pub fn size_of(object: u32, a: &Address) -> Option<u32> { let mut n = 0u32; (unsafe { AudioObjectGetPropertyDataSize(object, a, 0, std::ptr::null(), &mut n) } == 0).then_some(n) }
    pub fn value(object: u32, selector: &[u8; 4]) -> Option<u32> { let (mut v, mut n) = (0u32, 4u32); (unsafe { AudioObjectGetPropertyData(object, &at(selector, b"glob"), 0, std::ptr::null(), &mut n, (&raw mut v).cast()) } == 0).then_some(v) }
    pub fn list(object: u32, a: &Address) -> Option<Vec<u32>> {
        let mut n = size_of(object, a)?;
        let mut ids = vec![0u32; (n as usize).div_ceil(4)];
        (unsafe { AudioObjectGetPropertyData(object, a, 0, std::ptr::null(), &mut n, ids.as_mut_ptr().cast()) } == 0).then(|| { ids.truncate(n as usize / 4); ids })
    }
}

/// The apps whose streams record from a source, given `pactl -f json list source-outputs` and
/// `pactl -f json list sources`: each by its binary, or its app name for a generic host. A corked (paused)
/// stream, one reading a sink's monitor (a visualiser, a loopback carrying playback) and Ripple's
/// own don't count. None when either isn't the JSON expected.
#[cfg(any(target_os = "linux", test))]
fn pulse_recorders(streams: &str, sources: &str, own_pid: u32, identify: bool) -> Option<Vec<Recorder>> {
    let streams: Vec<serde_json::Value> = serde_json::from_str(streams).ok()?;
    let sources: Vec<serde_json::Value> = serde_json::from_str(sources).ok()?;
    // PulseAudio and PipeWire both name a sink's monitor source "<sink>.monitor".
    let monitors: Vec<u64> = sources.iter()
        .filter(|s| s["name"].as_str().is_some_and(|n| n.ends_with(".monitor")))
        .filter_map(|s| s["index"].as_u64())
        .collect();
    let own = own_pid.to_string();
    Some(streams.iter().filter(|s| s["corked"] != true
        && s["source"].as_u64().is_some_and(|source| !monitors.contains(&source))
        && s["properties"]["application.process.id"].as_str() != Some(own.as_str()))
        .map(|s| {
            if !identify { return Recorder::default() }
            let p = &s["properties"];
            let app = crate::audio::pulse_identity(p).map(|(id, _)| id).unwrap_or_default();
            (app, s["source"].as_u64().map(|id| id.to_string()))
        })
        .collect())
}

/// Each app but Ripple with an active session on a capture endpoint (WASAPI): per app,
/// so a device busy only playing doesn't count, and a session that ended is gone at once. A silent
/// session still counts, as a call on mute records all the same. The system sounds session is skipped.
#[cfg(windows)]
fn capture_sessions(identify: bool) -> windows::core::Result<Vec<Recorder>> {
    use windows::core::Interface;
    use windows::Win32::Foundation::S_OK;
    use windows::Win32::Media::Audio::{AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture};
    use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    // SAFETY: COM calls on interfaces COM handed back; a successful init is paired with an uninit.
    // A thread already in another apartment (RPC_E_CHANGED_MODE) can still make these calls.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let found = (|| {
            let devices = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let own = std::process::id();
            let processes = if identify { capture_processes() } else { Vec::new() };
            let mut recording = Vec::new();
            for i in 0..devices.GetCount()? {
                let device = devices.Item(i)?;
                let sessions = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
                for j in 0..sessions.GetCount()? {
                    let session: IAudioSessionControl2 = sessions.GetSession(j)?.cast()?;
                    if session.GetState()? == AudioSessionStateActive && session.IsSystemSoundsSession() != S_OK {
                        let pid = session.GetProcessId()?;
                        if pid != own {
                            if !identify { return Ok(vec![Recorder::default()]) }
                            let process = crate::calls::recording_process(pid, &processes).map(str::to_owned)
                                .or_else(|| crate::platform::exe_path(pid)).unwrap_or_default();
                            recording.push((process, crate::audio::endpoint_id(&device).ok()));
                        }
                    }
                }
            }
            Ok(recording)
        })();
        if init.is_ok() { CoUninitialize() }
        found
    }
}

/// One process tree for all capture sessions, including hosts without an audio session of their own.
#[cfg(windows)]
fn capture_processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let mut processes = Vec::new();
    // SAFETY: process enumeration writes into a correctly sized entry; the snapshot is closed once.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE { return processes }
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            processes.push((entry.th32ProcessID, entry.th32ParentProcessID, String::from_utf16_lossy(&entry.szExeFile[..len])));
            found = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
    }
    processes
}

/// Windows records a capability's use per app; a stop time of 0 means it is in use now.
#[cfg(windows)]
fn capability_in_use(name: &str) -> bool {
    // Their own process: the privacy dots shouldn't wait on a slow Bluetooth scan.
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    powershell_in(&SERVER, &format!("@(Get-ChildItem -Path \"HKCU:\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\{name}\" -Recurse -ErrorAction SilentlyContinue | ForEach-Object {{ Get-ItemProperty -Path $_.PSPath -Name \"LastUsedTimeStop\" -ErrorAction SilentlyContinue }} | Where-Object {{ $_ -and $_.LastUsedTimeStop -eq 0 }}).Count -gt 0"))
        .eq_ignore_ascii_case("true")
}

// --- Volume and brightness ---

/// Calls `on(volume, brightness)` with each as a percent (a muted output reads 0), about ten times
/// a second; None where the OS doesn't say or nothing was read. Blocks for good; run it on its own thread.
pub fn watch_levels(on: impl Fn(Option<u8>, Option<u8>)) {
    // Volume is read when `pactl subscribe` reports a sink change (or twice a second without it);
    // brightness is a cheap sysfs read, polled every 100 ms.
    #[cfg(target_os = "linux")]
    {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let changed = Arc::new(AtomicBool::new(true));
        let events = { let changed = changed.clone(); std::thread::spawn(move || watch_sinks(&changed)) };
        for tick in 0u64.. {
            let read = changed.swap(false, Ordering::Relaxed) || (events.is_finished() && tick % 5 == 0);
            on(if read { volume() } else { None }, brightness());
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    // One process for good: starting one per poll costs too much CPU at this rate.
    #[cfg(windows)]
    let (program, args, from_stderr) = ("powershell", vec!["-NoProfile".to_string(), "-EncodedCommand".into(), ps_encode(&windows_levels(std::process::id()))], false);
    // AppleScript's `log` writes to stderr. Brightness is read beside each volume line.
    #[cfg(target_os = "macos")]
    let (program, args, from_stderr) = ("osascript", MAC_LEVELS.iter().flat_map(|line| ["-e".to_string(), line.to_string()]).collect::<Vec<_>>(), true);
    #[cfg(windows)]
    follow_lines(program, args.as_slice(), from_stderr, |line| { let (volume, brightness) = parse_levels(line); on(volume, brightness) });
    #[cfg(target_os = "macos")]
    follow_lines(program, args.as_slice(), from_stderr, |line| on(parse_levels(line).0, crate::mac::brightness()));
}

/// Calls `on` with the default audio output's peak level (0 to 1) about 30 times a second while
/// `active()`, and with None when readings stop; idle otherwise, so nothing holds the output open
/// between songs. Blocks for good; run it on its own thread. Never calls `on` where the level
/// can't be read: on macOS before 14.2 or without the user's leave (`output_level_access`), and
/// on Linux without `parec`.
pub fn watch_output_level(active: impl Fn() -> bool, mut on: impl FnMut(Option<f32>)) {
    let idle = || std::thread::sleep(std::time::Duration::from_millis(500));
    // The monitor of the default sink as 8 kHz mono, read 33 ms at a time. A monitor stream doesn't
    // count as recording (`pulse_recorders`), so it shows no microphone dot.
    #[cfg(target_os = "linux")]
    loop {
        use std::io::Read;
        if !active() { idle(); continue }
        let args = ["--device=@DEFAULT_MONITOR@", "--raw", "--format=s16le", "--rate=8000", "--channels=1", "--latency-msec=33"];
        let (mut chunk, mut read) = ([0u8; 2 * 264], false);
        if let Ok(mut child) = command("parec").args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            if let Some(mut out) = child.stdout.take() {
                while active() && out.read_exact(&mut chunk).is_ok() { read = true; on(Some(pcm_peak(&chunk))) }
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        if read { on(None) }
        // Missing, or no sound server to read: look again later, without spinning.
        if !read { std::thread::sleep(std::time::Duration::from_secs(10)) }
    }
    #[cfg(windows)]
    {
        use windows::Win32::Media::Audio::{Endpoints::IAudioMeterInformation, IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
        use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
        // SAFETY: COM calls on interfaces COM handed back. This thread lives for good, so its COM
        // init is never undone; one already in another apartment can still make these calls.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let open = || unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)?.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None) };
        let mut meter = None;
        for tick in 0u64.. {
            if !active() { meter = None; idle(); continue }
            // The default output can change under a song: open it again every few seconds.
            if tick % 90 == 0 { meter = None }
            if meter.is_none() { meter = open().ok() }
            match meter.as_ref().map(|m| unsafe { m.GetPeakValue() }) {
                Some(Ok(peak)) => on(Some(peak)),
                _ => { meter = None; on(None); idle() }
            }
            std::thread::sleep(std::time::Duration::from_millis(33));
        }
    }
    // A Core Audio tap on everything playing, started only while `active()`: the first start
    // is when macOS asks the user. Levels are passed on only once they allow it; until then (the
    // prompt is up) and after a refusal the bars keep their canned motion.
    #[cfg(target_os = "macos")]
    {
        use crate::tap::Tap;
        let (mut tap, mut asked, mut reading): (Option<Tap>, Option<AudioAccess>, bool) = (None, None, false);
        for tick in 0u64.. {
            if !active() {
                (tap, asked) = (None, None);
                if std::mem::take(&mut reading) { on(None) }
                idle();
                continue
            }
            // Asking is an XPC call: once a second while the tap runs.
            if tap.is_none() || tick % 30 == 0 {
                let now = output_level_access();
                // Reopen on the new output or with the new permission.
                if now != asked || tap.as_ref().is_some_and(Tap::stale) { tap = None }
                asked = now;
            }
            let can_start = matches!(asked, Some(AudioAccess::Allowed | AudioAccess::Unasked));
            if tap.is_none() && can_start {
                tap = Tap::start();
            }
            match (&tap, asked) {
                (Some(tap), Some(AudioAccess::Allowed)) => { reading = true; on(Some(tap.take())) }
                _ => if std::mem::take(&mut reading) { on(None) },
            }
            // Clear any previous level before backing off after a failed start.
            if tap.is_some() { std::thread::sleep(std::time::Duration::from_millis(33)) }
            else if can_start { std::thread::sleep(std::time::Duration::from_secs(10)) }
            else { idle() }
        }
    }
}

/// Whether Ripple may hear the system's audio output for the visualizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Elsewhere only Settings scenes name it, and only as refused.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum AudioAccess { Allowed, Denied, Unasked }

/// Whether the output's level needs the user's leave and whether they gave it (macOS 14.2 and
/// later, as a bundled app); None where no leave is asked. Never asks.
pub fn output_level_access() -> Option<AudioAccess> {
    #[cfg(target_os = "macos")]
    return crate::tap::access();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Opens the OS's settings where the visualizer's refused access is given.
pub fn open_output_level_settings() {
    #[cfg(target_os = "macos")]
    crate::tap::open_settings();
}

/// The loudest sample in 32-bit float PCM, from 0 to 1. NaN and out-of-range samples (a
/// clipping mix) count as silence and full scale.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn float_peak(pcm: &[f32]) -> f32 {
    pcm.iter().map(|s| s.abs()).filter(|s| !s.is_nan()).fold(0.0, f32::max).min(1.0)
}

/// The loudest sample in signed 16-bit little-endian PCM, from 0 to 1.
#[cfg(any(target_os = "linux", test))]
fn pcm_peak(pcm: &[u8]) -> f32 {
    pcm.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().map_or(0.0, |p| f32::from(p) / 32768.0)
}

/// Runs `program` and calls `on_line` with each line it writes (to stderr with `from_stderr`),
/// starting it again whenever it exits. Blocks for good; run it on its own thread.
pub(crate) fn follow_lines<S: AsRef<std::ffi::OsStr>>(program: &str, args: &[S], from_stderr: bool, mut on_line: impl FnMut(&str)) -> ! {
    use std::io::BufRead;
    let mut cmd = command(program);
    cmd.args(args);
    loop {
        cmd.stdin(Stdio::null());
        if from_stderr { cmd.stdout(Stdio::null()).stderr(Stdio::piped()) } else { cmd.stdout(Stdio::piped()).stderr(Stdio::null()) };
        if let Ok(mut child) = cmd.spawn() {
            let out: Option<Box<dyn std::io::Read>> = if from_stderr { child.stderr.take().map(|e| Box::new(e) as _) } else { child.stdout.take().map(|o| Box::new(o) as _) };
            for line in out.into_iter().flat_map(|o| std::io::BufReader::new(o).lines().map_while(Result::ok)) { on_line(&line) }
            let _ = child.kill();
            let _ = child.wait();
        }
        // It died or is missing: start another later, without spinning.
        std::thread::sleep(std::time::Duration::from_secs(10));
    }
}

/// Sets `changed` on each sink or default-sink event from `pactl subscribe`; returns once pactl exits.
#[cfg(target_os = "linux")]
fn watch_sinks(changed: &std::sync::atomic::AtomicBool) {
    use std::io::BufRead;
    let Ok(mut child) = command("pactl").arg("subscribe").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
    for line in child.stdout.take().into_iter().flat_map(|o| std::io::BufReader::new(o).lines().map_while(Result::ok)) {
        if line.contains(" on sink ") || line.contains(" on server") { changed.store(true, std::sync::atomic::Ordering::Relaxed) }
    }
    let _ = child.wait();
}

/// Logs the volume ten times a second, 0 when muted; "missing value" where the output has none (HDMI).
#[cfg(target_os = "macos")]
const MAC_LEVELS: [&str; 9] = [
    "repeat", "set s to get volume settings",
    "if output muted of s then", "log 0", "else", "log (output volume of s)", "end if",
    "delay 0.1", "end repeat",
];

/// `RippleAudio`: the default output's level and mute, through Core Audio. Added once per process.
#[cfg(windows)]
const WINDOWS_AUDIO: &str = r#"
if (-not ('RippleAudio' -as [type])) { Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IAudioEndpointVolume {
  int f(); int g(); int h(); int i();
  int SetMasterVolumeLevelScalar(float level, Guid context);
  int j();
  int GetMasterVolumeLevelScalar(out float level);
  int k(); int l(); int m(); int n();
  int SetMute([MarshalAs(UnmanagedType.Bool)] bool mute, IntPtr context);
  int GetMute([MarshalAs(UnmanagedType.Bool)] out bool mute);
}
[Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDevice { int Activate(ref Guid id, int ctx, int args, out IAudioEndpointVolume volume); }
[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
interface IMMDeviceEnumerator { int f(); int GetDefaultAudioEndpoint(int flow, int role, out IMMDevice device); }
[ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumerator { }
public static class RippleAudio {
  static IAudioEndpointVolume Endpoint() {
    IMMDevice device;
    Marshal.ThrowExceptionForHR(((IMMDeviceEnumerator)new MMDeviceEnumerator()).GetDefaultAudioEndpoint(0, 1, out device));
    IAudioEndpointVolume volume;
    Guid id = typeof(IAudioEndpointVolume).GUID;
    Marshal.ThrowExceptionForHR(device.Activate(ref id, 23, 0, out volume));
    return volume;
  }
  public static bool Muted() {
    bool mute;
    Marshal.ThrowExceptionForHR(Endpoint().GetMute(out mute));
    return mute;
  }
  public static void Mute(bool mute) { Marshal.ThrowExceptionForHR(Endpoint().SetMute(mute, IntPtr.Zero)); }
  public static int Level() {
    if (Muted()) { return 0; }
    float level;
    Marshal.ThrowExceptionForHR(Endpoint().GetMasterVolumeLevelScalar(out level));
    return (int)Math.Round(level * 100);
  }
}
'@ }
"#;

/// Prints "volume brightness" ten times a second until the process `ripple` quits; -1 for one it can't read.
#[cfg(windows)]
fn windows_levels(ripple: u32) -> String {
    format!("$ripple = [Diagnostics.Process]::GetProcessById({ripple})\n{WINDOWS_AUDIO}{WINDOWS_LEVELS}")
}

#[cfg(windows)]
const WINDOWS_LEVELS: &str = r#"
do {
  $v = try { [RippleAudio]::Level() } catch { -1 }
  # WMI is slow: brightness every third pass; -1 keeps the last level.
  $i++
  $b = if ($i % 3) { -1 } else { try { [int](Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorBrightness -ErrorAction Stop | Select-Object -First 1).CurrentBrightness } catch { -1 } }
  [Console]::Out.WriteLine("$v $b"); [Console]::Out.Flush()
  # .NET hides a write to a closed pipe, so only Ripple's process tells when it quit.
} while ($ripple -and -not $ripple.WaitForExit(100))
"#;

/// "volume brightness" from `WINDOWS_LEVELS`, or "volume" from `MAC_LEVELS`; anything outside 0-100 is None.
#[cfg_attr(not(any(windows, target_os = "macos", test)), allow(dead_code))]
fn parse_levels(line: &str) -> (Option<u8>, Option<u8>) {
    let mut parts = line.split_whitespace().map(|p| p.parse::<u8>().ok().filter(|p| *p <= 100));
    (parts.next().flatten(), parts.next().flatten())
}

/// The default sink's level and whether it is muted: from PipeWire, else PulseAudio.
#[cfg(target_os = "linux")]
fn sink() -> Option<(u8, bool)> {
    output("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]).and_then(|o| parse_wpctl(&o)).or_else(|| {
        let muted = output("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])?.contains("yes");
        let level = output("pactl", &["get-sink-volume", "@DEFAULT_SINK@"]).and_then(|o| first_percent(&o)).map(|l| l.min(100));
        // Muted reads as 0 whatever the level, so it needn't be known.
        Some((level.or(muted.then_some(0))?, muted))
    })
}

/// Muted reads as 0.
#[cfg(target_os = "linux")]
fn volume() -> Option<u8> { sink().map(|(level, muted)| if muted { 0 } else { level }) }

/// `wpctl get-volume`: "Volume: 0.45", with " [MUTED]" when muted; it can pass 1.0.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_wpctl(out: &str) -> Option<(u8, bool)> {
    let level: f32 = out.strip_prefix("Volume:")?.split_whitespace().next()?.parse().ok()?;
    Some(((level * 100.0).round().clamp(0.0, 100.0) as u8, out.contains("[MUTED]")))
}

/// The first backlight, as a percent of its maximum.
#[cfg(target_os = "linux")]
fn brightness() -> Option<u8> {
    let dir = std::fs::read_dir("/sys/class/backlight").ok()?.flatten().next()?.path();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok()?.trim().parse::<f32>().ok();
    let (now, max) = (read("brightness")?, read("max_brightness")?);
    (max > 0.0).then(|| (now / max * 100.0).round().clamp(0.0, 100.0) as u8)
}


// --- Quick toggles and power actions ---

/// A setting the Controls tab switches on and off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle { Wifi, Bluetooth, Mute, KeepAwake, Desktop(Switch) }

impl Toggle {
    pub const ALL: [Toggle; 7] = [Toggle::Wifi, Toggle::Bluetooth, Toggle::Mute, Toggle::KeepAwake, Toggle::Desktop(Switch::Dark), Toggle::Desktop(Switch::NightLight), Toggle::Desktop(Switch::Quiet)];

    /// Its place in `ALL`.
    pub fn index(self) -> usize { Toggle::ALL.iter().position(|t| *t == self).expect("ALL holds every toggle") }
}

/// The Wi-Fi adapter's device name (`en0` on most Macs, another with extra adapters).
#[cfg(target_os = "macos")]
fn wifi_device() -> Option<String> { wifi_device_in(&output("networksetup", &["-listallhardwareports"])?) }

/// The device under the Wi-Fi (or older AirPort) port in `networksetup -listallhardwareports`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn wifi_device_in(ports: &str) -> Option<String> {
    let mut lines = ports.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if matches!(line, "Hardware Port: Wi-Fi" | "Hardware Port: AirPort") {
            return lines.next()?.strip_prefix("Device: ").map(str::to_string);
        }
    }
    None
}

/// Whether a toggle is on; None where the OS (or a missing tool) can't say, so it can't be switched either.
pub fn toggle(t: Toggle) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        match t {
            Toggle::Wifi => output("nmcli", &["radio", "wifi"]).map(|o| o == "enabled"),
            Toggle::Bluetooth => output("bluetoothctl", &["show"]).filter(|o| o.contains("Powered:")).map(|o| o.contains("Powered: yes")),
            Toggle::Mute => sink().map(|(_, muted)| muted),
            Toggle::KeepAwake => keep_awake(),
            Toggle::Desktop(s) => desktop::read(s),
        }
    }
    #[cfg(target_os = "macos")]
    {
        match t {
            Toggle::Wifi => output("networksetup", &["-getairportpower", &wifi_device()?]).map(|o| o.ends_with("On")),
            // macOS has no Bluetooth CLI of its own: blueutil (Homebrew) when installed.
            Toggle::Bluetooth => output("blueutil", &["-p"]).map(|o| o == "1"),
            Toggle::Mute => output("osascript", &["-e", "output muted of (get volume settings)"]).map(|o| o == "true"),
            Toggle::KeepAwake => keep_awake(),
            Toggle::Desktop(s) => desktop::read(s),
        }
    }
    #[cfg(windows)]
    {
        let out = match t {
            Toggle::Wifi | Toggle::Bluetooth => powershell_radios(&format!("{WINDOWS_RADIOS}(@($radios | Where-Object {{ \"$($_.Kind)\" -eq '{}' }}) | Select-Object -First 1).State", radio_kind(t))),
            Toggle::Mute => powershell(&format!("{WINDOWS_AUDIO}[RippleAudio]::Muted()")),
            Toggle::KeepAwake => return keep_awake(),
            Toggle::Desktop(s) => return desktop::read(s),
        };
        match out.as_str() { "On" | "True" => Some(true), "Off" | "False" => Some(false), _ => None }
    }
}

/// Switches a toggle. Blocks until the OS has it; call `toggle` after to see what took.
pub fn set_toggle(t: Toggle, on: bool) {
    #[cfg(target_os = "linux")]
    {
        let (word, bit) = (if on { "on" } else { "off" }, if on { "1" } else { "0" });
        match t {
            Toggle::Wifi => { output("nmcli", &["radio", "wifi", word]); }
            Toggle::Bluetooth => { output("bluetoothctl", &["power", word]); }
            Toggle::Mute => if output("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", bit]).is_none() { output("pactl", &["set-sink-mute", "@DEFAULT_SINK@", bit]); },
            Toggle::KeepAwake => set_keep_awake(on),
            Toggle::Desktop(s) => desktop::set(s, on),
        }
    }
    #[cfg(target_os = "macos")]
    {
        match t {
            Toggle::Wifi => if let Some(dev) = wifi_device() { output("networksetup", &["-setairportpower", &dev, if on { "on" } else { "off" }]); },
            Toggle::Bluetooth => { output("blueutil", &["-p", if on { "1" } else { "0" }]); }
            Toggle::Mute => { output("osascript", &["-e", &format!("set volume output muted {on}")]); }
            Toggle::KeepAwake => set_keep_awake(on),
            Toggle::Desktop(s) => desktop::set(s, on),
        }
    }
    #[cfg(windows)]
    {
        let _ = match t {
            Toggle::Wifi | Toggle::Bluetooth => powershell_radios(&format!("{WINDOWS_RADIOS}foreach ($r in @($radios | Where-Object {{ \"$($_.Kind)\" -eq '{}' }})) {{ Await ($r.SetStateAsync('{}')) ([Windows.Devices.Radios.RadioAccessStatus]) | Out-Null }}", radio_kind(t), if on { "On" } else { "Off" })),
            Toggle::Mute => powershell(&format!("{WINDOWS_AUDIO}[RippleAudio]::Mute(${on})")),
            Toggle::KeepAwake => return set_keep_awake(on),
            Toggle::Desktop(s) => return desktop::set(s, on),
        };
    }
}

// Keep Awake is a process Ripple holds: no OS setting to read back, and it ends with Ripple.

/// The process keeping the computer awake while Keep Awake is on.
static AWAKE: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

/// On while its process runs; None where no tool can hold sleep off.
fn keep_awake() -> Option<bool> {
    let mut held = AWAKE.lock().unwrap_or_else(|e| e.into_inner());
    // One that exited (its tool refused, or was killed) holds nothing.
    if held.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None))) { *held = None }
    if held.is_some() { return Some(true) }
    #[cfg(target_os = "linux")]
    let available = output("systemd-inhibit", &["--version"]).is_some();
    #[cfg(not(target_os = "linux"))]
    let available = true;
    available.then_some(false)
}

fn set_keep_awake(on: bool) {
    let mut held = AWAKE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mut child) = held.take() {
        // Its own process group: the inhibitor's child goes with it.
        #[cfg(unix)]
        // SAFETY: signals only the group this holder leads.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM); }
        let _ = child.kill();
        let _ = child.wait();
    }
    if !on { return }
    // Each holder also quits when Ripple does, so a crash can't keep the computer up for good.
    let pid = std::process::id();
    #[cfg(target_os = "linux")]
    let mut cmd = { let mut c = command("systemd-inhibit"); c.args(["--what=idle:sleep", "--who=Ripple", "--why=Keep Awake", "tail", &format!("--pid={pid}"), "-f", "/dev/null"]); c };
    #[cfg(target_os = "macos")]
    let mut cmd = { let mut c = command("caffeinate"); c.args(["-di", "-w", &pid.to_string()]); c };
    // ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED, held by PowerShell's thread while it waits.
    #[cfg(windows)]
    let mut cmd = { let mut c = command("powershell"); c.args(["-NoProfile", "-EncodedCommand", &ps_encode(&format!("Add-Type -Name Power -Namespace Ripple -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern uint SetThreadExecutionState(uint f);'; [Ripple.Power]::SetThreadExecutionState([uint32]2147483651) | Out-Null; Wait-Process -Id {pid}"))]); c };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    *held = cmd.spawn().ok();
}

/// WinRT radio calls get a process of their own, so a slow one doesn't hold up the shared pollers.
#[cfg(windows)]
fn powershell_radios(script: &str) -> String {
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    powershell_in(&SERVER, script)
}

#[cfg(windows)]
fn radio_kind(t: Toggle) -> &'static str { if t == Toggle::Wifi { "WiFi" } else { "Bluetooth" } }

/// Brightness gets a process of its own, so a slider never waits on another poller.
#[cfg(windows)]
pub(crate) fn powershell_brightness(script: &str) -> String {
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    powershell_in(&SERVER, script)
}

/// `$radios`: the PC's Wi-Fi and Bluetooth radios, through WinRT, which switches them without admin rights.
#[cfg(windows)]
const WINDOWS_RADIOS: &str = r#"
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$asTask = [System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' } | Select-Object -First 1
function Await($op, [Type]$type) { $t = $asTask.MakeGenericMethod($type).Invoke($null, @($op)); $t.Wait(-1) | Out-Null; $t.Result }
[Windows.Devices.Radios.Radio, Windows.System.Devices, ContentType = WindowsRuntime] | Out-Null
Await ([Windows.Devices.Radios.Radio]::RequestAccessAsync()) ([Windows.Devices.Radios.RadioAccessStatus]) | Out-Null
$radios = Await ([Windows.Devices.Radios.Radio]::GetRadiosAsync()) ([System.Collections.Generic.IReadOnlyList[Windows.Devices.Radios.Radio]])
"#;

/// What the Controls tab's power buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power { Lock, Sleep, Restart, ShutDown }

/// Locks, sleeps, restarts or shuts down the computer. Doesn't wait for it.
pub fn power(p: Power) {
    #[cfg(target_os = "linux")]
    let (program, args): (&str, &[&str]) = match p {
        Power::Lock => ("loginctl", &["lock-session"]),
        Power::Sleep => ("systemctl", &["suspend"]),
        Power::Restart => ("systemctl", &["reboot"]),
        Power::ShutDown => ("systemctl", &["poweroff"]),
    };
    // System Events asks each app to quit, so unsaved work gets its prompt.
    #[cfg(target_os = "macos")]
    let (program, args): (&str, &[&str]) = match p {
        // Sleeps the display, which locks when a password is asked on wake (macOS's default).
        Power::Lock => ("pmset", &["displaysleepnow"]),
        Power::Sleep => ("pmset", &["sleepnow"]),
        Power::Restart => ("osascript", &["-e", "tell application \"System Events\" to restart"]),
        Power::ShutDown => ("osascript", &["-e", "tell application \"System Events\" to shut down"]),
    };
    #[cfg(windows)]
    let (program, args): (&str, &[&str]) = match p {
        Power::Lock => ("rundll32.exe", &["user32.dll,LockWorkStation"]),
        Power::Sleep => ("powershell", &["-NoProfile", "-Command", "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Application]::SetSuspendState('Suspend', $false, $false)"]),
        Power::Restart => ("shutdown", &["/r", "/t", "0"]),
        Power::ShutDown => ("shutdown", &["/s", "/t", "0"]),
    };
    let mut cmd = command(program);
    cmd.args(args);
    spawn(cmd);
}

// --- Connectivity ---

/// Whether the computer reaches the internet, as the OS judges it, with no request of Ripple's
/// own; None where it can't say. Windows and NetworkManager probe the internet; macOS and the
/// Linux route fallback see only whether a route out exists.
pub fn online() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // NetworkManager's own check; without it, a default route.
        match output("nmcli", &["-t", "networking", "connectivity"]) {
            Some(state) => connectivity(&state),
            None => std::fs::read_to_string("/proc/net/route").ok().map(|t| default_route(&t)),
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Routing only: SystemConfiguration reachability sends nothing.
        output("scutil", &["-r", "1.1.1.1"]).map(|o| o.starts_with("Reachable"))
    }
    #[cfg(windows)]
    {
        // Windows' own internet check (NCSI), per connected network.
        match powershell("@(Get-NetConnectionProfile | Where-Object { \"$($_.IPv4Connectivity)\" -eq 'Internet' -or \"$($_.IPv6Connectivity)\" -eq 'Internet' }).Count -gt 0").as_str() {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        }
    }
}

/// `nmcli networking connectivity`: "none", or "limited" (a network with no way out), is offline.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn connectivity(state: &str) -> Option<bool> {
    match state.trim() {
        "full" | "portal" => Some(true),
        "none" | "limited" => Some(false),
        _ => None,
    }
}

/// `/proc/net/route` has a default route (destination 0) on some interface.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn default_route(table: &str) -> bool {
    table.lines().skip(1).any(|l| l.split_whitespace().nth(1) == Some("00000000"))
}

// --- Caps Lock ---

/// Whether Caps Lock is on; None where it can't be read. Cheap enough to poll often.
pub fn caps_lock() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        // Each keyboard's Caps Lock LED, which the kernel keeps in step on X11 and Wayland alike.
        let leds: Vec<_> = std::fs::read_dir("/sys/class/leds").ok()?.flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with("::capslock")).collect();
        if leds.is_empty() { return None }
        Some(leds.iter().any(|e| std::fs::read_to_string(e.path().join("brightness")).is_ok_and(|b| b.trim() != "0")))
    }
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" { fn CGEventSourceFlagsState(state: i32) -> u64; }
        // SAFETY: a pure query. 0 is kCGEventSourceStateCombinedSessionState; 0x10000 kCGEventFlagMaskAlphaShift.
        Some(unsafe { CGEventSourceFlagsState(0) } & 0x10000 != 0)
    }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetKeyState(key: i32) -> i16;
            fn GetForegroundWindow() -> isize;
            fn GetWindowThreadProcessId(window: isize, process: *mut u32) -> u32;
            fn AttachThreadInput(from: u32, to: u32, attach: i32) -> i32;
        }
        #[link(name = "kernel32")]
        unsafe extern "system" { fn GetCurrentThreadId() -> u32; }
        // GetKeyState reads this thread's own input state, which a poller that pumps no messages
        // never updates; attaching to the focused window's thread shares its key state for the read.
        // SAFETY: plain Win32 queries; a null window gives thread 0, which is skipped.
        unsafe {
            let (me, focused) = (GetCurrentThreadId(), GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut()));
            let attached = focused != 0 && focused != me && AttachThreadInput(me, focused, 1) != 0;
            let on = GetKeyState(0x14) & 1 != 0; // 0x14 is VK_CAPITAL; the low bit is its toggle
            if attached { AttachThreadInput(me, focused, 0); }
            Some(on)
        }
    }
}

// --- Battery ---

/// (percent, plugged in), or None on a machine without a battery.
#[cfg(target_os = "linux")]
pub fn battery() -> Option<(u8, bool)> {
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).ok().map(|s| s.trim().to_string());
    let supplies: Vec<_> = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).collect();
    let battery = supplies.iter().find(|p| {
        // A mouse or headset battery reports scope "Device".
        read(p.join("type")).as_deref() == Some("Battery") && read(p.join("scope")).as_deref() != Some("Device")
    })?;
    let percent: u8 = read(battery.join("capacity"))?.parse().ok()?;
    let mains = supplies.iter().any(|p| read(p.join("type")).as_deref() == Some("Mains") && read(p.join("online")).as_deref() == Some("1"));
    let status = read(battery.join("status")).unwrap_or_default();
    Some((percent.min(100), mains || status == "Charging" || status == "Full"))
}

#[cfg(target_os = "macos")]
pub fn battery() -> Option<(u8, bool)> {
    parse_pmset(&output("pmset", &["-g", "batt"])?)
}

/// `pmset -g batt`: "Now drawing from 'AC Power'" then " -InternalBattery-0 (id=…)\t87%; charging; …".
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn parse_pmset(out: &str) -> Option<(u8, bool)> {
    Some((first_percent(out)?.min(100), out.contains("AC Power")))
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux", test)), allow(dead_code))]
fn first_percent(out: &str) -> Option<u8> {
    let end = out.find('%')?;
    let start = out[..end].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    out[start..end].parse().ok()
}

#[cfg(windows)]
pub fn battery() -> Option<(u8, bool)> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus { ac_line: u8, battery_flag: u8, percent: u8, status_flag: u8, life_time: u32, full_life_time: u32 }
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32; }
    let mut status = SystemPowerStatus::default();
    // SAFETY: the struct matches SYSTEM_POWER_STATUS and outlives the call.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 { return None }
    // Flag 128: no system battery. 255: unknown.
    if status.battery_flag & 128 != 0 || status.percent > 100 { return None }
    Some((status.percent, status.ac_line == 1))
}

// --- System monitor ---

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats {
    /// Percent of all cores.
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    /// The disk that holds the home folder.
    pub disk_free: u64,
    pub disk_total: u64,
    /// Bytes per second on the busiest interface.
    pub down: u64,
    pub up: u64,
    /// The apps using the most CPU (percent of all cores) and memory (bytes), processes of the
    /// same name added up.
    pub top_cpu: Vec<(String, f32)>,
    pub top_mem: Vec<(String, u64)>,
    /// Each graphics card that can be read.
    pub gpus: Vec<crate::gpu::Gpu>,
}

/// The `n` largest of each name's summed values.
fn top<T: Copy + PartialOrd + std::ops::Add<Output = T>>(values: impl Iterator<Item = (String, T)>, n: usize) -> Vec<(String, T)> {
    let mut sums: Vec<(String, T)> = Vec::new();
    for (name, v) in values {
        match sums.iter_mut().find(|s| s.0 == name) { Some(s) => s.1 = s.1 + v, None => sums.push((name, v)) }
    }
    sums.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    sums.truncate(n);
    sums
}

/// Whether a network card, by sysinfo's name for it, is physical hardware rather than a VPN,
/// bridge, container or virtual-switch layer over one.
#[cfg(target_os = "linux")]
fn physical_nics() -> impl Fn(&str) -> bool {
    // Only hardware cards have a device behind them in sysfs.
    |name| std::path::Path::new("/sys/class/net").join(name).join("device").exists()
}

/// Whether a network card, by sysinfo's name for it, is physical hardware rather than a VPN,
/// bridge, container or virtual-switch layer over one.
#[cfg(target_os = "macos")]
fn physical_nics() -> impl Fn(&str) -> bool {
    // Ethernet and Wi-Fi are en0, en1, …; utun, bridge, awdl, llw and vmenet are layers.
    |name| name.strip_prefix("en").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a network card, by sysinfo's name for it (the interface alias), is physical hardware
/// rather than a VPN, bridge, container or virtual-switch layer over one.
#[cfg(windows)]
fn physical_nics() -> impl Fn(&str) -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    let mut aliases = Vec::new();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: GetIfTable2 hands back a table of NumEntries rows, read here and freed once.
    unsafe {
        if GetIfTable2(&mut table) == 0 {
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            // ConnectorPresent (bit 2) is what Get-NetAdapter -Physical checks: set only for a card
            // with a real connector, not for Hyper-V's vEthernet or a VPN adapter.
            for row in rows.iter().filter(|r| r.InterfaceAndOperStatusFlags._bitfield & 0b100 != 0) {
                let len = row.Alias.iter().position(|&c| c == 0).unwrap_or(row.Alias.len());
                aliases.push(String::from_utf16_lossy(&row.Alias[..len]));
            }
            FreeMibTable(table.cast());
        }
    }
    move |name| aliases.iter().any(|a| a == name)
}

/// This computer's address on the local network: a private IPv4 one of its Wi-Fi or Ethernet, the
/// one that leads to the internet if it has several. Not a VPN's, a container's or a virtual switch's.
pub fn lan_address() -> Option<std::net::Ipv4Addr> {
    let nets = sysinfo::Networks::new_with_refreshed_list();
    let physical = physical_nics();
    let cards: Vec<(String, bool, Vec<std::net::Ipv4Addr>)> = nets.list().iter().map(|(name, n)| {
        (name.clone(), physical(name), n.ip_networks().iter().filter_map(|n| match n.addr { std::net::IpAddr::V4(a) => Some(a), _ => None }).collect())
    }).collect();
    // Connecting a UDP socket only picks a route: nothing is sent to this documentation address.
    let route = std::net::UdpSocket::bind(("0.0.0.0", 0)).and_then(|s| { s.connect(("192.0.2.1", 9))?; s.local_addr() }).ok();
    local_address(&cards, route.and_then(|r| match r.ip() { std::net::IpAddr::V4(a) => Some(a), _ => None }))
}

/// `lan_address` from each card's name, whether it is physical, and its addresses.
fn local_address(cards: &[(String, bool, Vec<std::net::Ipv4Addr>)], route: Option<std::net::Ipv4Addr>) -> Option<std::net::Ipv4Addr> {
    let mut real: Vec<std::net::Ipv4Addr> = cards.iter().filter(|c| c.1).flat_map(|c| c.2.iter().copied()).filter(|a| a.is_private()).collect();
    real.sort();
    route.filter(|r| real.contains(r)).or(real.first().copied())
        // A computer whose card is in a bridge (for virtual machines) has its address on the bridge.
        .or(route.filter(|r| r.is_private() && cards.iter().any(|(name, _, v4)| v4.contains(r) && !crate::vpn::is_tunnel(name, v4))))
}

/// Bytes free for this user on the disk that holds `dir`; None when it can't tell.
pub fn free_space(dir: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let path = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(dir.as_os_str())).ok()?;
        // SAFETY: `path` is a C string and `stat` is written only by the call, read only if it succeeds.
        unsafe {
            let mut stat: libc::statvfs = std::mem::zeroed();
            #[allow(clippy::unnecessary_cast)] // narrower on macOS
            (libc::statvfs(path.as_ptr(), &mut stat) == 0).then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
        }
    }
    #[cfg(windows)]
    {
        let path: Vec<u16> = std::os::windows::ffi::OsStrExt::encode_wide(dir.as_os_str()).chain([0]).collect();
        let mut free = 0;
        // SAFETY: `path` ends in a nul and outlives the call; the two counts not asked for may be null.
        let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }
}

/// Keeps the previous sample: CPU load and network rates are deltas between two.
pub struct Monitor {
    sys: sysinfo::System,
    disks: sysinfo::Disks,
    nets: sysinfo::Networks,
    gpus: crate::gpu::Reader,
    at: std::time::Instant,
}

impl Monitor {
    pub fn new() -> Monitor {
        let mut sys = sysinfo::System::new();
        sys.refresh_cpu_usage();
        sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing().with_cpu().with_memory());
        Monitor { sys, disks: sysinfo::Disks::new_with_refreshed_list(), nets: sysinfo::Networks::new_with_refreshed_list(), gpus: crate::gpu::Reader::new(), at: std::time::Instant::now() }
    }

    /// How much longer the rate baseline needs before a sample can be read.
    pub fn ready_in(&self) -> std::time::Duration {
        sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.saturating_sub(self.at.elapsed())
    }

    /// Rate measurements need a baseline at least one CPU update interval old.
    pub fn sample(&mut self) -> Option<Stats> {
        if !self.ready_in().is_zero() { return None }
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        // Re-list, so a mounted or unmounted disk is noticed.
        self.disks.refresh(true);
        self.nets.refresh(true);
        let secs = std::mem::replace(&mut self.at, std::time::Instant::now()).elapsed().as_secs_f64().max(0.001);
        let home = rune::dirs::home().unwrap_or_else(|| "/".into());
        // macOS firmlinks /Users from the Data volume; "/" is the small read-only system volume.
        #[cfg(target_os = "macos")]
        let home = std::path::Path::new("/System/Volumes/Data").join(home.strip_prefix("/").unwrap_or(&home));
        let disks = self.disks.list();
        let disk = disks.iter().filter(|d| home.starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len())
            .or_else(|| disks.iter().max_by_key(|d| d.total_space()));
        // VPN, container and Hyper-V layers repeat a physical card's bytes, so only physical cards
        // are summed. Inside a container every card is virtual: then the busiest one stands in.
        let physical = physical_nics();
        let nets = self.nets.list();
        let sum = nets.iter().filter(|(name, _)| physical(name)).fold((0, 0, 0), |(d, u, k), (_, n)| (d + n.received(), u + n.transmitted(), k + 1));
        let (down, up) = match sum {
            (d, u, 1..) => (d, u),
            _ => nets.iter().filter(|(name, _)| !(*name == "lo" || *name == "lo0" || name.contains("Loopback"))).fold((0, 0), |(d, u), (_, n)| (d.max(n.received()), u.max(n.transmitted()))),
        };
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate};
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_cpu().with_memory());
        let cores = self.sys.cpus().len().max(1) as f32;
        let name = |p: &sysinfo::Process| { let n = p.name().to_string_lossy(); n.strip_suffix(".exe").unwrap_or(&n).to_string() };
        let procs = self.sys.processes().values();
        let top_cpu = top(procs.clone().map(|p| (name(p), p.cpu_usage() / cores)), 3);
        let top_mem = top(procs.map(|p| (name(p), p.memory())), 3);
        Some(Stats {
            cpu: self.sys.global_cpu_usage(),
            mem_used: self.sys.used_memory(),
            mem_total: self.sys.total_memory(),
            disk_free: disk.map_or(0, |d| d.available_space()),
            disk_total: disk.map_or(0, |d| d.total_space()),
            down: (down as f64 / secs) as u64,
            up: (up as f64 / secs) as u64,
            top_cpu,
            top_mem,
            gpus: self.gpus.read(),
        })
    }
}

// --- Desktop entries ---

/// The file Ripple runs from. An AppImage runs from a mount that changes each launch; $APPIMAGE is the file itself.
#[cfg(target_os = "linux")]
fn own_exe() -> Option<std::path::PathBuf> {
    std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok())
}

/// Writes `text` to `file`, or removes the file for None.
#[cfg(target_os = "linux")]
fn set_file(file: &std::path::Path, text: Option<String>) -> std::io::Result<()> {
    match text {
        Some(text) => crate::paths::write_atomic(file, &text),
        None if file.exists() => std::fs::remove_file(file),
        None => Ok(()),
    }
}

/// A `.desktop` file that runs `exe`.
#[cfg(target_os = "linux")]
fn desktop_entry(exe: &std::path::Path, comment: &str, extra: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nVersion=1.0\nName=Ripple\nComment={comment}\nExec={}\nIcon=ripple\nTerminal=false\n{extra}", desktop_exec(&exe.to_string_lossy()))
}

/// `$XDG_DATA_HOME`, or its default under `home`.
#[cfg(target_os = "linux")]
fn xdg_data_home(home: &std::path::Path) -> std::path::PathBuf {
    std::env::var("XDG_DATA_HOME").ok().filter(|d| !d.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".local/share"))
}

/// `$XDG_DATA_DIRS`, or its default.
#[cfg(target_os = "linux")]
fn xdg_data_dirs() -> Vec<std::path::PathBuf> {
    std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into()).split(':').map(Into::into).collect()
}

// --- Launch at login ---

/// Registers Ripple to start at login, or unregisters it. Blocks.
pub fn set_auto_launch(enable: bool) {
    // "ripple" keeps the autostart file and Run value earlier versions wrote.
    let options = rune::LoginItemOptions::new().app_id("ripple").display_name("Ripple");
    let set = rune::login_item::set_enabled_with(enable, &options);
    if let Err(e) = &set { eprintln!("Ripple: failed to set launch at login: {e}") }
    // Versions before Rune's login items wrote this LaunchAgent. It goes once SMAppService reports
    // Enabled, and stays while it can't (an unbundled binary, macOS before 13) or awaits approval
    // in System Settings. Approving there while Ripple runs leaves both for one login, until the
    // next start removes the plist. A file that's already gone is the usual case.
    #[cfg(target_os = "macos")]
    if (matches!(set, Ok(status) if status.is_enabled()) || !enable) && let Some(old) = rune::dirs::home().map(|h| h.join("Library/LaunchAgents/com.topmyster.ripple.plist")) { std::fs::remove_file(old).ok(); }
}

/// A path as one quoted Exec argument: `"`, `` ` ``, `$` and `\` take a backslash, `%` doubles,
/// then every backslash doubles again, since Exec is itself an escaped string.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn desktop_exec(path: &str) -> String {
    let quoted: String = path.chars().flat_map(|c| match c {
        '"' | '`' | '$' | '\\' => vec!['\\', c],
        '%' => vec!['%', '%'],
        c => vec![c],
    }).collect();
    format!("\"{}\"", quoted.replace('\\', "\\\\"))
}

// --- Opening links and apps ---

/// Opens a web page or a document in its default app. `file:` is allowed for documents but
/// not for anything that would execute.
pub fn open_external(url: &str) {
    if !openable(url) { return }
    let mut cmd = opener();
    cmd.arg(url);
    spawn(cmd);
}

/// The OS's "open in the default app" command, waiting for its argument.
fn opener() -> Command {
    #[cfg(target_os = "linux")]
    let cmd = command("xdg-open");
    #[cfg(target_os = "macos")]
    let cmd = command("open");
    #[cfg(windows)]
    let cmd = {
        // No shell: `&` in a query string stays part of the URL.
        let mut cmd = command("rundll32");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    cmd
}

/// Opens a document in its default app; programs are refused, as `open_external` refuses them.
pub fn open_file(path: &std::path::Path) {
    // The real name, not a URL's: a `?` or `#` in it must not hide the extension.
    if runs_as_program(&path.to_string_lossy()) { return }
    let mut cmd = opener();
    cmd.arg(path);
    spawn(cmd);
}

/// Shows a file in its folder: selected in Finder and Explorer, the folder itself elsewhere.
pub fn reveal(path: &std::path::Path) {
    #[cfg(target_os = "linux")]
    let cmd = { let mut cmd = command("xdg-open"); cmd.arg(path.parent().unwrap_or(path)); cmd };
    #[cfg(target_os = "macos")]
    let cmd = { let mut cmd = command("open"); cmd.arg("-R").arg(path); cmd };
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        // Explorer parses `/select,"path"` itself; std's quoting of the whole argument confuses it.
        let mut cmd = command("explorer");
        cmd.raw_arg(format!("/select,\"{}\"", path.display()));
        cmd
    };
    spawn(cmd);
}

/// Web pages, and `file:` documents that wouldn't run as programs.
pub(crate) fn openable(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") { return true }
    let Some(path) = lower.strip_prefix("file://") else { return false };
    // The name the OS opens: decoded as the file-URL handler decodes it, without its query,
    // fragment or trailing slash (a macOS bundle is a folder), and without the trailing dots
    // and spaces Windows drops (`x.exe.` is `x.exe`).
    let path = crate::url::percent_decode(path.split(['?', '#']).next().unwrap_or_default());
    let path = path.trim_end_matches(['/', '\\', '.', ' ']);
    !path.is_empty() && !runs_as_program(path)
}

/// Names the OS would run rather than open, by extension.
fn runs_as_program(path: &str) -> bool {
    const EXECUTABLE: [&str; 58] = [".exe", ".bat", ".cmd", ".com", ".ps1", ".msi", ".scr", ".lnk", ".sh", ".app", ".desktop", ".jar",
        ".vbs", ".vbe", ".js", ".jse", ".wsf", ".hta", ".reg", ".command", ".tool", ".pkg", ".appimage", ".run", ".py", ".pl",
        ".cpl", ".msc", ".pif", ".terminal", ".application", ".appref-ms", ".url", ".scf", ".ws", ".msix", ".appx", ".msixbundle", ".appxbundle", ".jnlp", ".mpkg", ".msp", ".sct", ".wsc", ".msu", ".diagcab",
        // Windows shell handlers that open as code or redirect: help, setup, search and settings files, Office add-ins.
        ".website", ".chm", ".inf", ".library-ms", ".search-ms", ".searchconnector-ms", ".settingcontent-ms",
        ".xll", ".xla", ".xlam", ".ppa", ".ppam"];
    let path = path.trim_end_matches(['/', '\\', '.', ' ']).to_ascii_lowercase();
    EXECUTABLE.iter().any(|ext| path.ends_with(ext))
}

/// Starts an app by name or command line. No shell: the text is split into argv, so it
/// can't chain commands.
pub fn launch_app(name: &str) {
    #[cfg(target_os = "linux")]
    {
        let mut argv = tokenize_args(name).into_iter();
        let Some(program) = argv.next() else { return };
        let mut cmd = command(&program);
        cmd.args(argv);
        spawn(cmd);
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = command("open");
        cmd.args(["-a", name]);
        spawn(cmd);
    }
    #[cfg(windows)]
    launch_windows(name);
}

#[cfg(windows)]
fn launch_windows(input: &str) {
    let trimmed = input.trim();
    let has_separator = |s: &str| s.contains(['\\', '/']);
    // UWP apps and schemes, App Paths names ("spotify") and bare executables.
    if trimmed.starts_with("shell:") || !has_separator(trimmed) { return start_process(trimmed) }

    let (exe, args) = crate::command::parse_command(trimmed);
    if args.is_empty() {
        if exe.to_lowercase().ends_with(".url") {
            let content = std::fs::read_to_string(&exe).unwrap_or_default();
            if let Some(url) = content.lines().find_map(|l| l.trim().strip_prefix("URL=").or_else(|| l.trim().strip_prefix("url="))) { open_external(url.trim()) }
            return;
        }
        // The shell's own "open": documents, shortcuts and executables alike.
        return start_process(&exe);
    }

    // Arguments given: spawn exactly, so nothing in them is interpreted.
    let file = exe.rsplit(['\\', '/']).next().unwrap_or(&exe);
    let exe = if file.contains('.') { exe.clone() } else { format!("{exe}.exe") };
    let mut cmd = if exe.to_lowercase().ends_with(".ps1") {
        let mut cmd = command("powershell.exe");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &exe]);
        cmd
    } else {
        // std runs .cmd and .bat through cmd.exe itself, quoting their arguments safely, and
        // refuses arguments it can't quote (`%`, `"`); `spawn` logs that refusal.
        command(&exe)
    };
    cmd.args(args);
    spawn(cmd);
}

/// Opens what a quick app or a workflow entry names: a link, a path, a host or an app.
pub fn open_app(app: &str) {
    let app = app.trim();
    if app.is_empty() { return }
    match classify(app) {
        Target::Url => open_external(app),
        Target::Http => open_external(&format!("http://{app}")),
        Target::Https => open_external(&format!("https://{app}")),
        Target::App => launch_app(app),
    }
}

/// Opens a quick app, or brings its window forward when it has one open. Blocks; call it off the UI thread.
pub fn open_quick_app(app: &QuickApp) {
    if !(raisable(app) && crate::platform::raise_window(|classes| shows(app, classes))) { open_app(&app.launch) }
}

/// Arguments ask for something of their own, a page or a profile, so an entry with any always launches.
fn raisable(app: &QuickApp) -> bool { classify(app.launch.trim()) == Target::App && !app.has_args() }

/// Whether the window with these program or class names is the app's. Chrome gives a web app's
/// window its own class too, but the first name is `crx_` and the app's id: that one isn't the browser.
fn shows(app: &QuickApp, classes: &[String]) -> bool { !classes.iter().any(|c| c.starts_with("crx_")) && app.owns(classes) }

#[derive(Debug, PartialEq, Eq)]
enum Target { Url, Http, Https, App }

fn classify(app: &str) -> Target {
    let lower = app.to_ascii_lowercase();
    if ["http://", "https://", "file://"].iter().any(|p| lower.starts_with(p)) { return Target::Url }
    if app.contains(['\\', '/']) || lower.ends_with(".exe") || app.starts_with("shell:") { return Target::App }
    // An IPv4 address or localhost: dev servers rarely run https.
    let host = app.split(':').next().unwrap_or(app);
    let port_ok = app.split_once(':').is_none_or(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let ipv4 = host.split('.').count() == 4 && host.split('.').all(|o| (1..=3).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_digit()));
    if port_ok && (ipv4 || host.eq_ignore_ascii_case("localhost")) { return Target::Http }
    // A bare domain must end in two or more letters, so python3.11 isn't one.
    if let Some((name, tld)) = app.rsplit_once('.')
        && !name.is_empty()
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return Target::Https;
    }
    Target::App
}

pub fn open_music_player(source: &str) {
    if source.is_empty() { return }
    if source.contains("Apple") { open_app("Music") } else { open_app(source) }
}

/// Writes a hidden `.desktop` file named for the app id, unless a package installed one: a
/// Wayland portal serves GlobalShortcuts (the hotkey) only to an app id naming an installed one.
#[cfg(target_os = "linux")]
pub fn install_desktop_entry(app_id: &str) {
    let name = format!("{app_id}.desktop");
    if xdg_data_dirs().iter().any(|d| d.join("applications").join(&name).exists()) { return }
    let (Some(exe), Some(home)) = (own_exe(), rune::dirs::home()) else { return };
    let file = xdg_data_home(&home).join("applications").join(name);
    let entry = desktop_entry(&exe, "A Dynamic Island for All", "NoDisplay=true\n");
    if std::fs::read_to_string(&file).is_ok_and(|old| old == entry) { return }
    if let Err(e) = set_file(&file, Some(entry)) { eprintln!("Ripple: failed to write {}: {e}", file.display()) }
}

// --- Installed apps (Search results, and suggestions for Settings' app fields) ---

/// `.desktop` files in the XDG applications folders, as (Name, Exec without field codes).
#[cfg(target_os = "linux")]
pub fn discover_apps() -> Vec<QuickApp> {
    let data_home = xdg_data_home(&rune::dirs::home().unwrap_or_default());
    let dirs = std::iter::once(data_home.clone())
        .chain(xdg_data_dirs())
        .chain([data_home.join("flatpak/exports/share"), "/var/lib/flatpak/exports/share".into()]);
    let mut seen = std::collections::HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir.join("applications")) else { continue };
        for entry in entries.flatten() {
            // The first folder wins for a desktop-file id, as XDG says.
            if !seen.insert(entry.file_name()) { continue }
            if let Some(app) = std::fs::read_to_string(entry.path()).ok().and_then(|t| parse_desktop(&t)) { apps.push(app) }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name && a.launch == b.launch);
    apps
}

/// One `.desktop` file's app, or None when it is hidden or not an app.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn parse_desktop(text: &str) -> Option<QuickApp> {
    let (mut name, mut exec, mut app, mut in_entry) = (None, None, false, false);
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') { in_entry = line == "[Desktop Entry]"; continue }
        if !in_entry { continue }
        let Some((k, v)) = line.split_once('=') else { continue };
        match (k.trim(), v.trim()) {
            ("Name", v) => name = Some(v.to_string()),
            ("Exec", v) => exec = Some(v.to_string()),
            ("Type", v) => app = v == "Application",
            // Terminal apps would start with no terminal to show them.
            ("NoDisplay" | "Hidden" | "Terminal", "true") => return None,
            _ => {}
        }
    }
    // %f, %U and the like are filled in by a launcher with files; there are none here.
    let exec = tokenize_args(&exec?).into_iter().filter(|a| !(a.len() == 2 && a.starts_with('%'))).collect::<Vec<_>>();
    if !app || exec.is_empty() { return None }
    // Back to one string `launch_app` splits again: tokens with spaces stay quoted.
    let launch = exec.iter().map(|a| if a.contains(char::is_whitespace) { format!("\"{a}\"") } else { a.clone() }).collect::<Vec<_>>().join(" ");
    Some(QuickApp { name: name?, launch })
}

// --- File search: the OS's own index ---

/// Files and folders whose name (or, where the index does, content) matches `query`, from
/// Spotlight, Windows Search, GNOME's LocalSearch/Tracker or KDE's Baloo. Empty when there's no index.
#[cfg(target_os = "linux")]
pub fn find_files(query: &str, limit: usize) -> Vec<std::path::PathBuf> {
    let n = limit.to_string();
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_ascii_uppercase().contains("KDE"));
    // `--` keeps a query that starts with `-` from reading as an option.
    let baloo = || ["baloosearch6", "baloosearch"].iter().find_map(|b| output(b, &["-l", &n, "--", query])).map(|o| baloo_paths(&o));
    let tracker = || ["localsearch", "tracker3"].iter().find_map(|t| output(t, &["search", "-f", "-l", &n, "--", query])).map(|o| tracker_paths(&o));
    let found = if kde { baloo().or_else(tracker) } else { tracker().or_else(baloo) };
    found.unwrap_or_default().into_iter().take(limit).collect()
}

/// `baloosearch` prints one path a line, then how long it took.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn baloo_paths(out: &str) -> Vec<std::path::PathBuf> {
    out.lines().map(str::trim).filter(|l| l.starts_with('/')).map(Into::into).collect()
}

/// `localsearch search` prints a heading, then indented `file://` URIs.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn tracker_paths(out: &str) -> Vec<std::path::PathBuf> {
    out.lines().filter_map(|l| l.trim().strip_prefix("file://")).map(|p| crate::url::percent_decode(p).into()).collect()
}

#[cfg(target_os = "macos")]
pub fn find_files(query: &str, limit: usize) -> Vec<std::path::PathBuf> {
    let home = rune::dirs::home().unwrap_or_else(|| "/".into());
    let out = output("mdfind", &["-onlyin", &home.to_string_lossy(), "-name", query]).unwrap_or_default();
    out.lines().filter(|l| !l.is_empty()).take(limit).map(Into::into).collect()
}

#[cfg(windows)]
pub fn find_files(query: &str, limit: usize) -> Vec<std::path::PathBuf> {
    // Its own process: a slow index query mustn't hold up the pollers' shared one.
    static SERVER: PsSlot = std::sync::Mutex::new(None);
    // The query is a PowerShell literal, then a SQL literal with LIKE's wildcards bracketed.
    let script = format!(r#"
$q = '{}' -replace '([\[%_])', '[$1]' -replace "'", "''"
$c = New-Object -ComObject ADODB.Connection
$c.Open("Provider=Search.CollatorDSO;Extended Properties='Application=Windows';")
$r = $c.Execute("SELECT TOP {limit} System.ItemPathDisplay FROM SYSTEMINDEX WHERE SCOPE='file:' AND System.FileName LIKE '%" + $q + "%'")
while (-not $r.EOF) {{ $r.Fields.Item('System.ItemPathDisplay').Value; $r.MoveNext() }}
$c.Close()
"#, ps_quote(query));
    powershell_in(&SERVER, &script).lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().into()).collect()
}

/// `.app` bundles in the Applications folders; `open -a` takes the name.
#[cfg(target_os = "macos")]
pub fn discover_apps() -> Vec<QuickApp> {
    let home = rune::dirs::home().unwrap_or_default();
    let dirs = ["/Applications".into(), "/Applications/Utilities".into(), "/System/Applications".into(), "/System/Applications/Utilities".into(), home.join("Applications")];
    let mut apps: Vec<QuickApp> = dirs.iter().filter_map(|d: &std::path::PathBuf| std::fs::read_dir(d).ok()).flatten().flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".app").map(|n| QuickApp { name: n.into(), launch: n.into() }))
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps.dedup_by(|a, b| a.name == b.name);
    apps
}


/// Start Menu shortcuts and Store apps as (name, launch target), sorted by name.
#[cfg(windows)]
pub fn discover_apps() -> Vec<QuickApp> {
    const START_MENU: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$shell   = New-Object -ComObject WScript.Shell
$dirs    = @("$env:ProgramData\Microsoft\Windows\Start Menu\Programs","$env:APPDATA\Microsoft\Windows\Start Menu\Programs")
$results = [System.Collections.Generic.List[object]]::new()
foreach ($dir in $dirs) {
  if (-not (Test-Path $dir)) { continue }
  Get-ChildItem $dir -Recurse -Filter '*.lnk' -EA SilentlyContinue | ForEach-Object {
    try {
      $target = $shell.CreateShortcut($_.FullName).TargetPath
      if ($target -and $target.EndsWith('.exe') -and
          $target -notlike '*\explorer.exe' -and
          $target -notmatch 'WindowsApps' -and
          (Test-Path $target -EA SilentlyContinue)) {
        $results.Add([PSCustomObject]@{ name = $_.BaseName; launch = $target })
      }
    } catch {}
  }
}
@($results) | ConvertTo-Json -Compress -Depth 2
"#;
    // Store apps have an AppID of the form PackageFamilyName!AppId.
    const STORE: &str = r#"
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$results = [System.Collections.Generic.List[object]]::new()
Get-StartApps -EA SilentlyContinue | ForEach-Object {
  if ($_.AppID -match '.+!.+') {
    $results.Add([PSCustomObject]@{ name = $_.Name; launch = 'shell:AppsFolder\' + $_.AppID })
  }
}
@($results) | ConvertTo-Json -Compress -Depth 2
"#;
    let list = |script: &str| -> Vec<QuickApp> {
        // ConvertTo-Json writes a lone result as an object, not an array.
        // Its own process: these scans take seconds and would hold up the pollers' shared one.
        let out = output("powershell", &["-NoProfile", "-EncodedCommand", &ps_encode(script)]).unwrap_or_default();
        match serde_json::from_str::<serde_json::Value>(&out) {
            Ok(serde_json::Value::Array(items)) => items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect(),
            Ok(v) => serde_json::from_value(v).ok().into_iter().collect(),
            Err(_) => Vec::new(),
        }
    };
    let mut seen = std::collections::HashSet::new();
    let mut apps: Vec<QuickApp> = list(START_MENU).into_iter().chain(list(STORE))
        .filter(|a| !a.name.is_empty() && !a.launch.is_empty() && seen.insert(a.launch.to_lowercase()))
        .collect();
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_rates_wait_for_a_cpu_baseline() {
        let mut monitor = Monitor::new();
        // Fix the baseline's age so scheduling delays cannot change which path is tested.
        monitor.at = std::time::Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(monitor.ready_in(), sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        assert!(monitor.sample().is_none());
        monitor.at = std::time::Instant::now() - sysinfo::MINIMUM_CPU_UPDATE_INTERVAL;
        assert!(monitor.ready_in().is_zero());
        assert!(monitor.sample().is_some());
    }

    #[test]
    fn float_peak_is_the_loudest_sample_within_full_scale() {
        assert_eq!(float_peak(&[]), 0.0);
        assert_eq!(float_peak(&[0.1, -0.5, 0.25]), 0.5);
        assert_eq!(float_peak(&[f32::NAN, 0.2]), 0.2);
        assert_eq!(float_peak(&[-1.7]), 1.0);
    }

    #[test]
    fn pcm_peak_is_the_loudest_sample() {
        assert_eq!(pcm_peak(&[]), 0.0);
        let pcm: Vec<u8> = [100i16, -16384, 8192].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(pcm_peak(&pcm), 0.5);
        assert_eq!(pcm_peak(&i16::MIN.to_le_bytes()), 1.0);
    }

    #[test]
    fn the_lan_address_is_a_real_cards_private_one() {
        let ip = |s: &str| s.parse::<std::net::Ipv4Addr>().unwrap();
        let card = |name: &str, real: bool, a: &[&str]| (name.to_string(), real, a.iter().map(|a| ip(a)).collect::<Vec<_>>());
        let (docker, vpn) = (card("docker0", false, &["172.17.0.1"]), card("wg0", false, &["10.2.0.2"]));
        let (wifi, wired) = (card("wlan0", true, &["192.168.1.9"]), card("eth0", true, &["192.168.1.7"]));
        let all = [docker.clone(), vpn.clone(), wifi, wired];
        assert_eq!(local_address(&all, Some(ip("192.168.1.9"))), Some(ip("192.168.1.9")), "the one in use");
        assert_eq!(local_address(&all, Some(ip("10.2.0.2"))), Some(ip("192.168.1.7")), "a VPN takes the route, not the phone");
        assert_eq!(local_address(&all, None), Some(ip("192.168.1.7")), "no internet");
        assert_eq!(local_address(&[docker.clone(), vpn], Some(ip("10.2.0.2"))), None);
        assert_eq!(local_address(&[docker.clone(), card("eth0", true, &["203.0.113.5", "169.254.1.1"])], Some(ip("203.0.113.5"))), None, "a public address is not the local network");
        assert_eq!(local_address(&[docker, card("eth0", true, &[]), card("br0", false, &["192.168.1.7"])], Some(ip("192.168.1.7"))), Some(ip("192.168.1.7")), "its card is in a bridge");
    }

    #[test]
    fn free_space_is_known_for_a_folder_and_not_for_a_missing_one() {
        assert!(free_space(&std::env::temp_dir()).is_some_and(|f| f > 0));
        assert_eq!(free_space(std::path::Path::new("/no/such/folder")), None);
    }

    #[test]
    fn top_adds_up_processes_by_name_and_keeps_the_largest() {
        let procs = [("a", 1.0), ("b", 5.0), ("a", 4.5), ("c", 0.5), ("d", 2.0)].map(|(n, v)| (n.to_string(), v));
        assert_eq!(top(procs.into_iter(), 2), [("a".to_string(), 5.5), ("b".to_string(), 5.0)]);
    }

    #[cfg(windows)]
    #[test]
    fn powershell_scripts_share_one_process_and_keep_their_lines() {
        assert_eq!(powershell("1 + 1"), "2");
        assert_eq!(powershell("$a = 'é'\nreturn @($a, 'b')"), "é\nb");
        assert_eq!(powershell("throw 'x'"), "");
        assert_eq!(powershell("@(1).Count -gt 0"), "True");
    }

    #[cfg(windows)]
    #[test]
    fn the_levels_script_quits_when_ripple_does() {
        use std::io::BufRead;
        let mut ripple = command("powershell").args(["-NoProfile", "-Command", "Start-Sleep 120"]).stdin(Stdio::null()).spawn().unwrap();
        let mut levels = command("powershell").args(["-NoProfile", "-EncodedCommand", &ps_encode(&windows_levels(ripple.id()))])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut lines = std::io::BufReader::new(levels.stdout.take().unwrap()).lines();
        let read = lines.by_ref().take(3).map_while(Result::ok).count();
        ripple.kill().unwrap();
        ripple.wait().unwrap();
        drop(lines);
        let quit = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            levels.try_wait().unwrap().is_some()
        });
        let _ = levels.kill();
        assert_eq!((read, quit), (3, true), "it runs on while Ripple does, then quits");
    }

    #[test]
    fn volume_and_brightness_read_as_percents() {
        assert_eq!(parse_wpctl("Volume: 0.45"), Some((45, false)));
        assert_eq!(parse_wpctl("Volume: 0.45 [MUTED]"), Some((45, true)));
        assert_eq!(parse_wpctl("Volume: 1.50"), Some((100, false)));
        assert_eq!(parse_wpctl("Could not connect to PipeWire"), None);
        assert_eq!(first_percent("Volume: front-left: 29491 /  45% / -20.81 dB"), Some(45));
        assert_eq!(parse_levels("37 80"), (Some(37), Some(80)));
        assert_eq!(parse_levels("37 -1"), (Some(37), None));
        assert_eq!(parse_levels("-1 "), (None, None));
        assert_eq!(parse_levels("50"), (Some(50), None));
        assert_eq!(parse_levels("missing value"), (None, None));
    }

    #[test]
    fn connectivity_reads_none_and_limited_as_offline() {
        assert_eq!((connectivity("full\n"), connectivity("portal")), (Some(true), Some(true)));
        assert_eq!((connectivity("none"), connectivity("limited")), (Some(false), Some(false)));
        assert_eq!(connectivity("unknown"), None);
        let head = "Iface\tDestination\tGateway\tFlags\n";
        assert!(default_route(&format!("{head}wlan0\t00000000\t0102A8C0\t0003\nwlan0\t0002A8C0\t00000000\t0001")));
        assert!(!default_route(&format!("{head}wlan0\t0002A8C0\t00000000\t0001")));
    }

    #[test]
    fn progress_needs_a_length_and_stays_within_it() {
        assert_eq!(progress(Some(30.5), Some(200.0)), Some((30, 200)));
        assert_eq!(progress(Some(250.0), Some(200.0)), Some((200, 200)));
        assert_eq!(progress(None, Some(200.0)), Some((0, 200)));
        assert_eq!(progress(Some(30.0), Some(0.0)), None);
        assert_eq!(progress(Some(30.0), None), None);
    }

    #[test]
    fn desktop_files_give_visible_apps_without_field_codes() {
        let app = parse_desktop("[Desktop Entry]\nType=Application\nName=Code\nName[de]=Kode\nExec=\"/opt/my code/code\" --new %F\n[Desktop Action new]\nName=New Window\nExec=code -n");
        assert_eq!(app, Some(QuickApp { name: "Code".into(), launch: "\"/opt/my code/code\" --new".into() }));
        assert_eq!(parse_desktop("[Desktop Entry]\nType=Application\nName=X\nExec=x\nNoDisplay=true"), None);
        assert_eq!(parse_desktop("[Desktop Entry]\nType=Link\nName=X\nExec=x"), None);
        assert_eq!(parse_desktop("[Desktop Entry]\nType=Application\nName=htop\nExec=htop\nTerminal=true"), None);
    }

    #[test]
    fn index_search_output_becomes_paths() {
        assert_eq!(baloo_paths("/home/me/a b.txt\n/home/me/c\nElapsed: 1.2 msecs\n"), ["/home/me/a b.txt", "/home/me/c"].map(std::path::PathBuf::from));
        assert_eq!(tracker_paths("Files:\n  file:///home/me/a%20b.txt\n  file:///home/me/c\n"), ["/home/me/a b.txt", "/home/me/c"].map(std::path::PathBuf::from));
    }

    #[test]
    fn quick_app_entries_open_as_links_hosts_or_apps() {
        assert_eq!(classify("https://example.com/a?b=1&c=2"), Target::Url);
        assert_eq!(classify("file:///home/me/notes.pdf"), Target::Url);
        assert_eq!(classify(r"C:\Program Files\App\app.exe"), Target::App);
        assert_eq!(classify("notepad.exe"), Target::App);
        assert_eq!(classify("shell:AppsFolder\\Some.App!Id"), Target::App);
        assert_eq!(classify("192.168.1.1"), Target::Http);
        assert_eq!(classify("localhost:5173"), Target::Http);
        assert_eq!(classify("docs.google.com"), Target::Https);
        assert_eq!(classify("python3.11"), Target::App);
        assert_eq!(classify("Spotify"), Target::App);
        assert_eq!(classify("Apple Music"), Target::App);
    }

    #[test]
    fn a_quick_app_without_arguments_looks_for_its_open_window() {
        let app = |name: &str, launch: &str| QuickApp { name: name.into(), launch: launch.into() };
        assert!(raisable(&app("Firefox", "firefox")) && raisable(&app("Code", "\"/opt/my code/code\"")) && raisable(&app("Chrome", r"C:\Program Files\Google\Chrome\chrome.exe")));
        assert!(!raisable(&app("Private", "firefox --private-window")) && !raisable(&app("Work", r"C:\Program Files\Code\Code.exe C:\work")), "arguments always launch");
        assert!(!raisable(&app("Docs", "docs.google.com")) && !raisable(&app("Docs", "https://docs.google.com")), "links open as before");

        let shows = |app: &QuickApp, classes: &[&str]| shows(app, &classes.iter().map(|c| c.to_string()).collect::<Vec<_>>());
        let chrome = app("Google Chrome", "/usr/bin/google-chrome-stable");
        assert!(shows(&chrome, &["google-chrome", "Google-chrome"]));
        assert!(!shows(&chrome, &["crx_agimnkijcaahngcdmfeangaknmldooml", "Google-chrome"]), "a web app's window");
        assert!(!shows(&chrome, &["Navigator", "firefox"]) && !shows(&chrome, &[]));
    }

    #[test]
    fn only_web_pages_and_documents_open() {
        assert!(openable("https://example.com/a?b=1&c=2"));
        assert!(openable("file:///home/me/notes.pdf"));
        assert!(!openable("file:///x/Foo.app/"));
        assert!(!openable("file:///C:/x.exe#a"));
        assert!(!openable("file:///C:/x.exe?"));
        assert!(!openable("file:///C:/run.vbs"));
        assert!(!openable("file:///C:/x.exe."));
        assert!(!openable("file:///C:/x.exe%20"));
        assert!(!openable("file:///C:/x%2Eexe"));
        assert!(!openable("file:///Users/me/run.command"));
        assert!(!openable("file:///home/me/Tool.AppImage"));
        assert!(!openable("file:///C:/Users/me/Desktop/site.url"));
        assert!(!openable("file:///C:/x/setup.application"));
        assert!(!openable("file:///C:/x/help.chm"));
        assert!(!openable("file:///C:/x/invoice.jnlp"));
        assert!(!openable("file:///C:/x/addin.xll"));
        assert!(!openable("javascript:alert(1)"));
        assert!(!openable("file://"));
    }

    #[test]
    fn finds_the_wifi_device_whatever_its_name() {
        let ports = "\nHardware Port: Ethernet\nDevice: en0\nEthernet Address: aa\n\nHardware Port: Wi-Fi\nDevice: en1\nEthernet Address: bb\n";
        assert_eq!(wifi_device_in(ports).as_deref(), Some("en1"));
        assert_eq!(wifi_device_in("Hardware Port: AirPort\nDevice: en2").as_deref(), Some("en2"));
        assert_eq!(wifi_device_in("Hardware Port: Ethernet\nDevice: en0"), None);
    }

    #[test]
    fn powershell_strings_double_every_quote_it_ends_on() {
        assert_eq!(ps_quote("it's"), "it''s");
        assert_eq!(ps_quote("x\u{2019}; calc; \u{2019}"), "x\u{2019}\u{2019}; calc; \u{2019}\u{2019}");
    }

    #[test]
    fn a_tool_reads_as_its_output_or_as_failed() {
        assert_eq!(output("sh", &["-c", "echo hi"]).as_deref(), Some("hi"));
        assert_eq!(output("sh", &["-c", "exit 3"]), None);
        assert_eq!(output("ripple-no-such-program", &[]), None);
    }

    #[test]
    #[cfg(unix)]
    fn a_slow_tool_is_killed_at_the_callers_deadline() {
        let started = std::time::Instant::now();
        // exec keeps the sleeper in the child process, so timing out kills it too.
        assert_eq!(command_output(command("sh").args(["-c", "exec sleep 30"]), std::time::Duration::from_millis(100)), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "the caller's deadline must replace the default 30 seconds");
    }

    /// Asks this machine's media player, battery, Bluetooth, camera and microphone, as the
    /// Island's pollers do. CI runs it on every OS with `-- --ignored probes`.
    #[test]
    #[ignore = "asks the real OS"]
    fn probes_answer_on_this_machine() {
        let started = std::time::Instant::now();
        let battery = battery();
        assert!(battery.is_none_or(|(percent, _)| percent <= 100));
        let track = media("");
        let (bluetooth, camera, microphone) = (crate::bluetooth::connected(), camera_in_use(), microphone(false).0);
        println!("battery={battery:?} media={track:?} bluetooth={bluetooth:?} camera={camera} microphone={microphone}");
        assert!(started.elapsed() < TIMEOUT * 5, "a hung tool must time out");
    }

    #[test]
    fn desktop_entry_paths_are_escaped() {
        assert_eq!(desktop_exec("/opt/Ripple/ripple"), r#""/opt/Ripple/ripple""#);
        assert_eq!(desktop_exec(r#"/a "b"/$c`d`/100%\e"#), r#""/a \\"b\\"/\\$c\\`d\\`/100%%\\\\e""#);
    }

    #[test]
    fn the_playing_player_wins_over_idle_ones() {
        let pick = |out: &str, prefer: &str| pick_player(&players(out), prefer).map(|p| p[0].to_string());
        let out = "firefox||Paused||Tab||A||||\nspotify||Playing||Song||B||Album||https://i/1\nchromium||Stopped||||||||";
        assert_eq!(pick(out, "").as_deref(), Some("spotify"));
        assert_eq!(pick("firefox||Stopped||Tab||A||||\nvlc||Paused||Film||||||", "").as_deref(), Some("vlc"));
        assert_eq!(pick("chromium||Stopped||||||||", ""), None);
        assert_eq!(pick("", ""), None);
        // Two instances of one app keep apart, so controls reach the playing one.
        let two = "chromium.instance11||Paused||Idle||A||||\nchromium.instance42||Playing||Song||B||||";
        assert_eq!(pick(two, "").as_deref(), Some("chromium.instance42"));
    }

    #[test]
    fn a_chosen_player_shows_until_it_stops_and_several_playing_offer_a_choice() {
        let pick = |out: &str, prefer: &str| pick_player(&players(out), prefer).map(|p| p[0].to_string());
        let both = "firefox||Playing||Video||A||||\nspotify||Playing||Song||B||||\nvlc||Paused||Film||||||";
        assert_eq!(pick(both, "").as_deref(), Some("firefox"));
        assert_eq!(pick(both, "spotify").as_deref(), Some("spotify"));
        assert_eq!(pick(both, "vlc").as_deref(), Some("firefox"), "paused, the choice gives way to one playing");
        assert_eq!(pick("firefox||Paused||Video||A||||\nvlc||Paused||Film||||||", "vlc").as_deref(), Some("vlc"), "paused with nothing playing, it stays");
        assert_eq!(pick("vlc||Stopped||Film||||||\nspotify||Playing||Song||B||||", "vlc").as_deref(), Some("spotify"));
        assert_eq!(pick(both, "gone").as_deref(), Some("firefox"));
        let ids = |all: &[(&'static str, bool)], shown| choices(all.iter().copied(), shown);
        assert_eq!(ids(&[("firefox", true), ("spotify", true), ("vlc", false)], "spotify"), ["firefox", "spotify"]);
        assert_eq!(ids(&[("firefox", true), ("vlc", false)], "vlc"), ["firefox", "vlc"], "the paused choice stays offered");
        assert!(ids(&[("firefox", true), ("vlc", false)], "firefox").is_empty(), "one player is no choice");
        assert_eq!(player_name("chromium.instance42"), "Chromium");
        assert_eq!(player_name("Spotify.exe"), "Spotify");
        assert_eq!(player_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "ZuneMusic");
        assert_eq!(player_name("firefox.instance_1_23"), "Firefox");
        assert_eq!(player_name(""), "");
        assert_eq!(player_name("音楽"), "音楽");
        assert_eq!(player_name("C:\\Music\\音楽.exe"), "C:\\Music\\音楽");
    }

    #[test]
    fn only_a_running_stream_from_a_real_source_records_and_names_its_app() {
        let sources = r#"[{"index":50,"name":"alsa_input.usb-mic"},{"index":51,"name":"alsa_output.headset.monitor"}]"#;
        let stream = |source: u32, corked: bool, pid: &str| format!(r#"[{{"index":7,"source":{source},"corked":{corked},"properties":{{"application.process.id":"{pid}","application.process.binary":"zoom"}}}}]"#);
        let zoom = Some(vec![("zoom".to_string(), Some("50".into()))]);
        assert_eq!(pulse_recorders(&stream(50, false, "100"), sources, 1, false), Some(vec![Recorder::default()]));
        let identify = |streams: &str| pulse_recorders(streams, sources, 1, true);
        assert_eq!(identify(&stream(50, false, "100")), zoom);
        assert_eq!(identify(&stream(50, true, "100")), Some(vec![]), "a corked stream is paused");
        assert_eq!(identify(&stream(51, false, "100")), Some(vec![]), "a sink's monitor carries playback, not a mic");
        assert_eq!(identify(&stream(50, false, "1")), Some(vec![]), "Ripple's own stream");
        assert_eq!(identify(r#"[{"source":50,"properties":{"application.name":"Firefox"}}]"#), Some(vec![("Firefox".into(), Some("50".into()))]), "no binary: its name");
        assert_eq!(identify("[]"), Some(vec![]));
        assert_eq!(identify("Unknown option -f"), None, "old pactl falls back");
    }

    #[test]
    fn hosted_recorders_use_the_apps_identity_for_call_detection() {
        use crate::calls::{self, App};
        let sources = r#"[{"index":50,"name":"alsa_input.usb-mic"}]"#;
        for (binary, name, expected, app) in [
            ("electron", "Slack", "Slack", App::Slack),
            ("node", "teams-for-linux", "teams-for-linux", App::Teams),
            ("firefox", "Slack", "firefox", App::Browser),
        ] {
            let streams = serde_json::json!([{"source":50,"properties":{
                "application.process.binary":binary,"application.name":name
            }}]).to_string();
            let recording = pulse_recorders(&streams, sources, 1, true).unwrap();
            assert_eq!(recording, vec![(expected.into(), Some("50".into()))]);
            assert_eq!(calls::detect(&recording), Some((app, Some("50"))));
        }
    }

    #[test]
    fn an_x_drag_ends_on_release_or_when_its_grab_goes() {
        assert!(drag_ended(false, || unreachable!("the grab isn't asked once released")));
        assert!(!drag_ended(true, || true));
        assert!(drag_ended(true, || false), "XWayland's stale button: the source let go");
    }

    #[test]
    fn a_held_press_that_moves_and_is_offered_files_is_a_drag() {
        let t = (4, 4);
        let (p, _) = press_step(Press::Up, true, (100, 100), t, true, false);
        assert_eq!(p, Press::Down { from: (100, 100), watch: true });
        assert_eq!(press_step(p, true, (101, 101), t, false, false), (p, None), "inside half the threshold");
        let (p, change) = press_step(p, true, (103, 100), t, false, false);
        assert_eq!((p, change), (Press::Sensing, None));
        assert_eq!(press_step(p, true, (150, 100), t, false, false), (Press::Sensing, None), "no files offered yet");
        let (p, change) = press_step(p, true, (150, 100), t, false, true);
        assert_eq!((p, change), (Press::Drag, Some(true)));
        assert_eq!(press_step(p, true, (300, 100), t, false, false), (Press::Drag, None));
        assert_eq!(press_step(p, false, (300, 100), t, false, false), (Press::Up, Some(false)));
        // A press over Ripple or a full screen app is never sensed; one released while sensing ends quietly.
        let unwatched = Press::Down { from: (0, 0), watch: false };
        assert_eq!(press_step(unwatched, true, (200, 200), t, false, true), (unwatched, None));
        assert_eq!(press_step(Press::Sensing, false, (0, 0), t, false, true), (Press::Up, None));
    }

    #[test]
    fn pmset_output_gives_percent_and_power_source() {
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=4653155)\t100%; charged; 0:00 remaining present: true";
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=4653155)\t87%; discharging; 4:12 remaining present: true";
        assert_eq!(parse_pmset(ac), Some((100, true)));
        assert_eq!(parse_pmset(battery), Some((87, false)));
        assert_eq!(parse_pmset("Now drawing from 'AC Power'"), None);
    }
}
