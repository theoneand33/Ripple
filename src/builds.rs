//! Builds as live activities: `ripple build …` is a hook any build script or tool can call. It
//! keeps each build as a file in a `builds` folder beside prefs.json, and the running Island shows
//! what it finds there. Files, not a socket, as with `ripple notify`.
//!
//! A file's modified time is the build's last sign of life: `run` touches its own every `BEAT`,
//! and an ended build shows for a moment after it.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Names the build to the commands `ripple build run` starts, so they report on that one.
const ID: &str = "RIPPLE_BUILD_ID";
const BEAT: Duration = Duration::from_secs(2);
/// A build under `run` with no beat for this long was killed with its wrapper.
const GONE: Duration = Duration::from_secs(10);
/// A script's build that said nothing for this long died without `pass` or `fail`.
const STALE: Duration = Duration::from_secs(3600);
const PASSED: Duration = Duration::from_secs(5);
/// Longer than a pass: it is the one that needs the user.
const FAILED: Duration = Duration::from_secs(30);
/// The file `Entry::lock` locks.
const LOCK: &str = "lock";
/// The longest name kept; the Island shows less.
const NAME: usize = 80;

const USAGE: &str = "Usage:
  ripple build run [--name NAME] [--] COMMAND [ARGS...]
  ripple build start [NAME]
  ripple build progress PERCENT
  ripple build pass | fail | cancel
All but run take --id ID, to tell apart builds in one folder.";

/// In the order the Island shows them: a result goes before what still runs.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Failed,
    Passed,
    /// The percent done, when the build says.
    Running(Option<u8>),
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Build {
    /// The file's name.
    #[serde(skip)]
    pub key: u64,
    pub name: String,
    pub state: State,
    /// Unix ms.
    started: i64,
    /// Under `run`, whose exit code decides how it ends.
    held: bool,
}

impl Build {
    /// A script's build, starting now. Its name shows on one line, so line breaks become spaces.
    pub fn new(key: u64, name: &str, state: State) -> Self {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        Build { key, name: name.chars().take(NAME).collect(), state, started: crate::date::now_ms(), held: false }
    }

    /// How long after its last sign of life it still shows.
    fn shows_for(&self) -> Duration {
        match self.state {
            State::Failed => FAILED,
            State::Passed => PASSED,
            State::Running(_) if self.held => GONE,
            State::Running(_) => STALE,
        }
    }

    pub fn ended(&self) -> bool { !matches!(self.state, State::Running(_)) }

    /// Beside the time: short, the part that changes first, so a long name is what gets cut.
    /// `named` is false while presenting, when which build it is stays hidden.
    pub fn label(&self, named: bool) -> String {
        let name: &str = if named { &self.name } else { "Build" };
        let label = match self.state {
            State::Failed => format!("Failed · {name}"),
            State::Passed => format!("Passed · {name}"),
            State::Running(Some(p)) => format!("{p}% · {name}"),
            State::Running(None) => name.into(),
        };
        crate::tabs::clip(&label, 15)
    }

    pub fn spoken(&self, named: bool) -> String {
        match self.state {
            State::Failed if !named => "Build failed".into(),
            State::Passed if !named => "Build passed".into(),
            State::Running(Some(p)) if !named => format!("Building, {p}%"),
            State::Running(None) if !named => "Building".into(),
            State::Failed => format!("Build failed: {}", self.name),
            State::Passed => format!("Build passed: {}", self.name),
            State::Running(Some(p)) => format!("Building {}, {p}%", self.name),
            State::Running(None) => format!("Building {}", self.name),
        }
    }
}

fn age(path: &Path) -> Option<Duration> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(SystemTime::now().duration_since(modified).unwrap_or_default())
}

