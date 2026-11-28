//! Which solar system each character is in, from EVE's Local chat logs.
//!
//! With "Log chat to file" on (the default), every client writes one
//! `Chatlogs/Local_<date>_<time>_<characterID>.txt` per session, in
//! UTF-16LE. The header names the character, and EVE adds a line every
//! time the character enters a system, even if nobody talks:
//!
//! ```text
//!           Listener:        Moona Rockaya
//! [ 2026.11.28 01:12:08 ] EVE System > Channel changed to Local : N2IS-B
//! ```
//!
//! The newest file of each character is tailed; its last system change
//! is where the character is. The member list itself is never logged,
//! which is why the threat count comes from the screen.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SYSTEM_CHANGE: &str = "EVE System > Channel changed to Local : ";

/// What a Local log line says, as far as the tracker cares.
#[derive(Debug, PartialEq, Eq)]
enum Line<'a> {
    Listener(&'a str),
    System(&'a str),
    Other,
}

fn parse_line(line: &str) -> Line<'_> {
    let line = line.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
    if let Some(name) = line.strip_prefix("Listener:") {
        return Line::Listener(name.trim());
    }
    // `[ <date> <time> ] EVE System > Channel changed to Local : <system>`
    if line.starts_with('[') {
        if let Some((_, rest)) = line.split_once("] ") {
            if let Some(system) = rest.strip_prefix(SYSTEM_CHANGE) {
                return Line::System(system.trim());
            }
        }
    }
    Line::Other
}

/// The character ID of a `Local_<date>_<time>_<characterID>.txt` name.
fn local_log_id(file_name: &str) -> Option<u64> {
    file_name
        .strip_prefix("Local_")?
        .strip_suffix(".txt")?
        .rsplit('_')
        .next()?
        .parse()
        .ok()
}

/// One log file read up to `offset`.
#[derive(Debug)]
struct Tail {
    path: PathBuf,
    offset: u64,
    /// Bytes after the last complete line, kept for the next read.
    pending: Vec<u8>,
    listener: Option<String>,
    system: Option<String>,
}

impl Tail {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            pending: Vec::new(),
            listener: None,
            system: None,
        }
    }

    fn read_new(&mut self) -> std::io::Result<()> {
        let mut file = std::fs::File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        self.offset += bytes.len() as u64;
        self.pending.extend_from_slice(&bytes);
        self.feed();
        Ok(())
    }

    /// Parse the complete lines in `pending`, keep the rest.
    fn feed(&mut self) {
        let units: Vec<u16> = self
            .pending
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| u16::from_le_bytes(b))
            .collect();
        let Some(last_newline) = units.iter().rposition(|&u| u == u16::from(b'\n')) else {
            return;
        };
        let text = String::from_utf16_lossy(&units[..last_newline]);
        for line in text.lines() {
            match parse_line(line) {
                Line::Listener(name) => self.listener = Some(name.to_string()),
                Line::System(system) => self.system = Some(system.to_string()),
                Line::Other => {}
            }
        }
        self.pending.drain(..(last_newline + 1) * 2);
    }
}

/// A character entered a system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub character: String,
    pub system: String,
}

/// Tracks every character's current system from a `Chatlogs` folder.
pub struct SystemTracker {
    dir: PathBuf,
    /// Character ID -> its newest Local log.
    tails: HashMap<u64, Tail>,
    /// Character name -> system.
    systems: HashMap<String, String>,
}

