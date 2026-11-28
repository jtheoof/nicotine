//! Where EVE keeps its settings, and what is in there.
//!
//! EVE keeps two settings files per login in a settings profile folder:
//! - `core_char_<characterID>.dat`, per character: window positions and
//!   sizes, overview, chat windows, other UI layout;
//! - `core_user_<accountID>.dat`, per account: keyboard shortcuts and
//!   general settings. An account can hold several characters, which all
//!   share its file.
//!
//! The launcher can run an account with another settings profile, a
//! `settings_<profile>` folder next to `settings_Default` with its own
//! copy of these files and its own graphics (`core_public__.yaml`).
//!
//! The profiles live in `.../CCP/EVE/<install>_tq_tranquility/`, under
//! `%LOCALAPPDATA%` on Windows and in the Proton prefix
//! (`compatdata/8500`) on Linux. Character names come from the game logs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DEFAULT_PROFILE: &str = "Default";

/// Whether `profile` is the Default profile (empty, or "default" in any
/// case).
pub fn is_default(profile: &str) -> bool {
    profile.is_empty() || profile.eq_ignore_ascii_case(DEFAULT_PROFILE)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The folder holding the `settings_<profile>` folders.
    pub root: PathBuf,
    /// The game logs (`Documents/EVE/logs/Gamelogs`), for names.
    pub logs: PathBuf,
}

/// The `<prefix>/drive_c/users/steamuser` folders of every Steam library
/// with EVE installed (Steam app 8500).
#[cfg(unix)]
fn proton_users() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let steam_roots = [
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
    ];
    let mut libraries: Vec<PathBuf> = Vec::new();
    for root in &steam_roots {
        libraries.push(root.clone());
        if let Ok(vdf) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
            libraries.extend(library_paths(&vdf));
        }
    }
    let mut users: Vec<PathBuf> = Vec::new();
    for lib in libraries {
        let user = lib.join("steamapps/compatdata/8500/pfx/drive_c/users/steamuser");
        let canonical = user.canonicalize().unwrap_or_else(|_| user.clone());
        if user.is_dir()
            && !users
                .iter()
                .any(|u| u.canonicalize().ok() == Some(canonical.clone()))
        {
            users.push(user);
        }
    }
    users
}

/// The `"path"` values of a Steam `libraryfolders.vdf`.
#[cfg_attr(not(unix), allow(dead_code))]
fn library_paths(vdf: &str) -> Vec<PathBuf> {
    vdf.lines()
        .filter_map(|line| {
            let mut quoted = line.split('"').skip(1).step_by(2);
            if quoted.next()? != "path" {
                return None;
            }
            Some(PathBuf::from(quoted.next()?.replace("\\\\", "\\")))
        })
        .collect()
}

/// The `*_tranquility` folders of a `CCP/EVE` folder that hold a Default
/// profile, the most recently used first.
fn server_dirs(eve: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(eve) else {
        return Vec::new();
    };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_tranquility"))
        })
        .filter_map(|p| {
            let modified = p
                .join("settings_Default")
                .metadata()
                .ok()?
                .modified()
                .ok()?;
            Some((modified, p))
        })
        .collect();
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found.into_iter().map(|(_, p)| p).collect()
}

impl Layout {
    /// Find the settings. `custom` is a folder the user picked: the
    /// `*_tranquility` folder, or one of its `settings_*` folders.
    pub fn discover(custom: Option<&Path>) -> Result<Layout, String> {
        if let Some(dir) = custom {
            let root = match dir.file_name().and_then(|n| n.to_str()) {
                Some(n) if n.starts_with("settings_") => dir.parent().unwrap_or(dir).to_path_buf(),
                _ => dir.to_path_buf(),
            };
            if !root.join("settings_Default").is_dir() {
                return Err(format!("no settings_Default folder in {}", root.display()));
            }
            let logs = Self::logs_for(&root);
            return Ok(Layout { root, logs });
        }
        #[cfg(unix)]
        let eve_dirs: Vec<PathBuf> = proton_users()
            .into_iter()
            .map(|u| u.join("AppData/Local/CCP/EVE"))
            .collect();
        #[cfg(windows)]
        let eve_dirs: Vec<PathBuf> = dirs::data_local_dir()
            .map(|d| vec![d.join("CCP").join("EVE")])
            .unwrap_or_default();
        for eve in eve_dirs {
            if let Some(root) = server_dirs(&eve).into_iter().next() {
                let logs = Self::logs_for(&root);
                return Ok(Layout { root, logs });
            }
        }
        Err("EVE settings not found; set the folder by hand".into())
    }

    /// The game logs for a settings root: in the same Wine user folder on
    /// Linux, the Documents folder on Windows.
    fn logs_for(root: &Path) -> PathBuf {
        // <user>/AppData/Local/CCP/EVE/<server>
        let in_prefix = root
            .ancestors()
            .nth(5)
            .map(|user| user.join("Documents/EVE/logs/Gamelogs"));
        #[cfg(windows)]
        {
            if let Some(docs) = dirs::document_dir() {
                let p = docs.join("EVE").join("logs").join("Gamelogs");
                if p.is_dir() {
                    return p;
                }
            }
        }
        in_prefix.unwrap_or_else(|| root.join("Gamelogs"))
    }

    pub fn default_dir(&self) -> PathBuf {
        self.root.join("settings_Default")
    }