/// The builds to show now, results first, then the oldest. A result goes once a build of that
/// name starts after it: a rerun is the news then. Files long done with are deleted.
pub fn read(app_dir: &Path) -> Vec<Build> {
    let Ok(entries) = std::fs::read_dir(app_dir.join("builds")) else { return Vec::new() };
    let found: Vec<(Build, Duration)> = entries.flatten().filter_map(|e| {
        let path = e.path();
        // The lock is no build, and one deleted while held would let a second be taken.
        if path.file_name()? == LOCK { return None }
        let age = age(&path)?;
        if age > STALE { let _ = std::fs::remove_file(&path); return None }
        if path.extension()? != "json" { return None }
        let key = u64::from_str_radix(path.file_stem()?.to_str()?, 16).ok()?;
        let build = Build { key, ..serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()? };
        Some((build, age))
    }).collect();
    let now = crate::date::now_ms();
    // Against every build, shown or not: a failure mustn't come back once the pass after it goes.
    let rerun = |b: &Build, age: Duration| b.ended() && found.iter().any(|(o, _)| o.key != b.key && o.name == b.name && o.started > now - age.as_millis() as i64);
    let mut builds: Vec<Build> = found.iter().filter(|(b, age)| *age <= b.shows_for() && !rerun(b, *age)).map(|(b, _)| b.clone()).collect();
    // `min` puts every running build in one place, whatever its percent.
    builds.sort_by_key(|b| (b.state.min(State::Running(None)), b.started, b.key));
    builds
}

/// One build's file.
struct Entry(PathBuf);

impl Entry {
    /// Hashed, since an id is any text, such as a path.
    fn new(app_dir: &Path, id: &str) -> Self {
        let mut hash = std::hash::DefaultHasher::new();
        id.hash(&mut hash);
        Entry(app_dir.join("builds").join(format!("{:016x}.json", hash.finish())))
    }

    fn build(&self) -> Option<Build> { serde_json::from_str(&std::fs::read_to_string(&self.0).ok()?).ok() }

    /// The build there, running or just ended, unless its time to show is over.
    fn current(&self) -> Option<Build> { self.build().filter(|b| age(&self.0).is_some_and(|age| age <= b.shows_for())) }

    /// The build there, if it still runs.
    fn running(&self) -> Option<Build> { self.current().filter(|b| !b.ended()) }

    /// Held while a build is read and written back, so a report can't undo the result `run` writes
    /// meanwhile. None where files can't be locked: the build still shows.
    fn lock(&self) -> Option<std::fs::File> {
        let dir = self.0.parent()?;
        std::fs::create_dir_all(dir).ok()?;
        let file = std::fs::File::options().create(true).append(true).open(dir.join(LOCK)).ok()?;
        file.lock().ok()?;
        Some(file)
    }

    fn write(&self, build: &Build) -> std::io::Result<()> { crate::paths::write_atomic(&self.0, serde_json::to_string(build)?) }

    fn touch(&self) -> std::io::Result<()> { std::fs::File::options().write(true).open(&self.0)?.set_modified(SystemTime::now()) }

