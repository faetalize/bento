//! The history of what used the screen, the microphones and the cameras: `bento-services` writes
//! it, and bento Settings shows it.
//!
//! It's `$XDG_STATE_HOME/bento/privacy.jsonl`, a use a line, written as it begins and again as it
//! ends: the last line of a use counts. While something is in use the file is touched every so
//! often, so that a use whose end was never written, as when the machine lost power, ended when
//! the file last changed.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// How often the file is touched while something is in use, in seconds.
pub const BEAT: u64 = 60;

/// How old the file is, in seconds, when what it has as in use no longer is.
const STALE: u64 = 2 * BEAT + 10;

/// A use that begins again this soon after it ended, in seconds, goes on as the same one, like an
/// app that turns its camera off and on.
const GOES_ON: u64 = 60;

const DAY: u64 = 24 * 60 * 60;

/// How many days the history is kept unless the config says.
pub const DEFAULT_DAYS: u32 = 30;

/// What's used.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Screen,
    Microphone,
    Camera,
}

/// One use, from when it began to when it ended. The times are in seconds since 1970.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// What tells it from every other.
    pub id: String,
    /// What the same app's next use of the same thing has too.
    pub key: String,
    pub kind: Kind,
    /// The app's desktop entry, without `.desktop`, or nothing for a program that isn't an app.
    pub app_id: Option<String>,
    /// What to call the app or the program.
    pub app: String,
    /// What it used: a monitor, a window of an app, a microphone or a camera.
    pub target: String,
    pub start: u64,
    /// Nothing while it's in use.
    pub end: Option<u64>,
}

impl Entry {
    /// How long it was, in seconds, or has been.
    pub fn length(&self, now: u64) -> u64 {
        self.end.unwrap_or(now).saturating_sub(self.start)
    }

    /// How much of it was since `from`, in seconds.
    pub fn length_since(&self, from: u64, now: u64) -> u64 {
        let end = self.end.unwrap_or(now);
        end.saturating_sub(self.start.max(from))
    }
}

/// Where the history is.
pub fn path() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let state = set("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(set("HOME")?).join(".local/state")))?;
    Some(state.join("bento/privacy.jsonl"))
}

