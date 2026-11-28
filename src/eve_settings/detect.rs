//! Finding out which account a character belongs to. The files can't
//! tell, so Detect watches one client session: it notes every settings
//! file's save time while no client runs, waits for one client to start
//! and every client to close, then looks at what was saved. One account
//! file (and that account's character files) should have changed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use super::layout::Layout;

/// Save times of every settings file, in every profile.
#[derive(Debug, Clone, Default)]
pub struct Snapshot(HashMap<PathBuf, SystemTime>);

fn files(layout: &Layout) -> Vec<(u64, bool, PathBuf)> {
    let chars = layout
        .files("core_char_")
        .into_iter()
        .map(|(id, p)| (id, false, p));
    let users = layout
        .files("core_user_")
        .into_iter()
        .map(|(id, p)| (id, true, p));
    chars.chain(users).collect()
}

fn modified(p: &PathBuf) -> Option<SystemTime> {
    std::fs::metadata(p).ok()?.modified().ok()
}

pub fn snapshot(layout: &Layout) -> Snapshot {
    Snapshot(
        files(layout)
            .into_iter()
            .filter_map(|(_, _, p)| Some((p.clone(), modified(&p)?)))
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub account: u64,
    pub profile: String,
    pub user_file: PathBuf,
    /// Characters whose file was saved: (ID, name from the game logs).
    pub characters: Vec<(u64, Option<String>)>,
}

/// What the session saved since `before`. Rescans the folders: the
/// session may have created a new profile folder or character log.
pub fn changed(layout: &Layout, before: &Snapshot) -> Result<Detected, String> {
    let mut users = Vec::new();
    let mut chars = Vec::new();
    for (id, is_user, p) in files(layout) {
        if before.0.get(&p).copied() == modified(&p) {
            continue;
        }
        if is_user {
            users.push((id, p));
        } else {
            chars.push(id);
        }
    }
    let (account, user_file) = match users.len() {
        0 => return Err("no account file was saved; did the client quit normally?".into()),
        1 => users.remove(0),
        n => {
            return Err(format!(
                "{n} account files were saved; was more than one client open?"
            ))
        }
    };
    let names = layout.names();
    chars.sort();
    chars.dedup();
    let profile = layout.profile_of(user_file.parent().unwrap_or(&layout.root));
    Ok(Detected {
        account,
        profile,
        user_file,
        characters: chars
            .into_iter()
            .map(|id| (id, names.get(&id).cloned()))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_saved_account() {
        let tmp = std::env::temp_dir().join(format!("nicotine-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("srv");
        let def = root.join("settings_Default");
        std::fs::create_dir_all(&def).unwrap();
        std::fs::write(def.join("core_user_1.dat"), b"a").unwrap();
        std::fs::write(def.join("core_char_5.dat"), b"a").unwrap();
        let layout = Layout::discover(Some(&root)).unwrap();
        let before = snapshot(&layout);
        assert!(changed(&layout, &before).is_err());
        // The session: a new profile with the account and a character.
        let potato = root.join("settings_Potato");
        std::fs::create_dir_all(&potato).unwrap();
        std::fs::write(potato.join("core_user_2.dat"), b"b").unwrap();
        std::fs::write(potato.join("core_char_6.dat"), b"b").unwrap();
        let d = changed(&layout, &before).unwrap();
        assert_eq!(d.account, 2);
        assert_eq!(d.profile, "Potato");
        assert_eq!(d.characters, vec![(6, None)]);
        std::fs::write(potato.join("core_user_3.dat"), b"b").unwrap();
        assert!(changed(&layout, &before).is_err());
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