    /// Applies a script's report. `name` is for a build that has none yet.
    fn report(&self, report: Report, name: &str) -> std::io::Result<()> {
        let _lock = self.lock();
        // Each `run` has its own id, so a report after its result is late, not a new build.
        if self.build().is_some_and(|b| b.held && b.ended()) { return Ok(()) }
        // So is progress while a script's result shows. After that it starts the next build.
        if matches!(report, Report::Progress(_)) && self.current().is_some_and(|b| b.ended()) { return Ok(()) }
        let running = self.running();
        let held = running.as_ref().is_some_and(|b| b.held);
        let build = running.unwrap_or_else(|| Build::new(0, name, State::Running(None)));
        match report {
            // Under `run` a build is started already, and its exit code ends it.
            Report::Start(new) => {
                let unnamed: &str = if held { &build.name } else { name };
                self.write(&Build { held, ..Build::new(0, new.as_deref().unwrap_or(unnamed), State::Running(None)) })
            }
            Report::Progress(p) => self.write(&Build { state: State::Running(Some(p)), ..build }),
            Report::End(_) | Report::Cancel if held => Ok(()),
            Report::End(state) => self.write(&Build { state, ..build }),
            Report::Cancel => match std::fs::remove_file(&self.0) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Report {
    Start(Option<String>),
    Progress(u8),
    End(State),
    Cancel,
}

#[derive(PartialEq, Debug)]
enum Call {
    Report { id: Option<String>, report: Report },
    Run { name: Option<String>, command: Vec<String> },
}

/// The command line after `ripple build`; None when it makes no sense.
fn parse(args: &[String]) -> Option<Call> {
    let (verb, rest) = args.split_first()?;
    if verb == "run" {
        let (name, rest) = match rest { [flag, name, rest @ ..] if flag == "--name" => (Some(name.clone()), rest), _ => (None, rest) };
        let command = if rest.first().is_some_and(|a| a == "--") { &rest[1..] } else { rest };
        // An unknown option is a mistake, not a command.
        if command.first()?.starts_with('-') { return None }
        return Some(Call::Run { name: name.filter(|n| !n.trim().is_empty()), command: command.to_vec() })
    }
    let mut words = rest.to_vec();
    let id = match words.iter().position(|a| a == "--id") {
        Some(at) if at + 1 < words.len() => words.drain(at..at + 2).nth(1),
        Some(_) => return None,
        None => None,
    };
    if words.iter().any(|w| w.starts_with('-')) { return None }
    let report = match (verb.as_str(), words.as_slice()) {
        ("start", name) => Report::Start(Some(name.join(" ")).filter(|n| !n.trim().is_empty())),
        ("progress", [p]) => Report::Progress(p.trim_end_matches('%').parse::<f32>().ok().filter(|p| p.is_finite())?.clamp(0.0, 100.0) as u8),
        ("pass", []) => Report::End(State::Passed),
        ("fail", []) => Report::End(State::Failed),
        ("cancel", []) => Report::Cancel,
        _ => return None,
    };
    Some(Call::Report { id, report })
}

/// Runs `command` as a build named `name`, showing it from start to exit. `entry` is None when
/// there is nowhere to show it; the command runs all the same.
fn run(entry: Option<&Entry>, name: &str, id: &str, command: &[String]) -> std::io::Result<ExitStatus> {
    let build = Build { held: true, ..Build::new(0, name, State::Running(None)) };
    let show = |build: &Build| if let Some(Err(e)) = entry.map(|f| f.write(build)) { eprintln!("Ripple: could not show the build: {e}") };
    show(&build);
    let result = std::thread::scope(|scope| {
        let (ended, end) = channel::<()>();
        if let Some(entry) = entry {
            let mut last = build.clone();
            scope.spawn(move || while end.recv_timeout(BEAT) == Err(RecvTimeoutError::Timeout) {
                // Deleted as stale while the computer slept: back it comes, as a script inside last left it.
                if entry.touch().is_err() { let _ = entry.write(&last); }
                else if let Some(build) = entry.build() { last = build }
            });
        }
        let result = spawnable(&command[0]).args(&command[1..]).env(ID, id).status();
        drop(ended);
        result
    });
    let passed = result.as_ref().is_ok_and(ExitStatus::success);
    let _lock = entry.and_then(Entry::lock);
    // The name a script inside gave it stays, however old the file: the computer may have slept.
    let build = entry.and_then(Entry::build).unwrap_or(build);
    show(&Build { state: if passed { State::Passed } else { State::Failed }, ..build });
    result
}

#[cfg(not(windows))]
fn spawnable(program: &str) -> Command { Command::new(program) }

/// Windows starts only `.exe` files by bare name, and npm, yarn and gradlew are `.cmd` or `.bat`.
#[cfg(windows)]
fn spawnable(program: &str) -> Command {
    #[link(name = "kernel32")]
    unsafe extern "system" { fn GetConsoleCP() -> u32; }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let path = Path::new(program);
    let dirs: Vec<PathBuf> = if path.components().count() > 1 { vec![PathBuf::new()] }
        else { std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default() };
    let found = if path.extension().is_some() { None } else {
        dirs.iter().flat_map(|d| ["exe", "cmd", "bat"].map(|e| d.join(path).with_extension(e))).find(|p| p.is_file())
    };
    let mut command = Command::new(found.as_deref().unwrap_or(path));
    // Ripple is a GUI app: with its output piped it has no console, and the command would open one.
    // SAFETY: a plain Win32 query; 0 means no console.
    if unsafe { GetConsoleCP() } == 0 { std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW); }
    command
}

/// As a shell gives it: 128 plus the signal for a command a signal ended.
fn exit_code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) { return 128 + signal }
    status.code().unwrap_or(1)
}