/// The time, in seconds since 1970.
pub fn now() -> u64 {
    seconds(SystemTime::now())
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The history at `path`, the latest first. What was in use when the file was last touched, if
/// that was a while ago, ended then.
pub fn read(path: &Path, now: u64) -> Vec<Entry> {
    let mut entries = parse(&std::fs::read_to_string(path).unwrap_or_default());
    let touched = touched(path);
    if now.saturating_sub(touched) > STALE {
        for entry in &mut entries {
            entry.end.get_or_insert(touched.max(entry.start));
        }
    }
    entries
}

/// Forgets it all. What's in use now is written again as it goes on.
pub fn clear(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

fn touched(path: &Path) -> u64 {
    let modified = std::fs::metadata(path).and_then(|data| data.modified());
    modified.map_or(0, seconds)
}

fn parse(text: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    // A line that can't be read, as one cut short, is left out.
    for entry in text
        .lines()
        .filter_map(|line| serde_json::from_str::<Entry>(line).ok())
    {
        match places.get(&entry.id) {
            Some(&at) => entries[at] = entry,
            None => {
                places.insert(entry.id.clone(), entries.len());
                entries.push(entry);
            }
        }
    }
    entries.sort_by(|a, b| (b.start, &b.id).cmp(&(a.start, &a.id)));
    entries
}

/// A use as it is now, for [`History::update`].
#[derive(Debug, Clone, PartialEq)]
pub struct Now {
    pub key: String,
    pub kind: Kind,
    pub app_id: Option<String>,
    pub app: String,
    pub target: String,
    pub since: u64,
}

/// Writes the history as uses begin and end.
pub struct History {
    path: PathBuf,
    /// How many days it's kept, or nothing when none is, once that's known.
    days: Option<Option<u32>>,
    /// The uses there are, by their keys.
    open: HashMap<String, Entry>,
    /// Those that ended lately, which can go on.
    ended: HashMap<String, Entry>,
    /// The uses that went on as this program ended, which go on if they still do.
    left: HashMap<String, Entry>,
    /// When it last took out what's too old.
    trimmed: u64,
    /// How many uses it has begun, for their ids.
    begun: u32,
}

impl History {
    /// Goes on with the history at `path`.
    pub fn new(path: PathBuf, now: u64) -> Self {
        let stale = now.saturating_sub(touched(&path)) > STALE;
        let entries = parse(&std::fs::read_to_string(&path).unwrap_or_default());
        let left = entries
            .into_iter()
            .filter(|entry| entry.end.is_none() && !stale)
            .map(|entry| (entry.key.clone(), entry))
            .collect();
        Self {
            path,
            days: None,
            open: HashMap::new(),
            ended: HashMap::new(),
            left,
            trimmed: 0,
            begun: 0,
        }
    }

    /// When the use `key` began, if it's one that went on as this program ended, as it does when
    /// bento restarts.
    pub fn began(&self, key: &str) -> Option<u64> {
        self.left.get(key).map(|entry| entry.start)
    }

    /// Keeps `days` of it from now on, or none with nothing. What was kept before stays until it's
    /// too old, or cleared.
    pub fn keep(&mut self, days: Option<u32>, now: u64) {
        if self.days == Some(days) {
            return;
        }
        self.days = Some(days);
        if days.is_none() {
            let open = std::mem::take(&mut self.open);
            self.close(open.into_values().collect(), now);
        }
        self.trim(now);
    }

    /// Writes what began and ended, from the uses there are.
    pub fn update(&mut self, uses: &[Now], now: u64) {
        if !matches!(self.days, Some(Some(_))) {
            return;
        }
        let mut lines = Vec::new();
        for one in uses {
            if self.open.contains_key(&one.key) {
                continue;
            }
            let lately = self.ended.remove(&one.key).filter(|entry| {
                let end = entry.end.unwrap_or_default();
                one.since.saturating_sub(end) <= GOES_ON
            });
            let entry = match self.left.remove(&one.key) {
                Some(entry) => entry,
                None => {
                    let entry = match lately {
                        Some(entry) => Entry { end: None, ..entry },
                        None => self.begin(one),
                    };
                    lines.push(entry.clone());
                    entry
                }
            };
            self.open.insert(one.key.clone(), entry);
        }
        self.write(&lines);
        let gone: Vec<String> = self
            .open
            .keys()
            .filter(|key| uses.iter().all(|one| one.key != **key))
            .cloned()
            .collect();
        let gone = gone.iter().filter_map(|key| self.open.remove(key));
        let gone = gone.collect();
        self.close(gone, now);
    }

    fn begin(&mut self, one: &Now) -> Entry {
        self.begun += 1;
        Entry {
            id: format!("{}-{}-{}", one.since, std::process::id(), self.begun),
            key: one.key.clone(),
            kind: one.kind,
            app_id: one.app_id.clone(),
            app: one.app.clone(),
            target: one.target.clone(),
            start: one.since,
            end: None,
        }
    }

    fn close(&mut self, entries: Vec<Entry>, now: u64) {
        let ended: Vec<Entry> = entries
            .into_iter()
            .map(|entry| Entry {
                end: Some(now.max(entry.start)),
                ..entry
            })
            .collect();
        self.write(&ended);
        self.ended
            .extend(ended.into_iter().map(|entry| (entry.key.clone(), entry)));
        self.ended
            .retain(|_, entry| now.saturating_sub(entry.end.unwrap_or_default()) <= GOES_ON);
    }

    /// What went on as this program ended and didn't since, once there was time for it to: it
    /// ended then.
    pub fn settle(&mut self) {
        let left = std::mem::take(&mut self.left);
        if !left.is_empty() {
            let at = touched(&self.path);
            self.close(left.into_values().collect(), at);
        }
    }

    /// Says what's in use still is, every [`BEAT`], and takes out what's too old once a day.
    pub fn beat(&mut self, now: u64) {
        if now.saturating_sub(self.trimmed) >= DAY {
            self.trim(now);
        }
        if self.open.is_empty() {
            return;
        }
        let touch = || {
            File::options()
                .append(true)
                .open(&self.path)?
                .set_modified(SystemTime::now())
        };
        // It was cleared: what's in use is still to be told.
        if touch().is_err() {
            let open: Vec<Entry> = self.open.values().cloned().collect();
            self.write(&open);
        }
    }

    /// Writes the file anew with only what's kept, a line for each use.
    fn trim(&mut self, now: u64) {
        self.trimmed = now;
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return;
        };
        let touched = touched(&self.path);
        let days = self.days.flatten().unwrap_or(DEFAULT_DAYS);
        let from = now.saturating_sub(u64::from(days) * DAY);
        let going = |entry: &Entry| {
            self.open.contains_key(&entry.key) || self.left.contains_key(&entry.key)
        };
        let mut entries = parse(&text);
        entries.reverse();
        for entry in &mut entries {
            // One whose end was never written.
            if entry.end.is_none() && !going(entry) {
                entry.end = Some(touched.max(entry.start));
            }
        }
        entries.retain(|entry| entry.end.is_none_or(|end| end >= from));
        let text = lines(&entries);
        let new = self.path.with_extension("jsonl.new");
        let written = open(&new, true)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                // It says when it was last in use.
                file.set_modified(UNIX_EPOCH + Duration::from_secs(touched))
            })
            .and_then(|()| std::fs::rename(&new, &self.path));
        if let Err(err) = written {
            eprintln!("bento-services: couldn't write {:?}: {err}", self.path);
            let _ = std::fs::remove_file(&new);
        }
    }

    fn write(&self, entries: &[Entry]) {
        if entries.is_empty() {
            return;
        }
        let written =
            open(&self.path, false).and_then(|mut file| file.write_all(lines(entries).as_bytes()));
        if let Err(err) = written {
            eprintln!("bento-services: couldn't write {:?}: {err}", self.path);
        }
    }
}

fn lines(entries: &[Entry]) -> String {
    let lines = entries
        .iter()
        .filter_map(|entry| serde_json::to_string(entry).ok());
    lines.map(|line| line + "\n").collect()
}