impl SystemTracker {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            tails: HashMap::new(),
            systems: HashMap::new(),
        }
    }

    /// The `Chatlogs` folder next to the game logs of the EVE settings
    /// (`Documents/EVE/logs/Gamelogs`).
    pub fn chatlogs_dir(game_logs: &Path) -> PathBuf {
        game_logs
            .parent()
            .map(|logs| logs.join("Chatlogs"))
            .unwrap_or_else(|| game_logs.join("Chatlogs"))
    }

    /// Read what the logs gained since the last call. Returns the
    /// characters whose system changed.
    pub fn poll(&mut self) -> Vec<Change> {
        let mut newest: HashMap<u64, PathBuf> = HashMap::new();
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(local_log_id) else {
                continue;
            };
            // `<date>_<time>` sorts by time, so the greatest name is the
            // newest session.
            let path = entry.path();
            if newest
                .get(&id)
                .is_none_or(|p| p.file_name() < path.file_name())
            {
                newest.insert(id, path);
            }
        }
        let mut changes = Vec::new();
        for (id, path) in newest {
            let tail = self
                .tails
                .entry(id)
                .or_insert_with(|| Tail::new(path.clone()));
            if tail.path != path {
                *tail = Tail::new(path);
            }
            if let Err(e) = tail.read_new() {
                eprintln!("Local scan: could not read {}: {e}", tail.path.display());
                continue;
            }
            let (Some(character), Some(system)) = (&tail.listener, &tail.system) else {
                continue;
            };
            if self.systems.get(character) != Some(system) {
                self.systems.insert(character.clone(), system.clone());
                changes.push(Change {
                    character: character.clone(),
                    system: system.clone(),
                });
            }
        }
        changes
    }

    /// The system `character` was last seen entering.
    pub fn system_of(&self, character: &str) -> Option<&str> {
        self.systems.get(character).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nicotine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    const HEADER: &str = "\u{feff}\r\n\r\n        ---------------------------------------------------------------\r\n\r\n          Channel ID:      local\r\n          Channel Name:    Local\r\n          Listener:        Moona Rockaya\r\n          Session started: 2026.11.28 01:12:07\r\n        ---------------------------------------------------------------\r\n\r\n";

    fn change(system: &str) -> String {
        format!(
            "\u{feff}[ 2026.11.28 01:12:08 ] EVE System > Channel changed to Local : {system}\r\n"
        )
    }

    #[test]
    fn parses_lines() {
        assert_eq!(
            parse_line("          Listener:        Moona Rockaya"),
            Line::Listener("Moona Rockaya")
        );
        assert_eq!(parse_line(&change("N2IS-B")), Line::System("N2IS-B"));
        // A pilot can't fake a system change: the author must be EVE System.
        assert_eq!(
            parse_line(
                "[ 2026.11.28 01:12:08 ] Bob > EVE System > Channel changed to Local : Jita"
            ),
            Line::Other
        );
        assert_eq!(parse_line("[ 2026.11.28 01:12:08 ] Bob > o7"), Line::Other);
    }

    #[test]
    fn reads_character_id_from_name() {
        assert_eq!(
            local_log_id("Local_20261128_011207_2124287637.txt"),
            Some(2124287637)
        );
        assert_eq!(local_log_id("Fleet_20261128_011207_2124287637.txt"), None);
        assert_eq!(local_log_id("Local_20261128_011207_x.txt"), None);
    }

    #[test]
    fn tracks_systems_and_appends() {
        let dir = scratch("local-tail");
        let path = dir.join("Local_20261128_011207_42.txt");
        std::fs::write(&path, utf16(&(HEADER.to_string() + &change("N2IS-B")))).unwrap();

        let mut tracker = SystemTracker::new(dir.clone());
        let first = tracker.poll();
        assert_eq!(
            first,
            vec![Change {
                character: "Moona Rockaya".into(),
                system: "N2IS-B".into()
            }]
        );
        assert!(tracker.poll().is_empty());

        // Half a line, then the rest: the change lands once it is complete.
        let line = utf16(&change("3T7-M8"));
        let (a, b) = line.split_at(line.len() / 2 + 1);
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(a).unwrap();
        assert!(tracker.poll().is_empty());
        f.write_all(b).unwrap();
        assert_eq!(tracker.poll()[0].system, "3T7-M8");
        assert_eq!(tracker.system_of("Moona Rockaya"), Some("3T7-M8"));
    }

    #[test]
    fn follows_the_newest_session() {
        let dir = scratch("local-newest");
        let old = dir.join("Local_20261127_200000_42.txt");
        std::fs::write(&old, utf16(&(HEADER.to_string() + &change("Jita")))).unwrap();
        let mut tracker = SystemTracker::new(dir.clone());
        tracker.poll();
        assert_eq!(tracker.system_of("Moona Rockaya"), Some("Jita"));

        let new = dir.join("Local_20261128_011207_42.txt");
        std::fs::write(&new, utf16(&(HEADER.to_string() + &change("WUZ-WM")))).unwrap();
        tracker.poll();
        assert_eq!(tracker.system_of("Moona Rockaya"), Some("WUZ-WM"));
    }
}