/// `ripple build …`. A build never breaks because Ripple couldn't show it: only a wrong command
/// line fails, and `run` exits as its command did.
pub fn cli(args: &[String]) -> i32 {
    let Some(call) = parse(args) else { eprintln!("{USAGE}"); return 2 };
    let app_dir = crate::paths::app_dir();
    if app_dir.is_none() { eprintln!("Ripple: no settings folder to show the build from") }
    let folder = std::env::current_dir().unwrap_or_default();
    let folder_name = folder.file_name().map_or_else(|| "Build".into(), |n| n.to_string_lossy().into_owned());
    match call {
        Call::Report { id, report } => {
            let id = id.or_else(|| std::env::var(ID).ok()).unwrap_or_else(|| folder.to_string_lossy().into_owned());
            if let Some(Err(e)) = app_dir.map(|d| Entry::new(&d, &id).report(report, &folder_name)) { eprintln!("Ripple: could not show the build: {e}") }
            0
        }
        Call::Run { name, command } => {
            // Its own id, so runs side by side or one inside another each show.
            let id = format!("{}-{}", std::process::id(), crate::date::now_ms());
            let entry = app_dir.map(|d| Entry::new(&d, &id));
            match run(entry.as_ref(), name.as_deref().unwrap_or(&folder_name), &id, &command) {
                Ok(status) => exit_code(status),
                Err(e) => { eprintln!("Ripple: could not run {}: {e}", command[0]); 127 }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-builds-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn call(line: &str) -> Option<Call> { parse(&line.split(' ').map(String::from).collect::<Vec<_>>()) }

    fn shown(dir: &Path) -> Vec<(String, State)> { read(dir).into_iter().map(|b| (b.name, b.state)).collect() }

    fn backdate(entry: &Entry, by: Duration) {
        std::fs::File::options().write(true).open(&entry.0).unwrap().set_modified(SystemTime::now() - by).unwrap();
    }

    /// A command every OS has, exiting with `code`.
    fn exits(code: i32) -> Vec<String> {
        let shell = if cfg!(windows) { ["cmd", "/c"] } else { ["sh", "-c"] };
        shell.into_iter().map(String::from).chain([format!("exit {code}")]).collect()
    }

    #[test]
    fn command_lines_parse_or_are_refused() {
        let report = |id: Option<&str>, report| Some(Call::Report { id: id.map(Into::into), report });
        assert_eq!(call("start My app"), report(None, Report::Start(Some("My app".into()))));
        assert_eq!(call("start --id a My app"), report(Some("a"), Report::Start(Some("My app".into()))));
        assert_eq!(call("progress 42.9% --id a"), report(Some("a"), Report::Progress(42)));
        assert_eq!((call("progress 250"), call("progress 0")), (report(None, Report::Progress(100)), report(None, Report::Progress(0))));
        assert_eq!((call("pass"), call("fail"), call("cancel")), (report(None, Report::End(State::Passed)), report(None, Report::End(State::Failed)), report(None, Report::Cancel)));
        let run = |name: Option<&str>, c: &str| Some(Call::Run { name: name.map(Into::into), command: c.split(' ').map(Into::into).collect() });
        assert_eq!(call("run cargo build --name x"), run(None, "cargo build --name x"), "the command keeps its own options");
        assert_eq!(call("run --name App -- make -j8"), run(Some("App"), "make -j8"));
        for bad in ["", "stop", "progress", "progress half", "progress NaN", "pass --id", "pass now", "start --help", "run", "run --", "run --name", "run --nmae x make"] {
            assert_eq!(call(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_scripts_build_goes_from_start_to_its_result() {
        let dir = temp("script");
        let (app, site) = (Entry::new(&dir, "/src/app"), Entry::new(&dir, "/src/site"));
        app.report(Report::Start(Some("App".into())), "app").unwrap();
        assert_eq!(shown(&dir), [("App".into(), State::Running(None))]);
        app.report(Report::Progress(40), "app").unwrap();
        // Progress alone starts one, named after its folder.
        site.report(Report::Progress(7), "site").unwrap();
        let mut both = shown(&dir);
        both.sort();
        assert_eq!(both, [("App".into(), State::Running(Some(40))), ("site".into(), State::Running(Some(7)))]);
        site.report(Report::End(State::Passed), "site").unwrap();
        assert_eq!(shown(&dir), [("site".into(), State::Passed), ("App".into(), State::Running(Some(40)))], "a result goes first");
        app.report(Report::End(State::Failed), "app").unwrap();
        assert_eq!(shown(&dir)[0], ("App".into(), State::Failed), "a failure before a pass");
        // The next build in the folder starts over.
        app.report(Report::Start(None), "app").unwrap();
        assert!(shown(&dir).contains(&("app".into(), State::Running(None))));
        app.report(Report::Cancel, "app").unwrap();
        app.report(Report::Cancel, "app").unwrap();
        assert_eq!(shown(&dir), [("site".into(), State::Passed)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn results_and_dead_builds_go_in_time() {
        let dir = temp("time");
        let (entry, second) = (Entry::new(&dir, "a"), Duration::from_secs(1));
        for (state, held, shows) in [(State::Passed, false, PASSED), (State::Failed, true, FAILED), (State::Running(Some(5)), true, GONE), (State::Running(None), false, STALE)] {
            entry.write(&Build { held, ..Build::new(0, "a", state) }).unwrap();
            backdate(&entry, shows - second);
            assert_eq!(shown(&dir).len(), 1, "{state:?} still shows");
            backdate(&entry, shows + second);
            assert!(shown(&dir).is_empty(), "{state:?} is gone");
        }
        assert!(!entry.0.exists(), "a stale file is deleted");
        let lock = Entry(dir.join("builds").join(LOCK));
        std::fs::write(&lock.0, "").unwrap();
        backdate(&lock, STALE * 2);
        assert!(shown(&dir).is_empty() && lock.0.exists(), "the lock stays");
        std::fs::write(dir.join("builds/0000000000000001.json"), "{").unwrap();
        std::fs::write(dir.join("builds/notes.json"), "{}").unwrap();
        assert!(shown(&dir).is_empty(), "files that aren't builds are skipped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rerun_replaces_the_result_before_it_but_not_one_beside_it() {
        let dir = temp("rerun");
        let (first, second) = (Entry::new(&dir, "1"), Entry::new(&dir, "2"));
        let now = crate::date::now_ms();
        first.write(&Build { started: now - 20_000, ..Build::new(0, "App", State::Failed) }).unwrap();
        backdate(&first, Duration::from_secs(10));
        second.write(&Build { started: now - 15_000, ..Build::new(0, "App", State::Running(None)) }).unwrap();
        assert_eq!(shown(&dir).len(), 2, "they ran at once");
        second.write(&Build { started: now - 5_000, ..Build::new(0, "Site", State::Running(None)) }).unwrap();
        assert_eq!(shown(&dir).len(), 2, "another build");
        second.write(&Build { started: now - 5_000, ..Build::new(0, "App", State::Running(None)) }).unwrap();
        assert_eq!(shown(&dir), [("App".into(), State::Running(None))]);
        second.write(&Build { started: now - 9_000, ..Build::new(0, "App", State::Passed) }).unwrap();
        backdate(&second, Duration::from_secs(7));
        assert!(shown(&dir).is_empty(), "the failure stays gone after the pass");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrapped_command_shows_its_exit_code() {
        let dir = temp("run");
        let entry = Entry::new(&dir, "a");
        for (code, state) in [(0, State::Passed), (3, State::Failed)] {
            assert_eq!(exit_code(run(Some(&entry), "App", "a", &exits(code)).unwrap()), code);
            assert_eq!(shown(&dir), [("App".into(), state)]);
        }
        assert!(run(Some(&entry), "App", "a", &["ripple-no-such-command".into()]).is_err());
        assert_eq!(shown(&dir), [("App".into(), State::Failed)]);
        assert_eq!(exit_code(run(None, "App", "a", &exits(3)).unwrap()), 3, "runs with nowhere to show it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_script_under_run_reports_progress_but_the_exit_code_ends_it() {
        let dir = temp("held");
        let entry = Entry::new(&dir, "a");
        entry.write(&Build { held: true, ..Build::new(0, "app", State::Running(None)) }).unwrap();
        entry.report(Report::Start(Some("App".into())), "x").unwrap();
        entry.report(Report::Progress(60), "x").unwrap();
        entry.report(Report::End(State::Passed), "x").unwrap();
        entry.report(Report::Cancel, "x").unwrap();
        let builds = read(&dir);
        assert_eq!((builds[0].name.as_str(), builds[0].state, builds[0].held), ("App", State::Running(Some(60)), true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_report_after_the_result_of_run_is_ignored() {
        let dir = temp("late");
        let entry = Entry::new(&dir, "a");
        run(Some(&entry), "App", "a", &exits(1)).unwrap();
        for late in [Report::Progress(50), Report::Start(None), Report::End(State::Passed), Report::Cancel] {
            entry.report(late, "app").unwrap();
            assert_eq!(shown(&dir), [("App".into(), State::Failed)]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_after_a_scripts_result_waits_for_it_to_go() {
        let dir = temp("late-script");
        let entry = Entry::new(&dir, "a");
        for (state, shows) in [(State::Passed, PASSED), (State::Failed, FAILED)] {
            entry.report(Report::Start(Some("App".into())), "app").unwrap();
            entry.report(Report::End(state), "app").unwrap();
            entry.report(Report::Progress(100), "app").unwrap();
            assert_eq!(shown(&dir), [("App".into(), state)], "late progress leaves the result");
            backdate(&entry, shows + Duration::from_secs(1));
            entry.report(Report::Progress(5), "app").unwrap();
            assert_eq!(shown(&dir), [("app".into(), State::Running(Some(5)))], "the next build needs no start");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_start_without_a_name_takes_the_folders() {
        let dir = temp("names");
        let entry = Entry::new(&dir, "a");
        entry.report(Report::Start(Some("One\n  two".into())), "app").unwrap();
        assert_eq!(shown(&dir), [("One two".into(), State::Running(None))]);
        entry.report(Report::Start(None), "app").unwrap();
        assert_eq!(shown(&dir), [("app".into(), State::Running(None))], "not the name of the build that died");
        assert_eq!(parse(&["start".into(), " ".into()]), call("start"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_command_keeps_its_build_alive() {
        let dir = temp("beat");
        let entry = Entry::new(&dir, "a");
        let command = if cfg!(windows) { ["cmd", "/c", "ping -n 7 127.0.0.1 >nul"] } else { ["sh", "-c", "sleep 6"] }.map(String::from);
        std::thread::scope(|scope| {
            scope.spawn(|| run(Some(&entry), "App", "a", &command).unwrap());
            let wait = || while shown(&dir).is_empty() { std::thread::sleep(Duration::from_millis(20)) };
            wait();
            entry.report(Report::Start(Some("Site".into())), "app").unwrap();
            backdate(&entry, GONE * 2);
            // Without a beat it would come back only as the result.
            wait();
            assert_eq!(shown(&dir), [("Site".into(), State::Running(None))]);
            // Let that beat finish, then delete the file as `read` does with a stale one.
            std::thread::sleep(Duration::from_millis(300));
            std::fs::remove_file(&entry.0).unwrap();
            wait();
            assert_eq!(shown(&dir), [("Site".into(), State::Running(None))], "back with the name it was given");
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_name_given_inside_run_outlives_a_missed_beat() {
        let dir = temp("slept");
        let entry = Entry::new(&dir, "a");
        // Over before the first beat, so the file is still old when the result is written.
        let command = if cfg!(windows) { ["cmd", "/c", "ping -n 2 127.0.0.1 >nul"] } else { ["sh", "-c", "sleep 1"] }.map(String::from);
        std::thread::scope(|scope| {
            let build = scope.spawn(|| run(Some(&entry), "folder", "a", &command).unwrap());
            while shown(&dir).is_empty() { std::thread::sleep(Duration::from_millis(20)) }
            entry.report(Report::Start(Some("App".into())), "folder").unwrap();
            backdate(&entry, GONE * 2);
            build.join().unwrap();
        });
        assert_eq!(shown(&dir), [("App".into(), State::Passed)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn labels_put_the_state_before_a_long_name() {
        let b = |state| Build::new(1, "my-long-project", state);
        assert_eq!(b(State::Running(Some(42))).label(true), "42% · my-long-…");
        assert_eq!(b(State::Failed).label(true), "Failed · my-lo…");
        assert_eq!(b(State::Running(None)).label(true), "my-long-project");
        assert_eq!(b(State::Passed).spoken(true), "Build passed: my-long-project");
        assert_eq!((b(State::Failed).label(false), b(State::Running(Some(42))).spoken(false)), ("Failed · Build".into(), "Building, 42%".into()));
    }
}