/// Opens it for the user alone, as what it says is nobody else's.
fn open(path: &Path, anew: bool) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut options = OpenOptions::new();
    options.create(true).mode(0o600);
    if anew {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A history's file, gone after the test.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("bento-privacy-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.join("privacy.jsonl")
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn one(key: &str, since: u64) -> Now {
        Now {
            key: key.into(),
            kind: Kind::Microphone,
            app_id: Some("org.example.Hearth".into()),
            app: "Hearth".into(),
            target: "Desk Microphone".into(),
            since,
        }
    }

    #[test]
    fn a_use_is_there_from_when_it_begins_and_has_its_end_after() {
        let temp = Temp::new("begins");
        let now = now();
        let mut history = History::new(temp.path(), now);
        // Until it's known whether it's kept, nothing is.
        history.update(&[one("a", now)], now);
        assert!(read(&temp.path(), now).is_empty());

        history.keep(Some(30), now);
        history.update(&[one("a", now)], now);
        history.update(&[one("a", now), one("b", now + 5)], now + 5);
        let entries = read(&temp.path(), now + 5);
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].key.as_str(), entries[0].end), ("b", None));
        history.update(&[one("b", now + 5)], now + 300);
        let entries = read(&temp.path(), now);
        assert_eq!(
            (entries[1].key.as_str(), entries[1].end),
            ("a", Some(now + 300))
        );
        assert_eq!(entries[1].length(now + 900), 300);
        assert_eq!(entries[1].length_since(now + 200, now + 900), 100);
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(temp.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_use_that_begins_again_soon_goes_on_and_one_later_is_another() {
        let temp = Temp::new("again");
        let now = now();
        let mut history = History::new(temp.path(), now);
        history.keep(Some(30), now);
        history.update(&[one("a", now)], now);
        history.update(&[], now + 10);
        history.update(&[one("a", now + 30)], now + 30);
        let entries = read(&temp.path(), now);
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].start, entries[0].end), (now, None));
        history.update(&[], now + 40);
        history.update(&[one("a", now + 200)], now + 200);
        assert_eq!(read(&temp.path(), now).len(), 2);
    }

    #[test]
    fn a_use_goes_on_through_a_restart_and_ends_when_it_was_last_seen_otherwise() {
        let temp = Temp::new("restart");
        let start = now() - 50;
        let mut history = History::new(temp.path(), start);
        history.keep(Some(30), start);
        history.update(&[one("a", start), one("b", start)], start);
        drop(history);

        let now = now();
        let mut history = History::new(temp.path(), now);
        assert_eq!(history.began("a"), Some(start));
        assert_eq!(history.began("c"), None);
        history.keep(Some(30), now);
        history.update(&[one("a", start)], now);
        history.settle();
        let entries = read(&temp.path(), now);
        let end = |key: &str| entries.iter().find(|entry| entry.key == key).unwrap().end;
        assert_eq!(entries.len(), 2);
        assert_eq!(end("a"), None);
        assert!(end("b").is_some_and(|end| end <= now));

        // Nobody touched it for long: whatever it says is in use ended then.
        let file = File::options().append(true).open(temp.path()).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_secs(now - 1000))
            .unwrap();
        let entries = read(&temp.path(), now);
        assert!(entries.iter().all(|entry| entry.end.is_some()));
        assert_eq!(History::new(temp.path(), now).began("a"), None);
    }

    #[test]
    fn whats_too_old_goes_and_a_line_that_cant_be_read_does_too() {
        let temp = Temp::new("old");
        let now = now();
        let mut history = History::new(temp.path(), now);
        history.keep(Some(30), now);
        let old = now - 40 * DAY;
        history.update(&[one("old", old)], old);
        history.update(&[one("new", now - DAY)], old + 60);
        history.update(&[], now);
        std::fs::OpenOptions::new()
            .append(true)
            .open(temp.path())
            .unwrap()
            .write_all(b"{\"id\":\"cut")
            .unwrap();
        assert_eq!(read(&temp.path(), now).len(), 2);
        history.beat(now + DAY);
        let entries = read(&temp.path(), now);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "new");
        let text = std::fs::read_to_string(temp.path()).unwrap();
        assert_eq!(text.lines().count(), 1, "{text}");
    }

    #[test]
    fn turned_off_it_keeps_nothing_new_and_cleared_it_has_whats_in_use() {
        let temp = Temp::new("off");
        let now = now();
        let mut history = History::new(temp.path(), now);
        history.keep(Some(30), now);
        history.update(&[one("a", now)], now);
        clear(&temp.path()).unwrap();
        clear(&temp.path()).unwrap();
        assert!(read(&temp.path(), now).is_empty());
        history.beat(now);
        assert_eq!(read(&temp.path(), now).len(), 1);

        history.keep(None, now + 5);
        let entries = read(&temp.path(), now);
        assert_eq!(entries[0].end, Some(now + 5));
        history.update(&[one("b", now + 6)], now + 6);
        assert_eq!(read(&temp.path(), now).len(), 1);
    }
}