    /// Every existing profile, Default first, then by name.
    pub fn profiles(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e
                    .file_name()
                    .to_str()?
                    .strip_prefix("settings_")?
                    .to_string();
                (!is_default(&name)).then_some(name)
            })
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.insert(0, DEFAULT_PROFILE.to_string());
        names
    }

    /// The folder of a profile, matched case-insensitively (it may not
    /// exist yet).
    pub fn profile_dir(&self, profile: &str) -> PathBuf {
        if is_default(profile) {
            return self.default_dir();
        }
        self.profiles()
            .into_iter()
            .find(|p| p.eq_ignore_ascii_case(profile))
            .map(|p| self.root.join(format!("settings_{p}")))
            .unwrap_or_else(|| self.root.join(format!("settings_{profile}")))
    }

    /// The profile name of a settings folder.
    pub fn profile_of(&self, dir: &Path) -> String {
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("settings_"))
            .unwrap_or_default();
        if is_default(name) {
            DEFAULT_PROFILE.to_string()
        } else {
            name.to_string()
        }
    }

    /// A settings file for display: its name, prefixed with its profile
    /// unless it is in the Default profile.
    pub fn show(&self, file: &Path) -> String {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match file.parent() {
            Some(d) if d != self.default_dir() => format!("{}/{name}", self.profile_of(d)),
            _ => name,
        }
    }

    /// `file` if it exists, else the same file in the Default profile (a
    /// profile the character hasn't played in yet has no copy of it).
    pub fn existing(&self, file: &Path) -> Option<PathBuf> {
        if file.exists() {
            return Some(file.to_path_buf());
        }
        let d = self.default_dir().join(file.file_name()?);
        d.exists().then_some(d)
    }

    /// Character ID -> name, from the `Listener:` line of each game log
    /// (`<date>_<time>_<characterID>.txt`). The newest log wins.
    pub fn names(&self) -> BTreeMap<u64, String> {
        let mut logs: Vec<(String, u64)> = std::fs::read_dir(&self.logs)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                let id = name
                    .strip_suffix(".txt")?
                    .rsplit('_')
                    .next()?
                    .parse()
                    .ok()?;
                Some((name, id))
            })
            .collect();
        logs.sort();
        let mut names = BTreeMap::new();
        for (file, id) in logs {
            if let Some(name) = listener(&self.logs.join(file)) {
                names.insert(id, name);
            }
        }
        names
    }

    /// Settings files of one kind (`core_char_` / `core_user_`) with a
    /// numeric ID, in every profile: (ID, file), Default first.
    pub fn files(&self, kind: &str) -> Vec<(u64, PathBuf)> {
        let mut out = Vec::new();
        for profile in self.profiles() {
            let dir = self.profile_dir(&profile);
            let mut here: Vec<(u64, PathBuf)> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok())
                .filter_map(|e| Some((settings_id(e.file_name().to_str()?, kind)?, e.path())))
                .collect();
            here.sort();
            out.extend(here);
        }
        out
    }
}

/// The ID in `<kind><digits>.dat`.
pub fn settings_id(file_name: &str, kind: &str) -> Option<u64> {
    let digits = file_name.strip_prefix(kind)?.strip_suffix(".dat")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The name on a game log's `Listener:` line. The log is read as bytes: a
/// log EVE has not finished writing ends in NULs.
fn listener(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(16 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    parse_listener(&head)
}

fn parse_listener(head: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(head);
    let line = text.lines().find(|l| l.contains("Listener:"))?;
    let name = line.split_once("Listener:")?.1.replace(['\r', '\0'], "");
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_library_paths() {
        let vdf = r#""libraryfolders"
{
	"0"
	{
		"path"		"/home/u/.local/share/Steam"
		"label"		""
	}
	"1"
	{
		"path"		"D:\\Games\\Steam"
	}
}"#;
        assert_eq!(
            library_paths(vdf),
            vec![
                PathBuf::from("/home/u/.local/share/Steam"),
                PathBuf::from("D:\\Games\\Steam")
            ]
        );
    }

    #[test]
    fn parses_listener_lines() {
        let log = b"------------------------------------------------------------\r\n  Gamelog\r\n  Listener: Some Pilot\r\n  Session Started: 2026.11.27 20:00:00\r\n\0\0\0";
        assert_eq!(parse_listener(log), Some("Some Pilot".into()));
        assert_eq!(parse_listener(b"no header\0\0"), None);
    }

    #[test]
    fn settings_ids_need_digits() {
        assert_eq!(
            settings_id("core_char_2124250389.dat", "core_char_"),
            Some(2124250389)
        );
        assert_eq!(settings_id("core_char__.dat", "core_char_"), None);
        assert_eq!(
            settings_id("core_char_('char', None, 'dat').dat", "core_char_"),
            None
        );
        assert_eq!(settings_id("core_user_33009889.dat", "core_char_"), None);
    }

    #[test]
    fn profiles_and_paths() {
        let tmp = std::env::temp_dir().join(format!("nicotine-layout-{}", std::process::id()));
        let root = tmp.join("c_ccp_eve_tq_tranquility");
        std::fs::create_dir_all(root.join("settings_Default")).unwrap();
        std::fs::create_dir_all(root.join("settings_Potato")).unwrap();
        std::fs::write(root.join("settings_Default/core_char_7.dat"), b"x").unwrap();
        let layout = Layout::discover(Some(&root.join("settings_Default"))).unwrap();
        assert_eq!(layout.root, root);
        assert_eq!(layout.profiles(), vec!["Default", "Potato"]);
        assert_eq!(layout.profile_dir("potato"), root.join("settings_Potato"));
        assert_eq!(layout.profile_dir("default"), root.join("settings_Default"));
        assert_eq!(layout.profile_dir("New"), root.join("settings_New"));
        let alt = root.join("settings_Potato/core_char_7.dat");
        assert_eq!(layout.show(&alt), "Potato/core_char_7.dat");
        assert_eq!(
            layout.existing(&alt),
            Some(root.join("settings_Default/core_char_7.dat"))
        );
        assert_eq!(
            layout.files("core_char_"),
            vec![(7, root.join("settings_Default/core_char_7.dat"))]
        );
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
