//! Copying one character's settings to others: the plan (what a dry run
//! shows, with every new file already built) and applying it, with a
//! backup of every replaced file. Ported from `eve-copy-settings`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::accounts::Accounts;
use super::layout::Layout;
use super::merge;

/// What a scan found: the settings layout, character names, and which
/// characters and accounts have settings files.
#[derive(Debug, Clone)]
pub struct Scan {
    pub layout: Layout,
    /// Character ID -> name, from the game logs.
    pub names: BTreeMap<u64, String>,
    /// Characters with a `core_char_` file in any profile, in order found.
    pub characters: Vec<u64>,
    /// Account files in every profile: (account ID, file).
    pub user_files: Vec<(u64, PathBuf)>,
    pub profiles: Vec<String>,
}

impl Scan {
    pub fn new(layout: Layout) -> Scan {
        let names = layout.names();
        let mut seen = HashSet::new();
        let characters = layout
            .files("core_char_")
            .into_iter()
            .map(|(id, _)| id)
            .filter(|id| seen.insert(*id))
            .collect();
        let user_files = layout.files("core_user_");
        let profiles = layout.profiles();
        Scan {
            layout,
            names,
            characters,
            user_files,
            profiles,
        }
    }

    /// The ID of a character with settings, by name (case-insensitive).
    pub fn id_of(&self, name: &str) -> Option<u64> {
        self.characters.iter().copied().find(|id| {
            self.names
                .get(id)
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
    }

    pub fn name(&self, id: u64) -> String {
        self.names
            .get(&id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    }

    /// The profile a character's files are read from and written to: its
    /// account's, or Default if its account isn't known.
    pub fn profile_of(&self, accounts: &Accounts, id: u64) -> String {
        self.names
            .get(&id)
            .and_then(|n| accounts.of(n))
            .map(|a| a.profile_name().to_string())
            .unwrap_or_else(|| super::layout::DEFAULT_PROFILE.to_string())
    }

    /// A character's file in its profile (it may not exist yet).
    pub fn char_file(&self, accounts: &Accounts, id: u64) -> PathBuf {
        self.layout
            .profile_dir(&self.profile_of(accounts, id))
            .join(format!("core_char_{id}.dat"))
    }

    /// A character's account file in its profile; `None` if its account
    /// isn't known.
    pub fn user_file(&self, accounts: &Accounts, id: u64) -> Option<PathBuf> {
        let account = accounts.of(self.names.get(&id)?)?;
        Some(
            self.layout
                .profile_dir(account.profile_name())
                .join(format!("core_user_{}.dat", account.id)),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum What {
    #[default]
    Both,
    /// Character settings only (windows, overview, UI layout).
    CharOnly,
    /// Account settings only (keyboard shortcuts, general settings).
    UserOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    pub what: What,
    /// Copy whole files, the settings each target keeps by default too.
    pub full: bool,
    /// First unescape names saved with escaped tags in the source's files.
    pub fix_tags: bool,
}

/// Files to write, built in memory, with the state of every file the plan
/// was made from, so applying can tell whether one changed since.
#[derive(Debug, Clone, Default)]
pub struct Staged {
    pub writes: Vec<(PathBuf, Vec<u8>)>,
    stamps: Vec<(PathBuf, Option<Stamp>)>,
}

type Stamp = (SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl Staged {
    pub(super) fn watch(&mut self, path: &Path) {
        if !self.stamps.iter().any(|(p, _)| p == path) {
            self.stamps.push((path.to_path_buf(), stamp(path)));
        }
    }

    pub(super) fn write(&mut self, path: PathBuf, data: Vec<u8>) {
        self.watch(&path);
        self.writes.push((path, data));
    }

    /// The first file that changed since the plan was made.
    pub fn changed(&self) -> Option<&Path> {
        self.stamps
            .iter()
            .find(|(p, s)| stamp(p) != *s)
            .map(|(p, _)| p.as_path())
    }
}

#[derive(Debug, Clone)]
pub struct FixStep {
    pub file: PathBuf,
    pub changes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CopyStep {
    pub source: PathBuf,
    pub target: PathBuf,
    /// Who the target belongs to: a character, or `account <name>`.
    pub label: String,
    /// Where the target's kept settings come from, when it isn't the
    /// target itself: its Default copy (`Some`), or nowhere with a new
    /// file and `full` (`None`).
    pub base: Base,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Base {
    Target,
    /// A new file in the target's profile, keeping its settings from the
    /// Default profile's copy.
    Default,
    /// A new file, copied whole.
    None,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub source: String,
    pub fixes: Vec<FixStep>,
    /// Shown when fixing found nothing.
    pub nothing_to_fix: bool,
    pub copies: Vec<CopyStep>,
    pub skips: Vec<String>,
    pub full: bool,
    pub staged: Staged,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.staged.writes.is_empty()
    }
}

fn read(layout: &Layout, path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("can't read {}: {e}", layout.show(path)))
}

/// Plan copying `source`'s settings to each of `targets` (character IDs).
/// Every new file is built here, so a file that can't be read fails the
/// plan and nothing is written.
pub fn plan(
    scan: &Scan,
    accounts: &Accounts,
    source: u64,
    targets: &[u64],
    opts: Options,
) -> Result<Plan, String> {
    let layout = &scan.layout;
    let src_name = scan.name(source);
    let do_char = opts.what != What::UserOnly;
    let do_user = opts.what != What::CharOnly;

    let src_char = layout.existing(&scan.char_file(accounts, source));
    if do_char && src_char.is_none() {
        return Err(format!(
            "no character settings for {src_name} in its profile yet; log in once"
        ));
    }
    let src_user_file = scan.user_file(accounts, source);
    let mut src_user = None;
    if do_user {
        let Some(f) = &src_user_file else {
            return Err(format!(
                "{src_name}'s account isn't known: map it under Accounts (or Detect it), or copy character settings only"
            ));
        };
        src_user = Some(layout.existing(f).ok_or_else(|| {
            format!("no account settings for {src_name} yet; log in once, or copy character settings only")
        })?);
    }

    let mut staged = Staged::default();
    let mut sources: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for s in [do_char.then_some(&src_char), do_user.then_some(&src_user)]
        .into_iter()
        .flatten()
        .flatten()
    {
        staged.watch(s);
        sources.push((s.clone(), read(layout, s)?));
    }

    // Fix the source's own files first; the copies are made from the
    // fixed versions.
    let mut fixes = Vec::new();
    if opts.fix_tags {
        for (path, data) in &mut sources {
            let fixed = merge::fix_tags(data)
                .map_err(|e| format!("can't read {}: {e}; nothing changed", layout.show(path)))?;
            if let Some(new) = fixed.data {
                fixes.push(FixStep {
                    file: path.clone(),
                    changes: fixed.changes,
                });
                *data = new.clone();
                staged.write(path.clone(), new);
            }
        }
    }
    let source_data =
        |p: &Path| -> &Vec<u8> { &sources.iter().find(|(s, _)| s == p).expect("read above").1 };

    let mut copies: Vec<(CopyStep, Option<PathBuf>)> = Vec::new();
    let mut skips = Vec::new();
    let mut planned: HashSet<PathBuf> = HashSet::new();
    let mut add = |s: &Path, t: PathBuf, label: String, skips: &mut Vec<String>| {
        let Some(dir) = t.parent() else { return };
        if !dir.is_dir() {
            skips.push(format!(
                "{label}: profile {} has no folder yet (create it in the launcher)",
                layout.profile_of(dir)
            ));
            return;
        }
        let base = layout.existing(&t);
        if base.is_none() && !opts.full {
            skips.push(format!(
                "{label}: no settings yet in {} (log in once, or copy everything)",
                layout.show(&t)
            ));
            return;
        }
        let kind = match &base {
            Some(b) if *b == t => Base::Target,
            Some(_) => Base::Default,
            None => Base::None,
        };
        copies.push((
            CopyStep {
                source: s.to_path_buf(),
                target: t,
                label,
                base: kind,
            },
            base,
        ));
    };

    for &id in targets {
        let name = scan.name(id);
        if id == source {
            skips.push(format!("{name}: same as the source"));
            continue;
        }
        if do_char {
            add(
                src_char.as_ref().unwrap(),
                scan.char_file(accounts, id),
                name.clone(),
                &mut skips,
            );
        }
        if do_user {
            let label_of = |u: &Path| {
                let acct = super::layout::settings_id(
                    u.file_name().and_then(|n| n.to_str()).unwrap_or(""),
                    "core_user_",
                );
                let label = acct
                    .and_then(|a| accounts.get(a))
                    .map(|a| a.label())
                    .unwrap_or_default();
                format!("account {label}")
            };
            match scan.user_file(accounts, id) {
                None => skips.push(format!(
                    "{name}'s account settings: account not known (map it under Accounts)"
                )),
                Some(u) if Some(&u) == src_user_file.as_ref() => {
                    if planned.insert(u.clone()) {
                        skips.push(format!(
                            "{name}'s account settings: same account ({}) as {src_name}",
                            label_of(&u).trim_start_matches("account ")
                        ));
                    }
                }
                Some(u) => {
                    if planned.insert(u.clone()) {
                        let label = label_of(&u);
                        add(src_user.as_ref().unwrap(), u, label, &mut skips);
                    }
                }
            }
        }
    }

    // Build every new file before replacing any.
    let mut steps = Vec::with_capacity(copies.len());
    for (step, base) in copies {
        let src = source_data(&step.source);
        let data = if opts.full {
            src.clone()
        } else {
            let base = base.expect("checked in add");
            staged.watch(&base);
            let tgt = read(layout, &base)?;
            merge::merge(src, &tgt)
                .map_err(|e| {
                    format!(
                        "can't merge {} into {}: {e}; nothing changed (copy everything copies whole files)",
                        layout.show(&step.source),
                        layout.show(&base)
                    )
                })?
                .data
        };
        staged.write(step.target.clone(), data);
        steps.push(step);
    }

    Ok(Plan {
        source: src_name,
        nothing_to_fix: opts.fix_tags && fixes.is_empty(),
        fixes,
        copies: steps,
        skips,
        full: opts.full,
        staged,
    })
}

/// What an apply did, to undo it.
#[derive(Debug, Clone)]
pub struct Applied {
    pub backup: PathBuf,
    /// (backup copy, original file) for every replaced file.
    pub restore: Vec<(PathBuf, PathBuf)>,
    /// Files that didn't exist before.
    pub created: Vec<PathBuf>,
}

/// Where backups go: `$XDG_STATE_HOME/nicotine/settings-backups` on Linux,
/// `%LOCALAPPDATA%\nicotine\settings-backups` on Windows.
pub fn backup_root() -> PathBuf {
    #[cfg(unix)]
    let base = dirs::state_dir().or_else(dirs::data_local_dir);
    #[cfg(windows)]
    let base = dirs::data_local_dir();
    base.unwrap_or_else(std::env::temp_dir)
        .join("nicotine")
        .join("settings-backups")
}

/// The local time as `YYYYmmdd-HHMMSS`.
fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    let secs = {
        // Shift to local time with the C library's zone rules.
        let t = secs as nix::libc::time_t;
        let mut tm: nix::libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { !nix::libc::localtime_r(&t, &mut tm).is_null() } {
            secs + tm.tm_gmtoff as i64
        } else {
            secs
        }
    };
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Write `data` to `path` through a temporary file in the same folder,
/// then check it reads back the same.
fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".nicotine-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, data).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("can't replace {}: {e}", path.display())
    })?;
    match std::fs::read(path) {
        Ok(back) if back == data => Ok(()),
        _ => Err(format!("{} doesn't read back as written", path.display())),
    }
}

/// Refuse to write while an EVE client runs: EVE rewrites its settings
/// when it exits, undoing the copy.
fn check_clients() -> Result<(), String> {
    let n = crate::eve_match::running_client_pids().len();
    if n > 0 {
        return Err(format!(
            "{n} EVE client(s) running; close every client first (EVE rewrites its settings on exit). Nothing changed."
        ));
    }
    Ok(())
}

/// Write the staged files, backing up each one replaced into
/// `<root>/<timestamp>/<its folder name>/`.
pub fn apply(staged: &Staged, root: &Path) -> Result<Applied, String> {
    check_clients()?;
    if let Some(p) = staged.changed() {
        return Err(format!(
            "{} changed since the preview; preview again. Nothing changed.",
            p.display()
        ));
    }
    let stamp = timestamp();
    let mut backup = root.join(&stamp);
    let mut n = 1;
    while backup.exists() {
        n += 1;
        backup = root.join(format!("{stamp}-{n}"));
    }
    let mut applied = Applied {
        backup: backup.clone(),
        restore: Vec::new(),
        created: Vec::new(),
    };
    // Back up everything first, so a failed write leaves a full backup.
    for (path, _) in &staged.writes {
        if applied.restore.iter().any(|(_, p)| p == path) || applied.created.contains(path) {
            continue;
        }
        if path.exists() {
            let sub = path
                .parent()
                .and_then(|d| d.file_name())
                .map(PathBuf::from)
                .unwrap_or_default();
            let dir = backup.join(sub);
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("can't create {}: {e}. Nothing changed.", dir.display()))?;
            let copy = dir.join(path.file_name().unwrap_or_default());
            std::fs::copy(path, &copy)
                .map_err(|e| format!("can't back up {}: {e}. Nothing changed.", path.display()))?;
            applied.restore.push((copy, path.clone()));
        } else {
            applied.created.push(path.clone());
        }
    }
    // A client may have started since the preview: last check.
    check_clients()?;
    for (i, (path, data)) in staged.writes.iter().enumerate() {
        if let Err(e) = write_file(path, data) {
            return Err(if i == 0 {
                format!("{e}. Nothing changed.")
            } else {
                format!(
                    "{e}. {i} file(s) were already written; the backup is in {}",
                    backup.display()
                )
            });
        }
    }
    Ok(applied)
}

/// Put back what [`apply`] replaced and remove what it created.
pub fn undo(applied: &Applied) -> Result<(), String> {
    check_clients()?;
    for (copy, original) in &applied.restore {
        let data =
            std::fs::read(copy).map_err(|e| format!("can't read {}: {e}", copy.display()))?;
        write_file(original, &data)?;
    }
    for path in &applied.created {
        if path.exists() {
            std::fs::remove_file(path)
                .map_err(|e| format!("can't remove {}: {e}", path.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::marshal::{self, test_util::*};
    use super::*;

    struct Fixture {
        tmp: PathBuf,
        scan: Scan,
        accounts: Accounts,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    fn file(slot: i32, label: &str) -> Vec<u8> {
        marshal::dump(&dict(vec![(
            s("ui"),
            dict(vec![
                (s("slotOrder"), setting(i(slot))),
                (s("label"), s(label)),
            ]),
        )]))
    }

    /// Main (1) on account 10 (Default); Alt One (2) and Alt Two (3) on
    /// account 20 (@Potato); Loner (4) with no account.
    fn fixture(name: &str) -> Fixture {
        let tmp = std::env::temp_dir().join(format!("nicotine-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let user = tmp.join("steamuser");
        let root = user.join("AppData/Local/CCP/EVE/c_ccp_eve_tq_tranquility");
        let logs = user.join("Documents/EVE/logs/Gamelogs");
        let def = root.join("settings_Default");
        let potato = root.join("settings_Potato");
        for d in [&def, &potato, &logs] {
            std::fs::create_dir_all(d).unwrap();
        }
        for (id, name) in [(1, "Main"), (2, "Alt One"), (3, "Alt Two"), (4, "Loner")] {
            std::fs::write(
                logs.join(format!("20261127_200000_{id}.txt")),
                format!("---\r\n  Listener: {name}\r\n"),
            )
            .unwrap();
        }
        std::fs::write(def.join("core_char_1.dat"), file(1, "&lt;b&gt;x&lt;/b&gt;")).unwrap();
        std::fs::write(def.join("core_user_10.dat"), file(10, "main")).unwrap();
        std::fs::write(potato.join("core_char_2.dat"), file(2, "two")).unwrap();
        std::fs::write(def.join("core_char_3.dat"), file(3, "three")).unwrap();
        std::fs::write(def.join("core_user_20.dat"), file(20, "alts")).unwrap();
        std::fs::write(def.join("core_char_4.dat"), file(4, "loner")).unwrap();
        let layout = Layout::discover(Some(&root)).unwrap();
        assert_eq!(layout.logs, logs);
        let mut accounts = Accounts::default();
        accounts
            .record(10, "Main", "Default", &["Main".into()])
            .unwrap();
        accounts
            .record(20, "Alts", "Potato", &["Alt One".into(), "Alt Two".into()])
            .unwrap();
        Fixture {
            tmp,
            scan: Scan::new(layout),
            accounts,
        }
    }

    fn slot(data: &[u8]) -> Node {
        let root = marshal::load(data).unwrap();
        let Node::Dict(groups) = root else { panic!() };
        let Node::Dict(ui) = &groups[0].1 else {
            panic!()
        };
        ui.iter()
            .find(|(k, _)| k.key_str() == Some("slotOrder"))
            .unwrap()
            .1
            .clone()
    }

    use super::super::marshal::Node;

    #[test]
    fn plans_by_account_and_profile() {
        let f = fixture("plan");
        let ids: Vec<u64> = vec![2, 3, 4];
        let plan = plan(&f.scan, &f.accounts, 1, &ids, Options::default()).unwrap();
        let potato = f.scan.layout.profile_dir("Potato");
        let targets: Vec<(&str, PathBuf, Base)> = plan
            .copies
            .iter()
            .map(|c| (c.label.as_str(), c.target.clone(), c.base.clone()))
            .collect();
        assert_eq!(
            targets,
            vec![
                ("Alt One", potato.join("core_char_2.dat"), Base::Target),
                (
                    "account Alts",
                    potato.join("core_user_20.dat"),
                    Base::Default
                ),
                // Alt Two plays in Potato, which has no file for it yet:
                // kept settings come from its Default copy.
                ("Alt Two", potato.join("core_char_3.dat"), Base::Default),
                (
                    "Loner",
                    f.scan.layout.default_dir().join("core_char_4.dat"),
                    Base::Target
                ),
            ]
        );
        assert_eq!(
            plan.skips,
            vec!["Loner's account settings: account not known (map it under Accounts)"]
        );
        // The target kept its own slotOrder.
        let (_, data) = &plan.staged.writes[0];
        assert_eq!(slot(data), setting(i(2)));
        assert!(plan.fixes.is_empty());
    }

    #[test]
    fn same_account_is_skipped_once() {
        let mut f = fixture("same");
        f.accounts.assign(10, "Loner");
        let plan = plan(
            &f.scan,
            &f.accounts,
            1,
            &[4],
            Options {
                what: What::UserOnly,
                ..Options::default()
            },
        )
        .unwrap();
        assert!(plan.copies.is_empty());
        assert_eq!(
            plan.skips,
            vec!["Loner's account settings: same account (Main) as Main"]
        );
    }

    #[test]
    fn needs_the_source_account_for_account_settings() {
        let mut f = fixture("noacct");
        f.accounts.unassign("Main");
        assert!(plan(&f.scan, &f.accounts, 1, &[2], Options::default()).is_err());
        let p = plan(
            &f.scan,
            &f.accounts,
            1,
            &[2],
            Options {
                what: What::CharOnly,
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(p.copies.len(), 1);
    }

    #[test]
    fn full_copies_whole_files_and_fix_rewrites_the_source() {
        let f = fixture("full");
        let opts = Options {
            what: What::CharOnly,
            full: true,
            fix_tags: true,
        };
        let plan = plan(&f.scan, &f.accounts, 1, &[2], opts).unwrap();
        assert_eq!(plan.fixes.len(), 1);
        assert_eq!(plan.fixes[0].changes, vec!["fixed     ui/label: <b>x</b>"]);
        let (fixed_path, fixed) = &plan.staged.writes[0];
        assert_eq!(
            fixed_path,
            &f.scan.layout.default_dir().join("core_char_1.dat")
        );
        // The target gets the fixed source, whole.
        assert_eq!(&plan.staged.writes[1].1, fixed);
    }

    #[test]
    fn apply_backs_up_and_undo_restores() {
        let f = fixture("apply");
        let plan = plan(
            &f.scan,
            &f.accounts,
            1,
            &[2, 3],
            Options {
                what: What::CharOnly,
                ..Options::default()
            },
        )
        .unwrap();
        let potato = f.scan.layout.profile_dir("Potato");
        let before = std::fs::read(potato.join("core_char_2.dat")).unwrap();
        let root = f.tmp.join("backups");
        if !crate::eve_match::running_client_pids().is_empty() {
            // A real client is running on this machine: apply must refuse.
            assert!(apply(&plan.staged, &root).is_err());
            return;
        }
        let applied = apply(&plan.staged, &root).unwrap();
        assert_ne!(
            std::fs::read(potato.join("core_char_2.dat")).unwrap(),
            before
        );
        assert!(potato.join("core_char_3.dat").exists());
        assert_eq!(applied.created, vec![potato.join("core_char_3.dat")]);
        assert_eq!(
            std::fs::read(applied.backup.join("settings_Potato/core_char_2.dat")).unwrap(),
            before
        );
        // Applying the same plan again: the files changed since.
        assert!(apply(&plan.staged, &root).is_err());
        undo(&applied).unwrap();
        assert_eq!(
            std::fs::read(potato.join("core_char_2.dat")).unwrap(),
            before
        );
        assert!(!potato.join("core_char_3.dat").exists());
    }

    #[test]
    fn timestamp_looks_right() {
        let t = timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
        assert!(t.starts_with("20"));
    }
}
