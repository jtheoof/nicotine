//! Which characters belong to which EVE account, and the settings profile
//! each account runs with.
//!
//! None of this can be read from the settings files: account files carry
//! no name, and their save times don't reliably match the character's.
//! It is filled in by Detect (one client session, see `detect`), by hand
//! in the panel, or imported from `eve-copy-settings`' accounts file.
//! Stored in `eve_accounts.toml` next to `config.toml`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use super::layout::is_default;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The number in `core_user_<ID>.dat`.
    pub id: u64,
    /// A name for display (e.g. the launcher login); may be empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The launcher settings profile the account runs with; `None` for
    /// Default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default)]
    pub characters: Vec<String>,
}

impl Account {
    /// The account name, or its ID when it has none.
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            self.id.to_string()
        } else {
            self.name.clone()
        }
    }

    pub fn profile_name(&self) -> &str {
        self.profile
            .as_deref()
            .unwrap_or(super::layout::DEFAULT_PROFILE)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accounts {
    #[serde(default, rename = "account")]
    pub list: Vec<Account>,
}

impl Accounts {
    pub fn path() -> PathBuf {
        crate::config::Config::config_dir().join("eve_accounts.toml")
    }

    /// The saved accounts; none if there is no file yet.
    pub fn load() -> Result<Accounts, String> {
        match std::fs::read_to_string(Self::path()) {
            Ok(s) => toml::from_str(&s).map_err(|e| format!("{}: {e}", Self::path().display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Accounts::default()),
            Err(e) => Err(format!("{}: {e}", Self::path().display())),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let text = format!(
            "# EVE accounts and their characters, for Nicotine's settings sync.\n\
             # id: the number in core_user_<id>.dat. profile: the launcher settings\n\
             # profile the account runs with (its settings_<profile> folder); Default\n\
             # when absent.\n\n{body}"
        );
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
    }

    pub fn get(&self, id: u64) -> Option<&Account> {
        self.list.iter().find(|a| a.id == id)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Account> {
        self.list.iter_mut().find(|a| a.id == id)
    }

    /// The account of a character, by name (case-insensitive).
    pub fn of(&self, character: &str) -> Option<&Account> {
        self.list.iter().find(|a| {
            a.characters
                .iter()
                .any(|c| c.eq_ignore_ascii_case(character))
        })
    }

    /// An account by name (case-insensitive).
    pub fn by_name(&self, name: &str) -> Option<&Account> {
        self.list
            .iter()
            .find(|a| !a.name.is_empty() && a.name.eq_ignore_ascii_case(name))
    }

    /// Add an account with no characters, if it isn't listed yet.
    pub fn add(&mut self, id: u64) {
        if self.get(id).is_none() {
            self.list.push(Account {
                id,
                ..Account::default()
            });
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.list.retain(|a| a.id != id);
    }

    pub fn set_profile(&mut self, id: u64, profile: &str) {
        if let Some(a) = self.get_mut(id) {
            a.profile = (!is_default(profile)).then(|| profile.to_string());
        }
    }

    /// Put a character in an account, taking it out of any other.
    pub fn assign(&mut self, id: u64, character: &str) {
        for a in &mut self.list {
            a.characters.retain(|c| !c.eq_ignore_ascii_case(character));
        }
        if let Some(a) = self.get_mut(id) {
            a.characters.push(character.to_string());
        }
    }

    pub fn unassign(&mut self, character: &str) {
        for a in &mut self.list {
            a.characters.retain(|c| !c.eq_ignore_ascii_case(character));
        }
    }

    /// Record what Detect found: the account, its profile and the
    /// characters it saved (added to those already listed). Fails, changing
    /// nothing, if a character is listed under another account.
    pub fn record(
        &mut self,
        id: u64,
        name: &str,
        profile: &str,
        characters: &[String],
    ) -> Result<(), String> {
        for c in characters {
            if let Some(other) = self.of(c).filter(|a| a.id != id) {
                return Err(format!(
                    "{c} is listed under account {}; remove it there first",
                    other.label()
                ));
            }
        }
        let name = name.trim();
        if !name.is_empty() {
            if let Some(other) = self.by_name(name).filter(|a| a.id != id) {
                return Err(format!(
                    "{name} is already the name of account {}",
                    other.id
                ));
            }
        }
        self.add(id);
        let a = self.get_mut(id).expect("just added");
        if a.name.is_empty() {
            a.name = name.to_string();
        }
        a.profile = (!is_default(profile)).then(|| profile.to_string());
        for c in characters {
            if !a.characters.iter().any(|x| x.eq_ignore_ascii_case(c)) {
                a.characters.push(c.clone());
            }
        }
        Ok(())
    }

    /// `eve-copy-settings`' accounts file, if there is one.
    pub fn legacy_path() -> Option<PathBuf> {
        let p = dirs::config_dir()?
            .join("eve-copy-settings")
            .join("accounts");
        p.is_file().then_some(p)
    }

    /// Read `eve-copy-settings`' accounts file, one account per line:
    /// `<accountID> <account name> [@<profile>]: <character>, ...` (or
    /// the older `<accountID> <character>`). `#` starts a comment.
    pub fn parse_legacy(text: &str) -> Result<Accounts, String> {
        let mut out = Accounts::default();
        for (n, line) in text.lines().enumerate() {
            let n = n + 1;
            let line = line.split('#').next().unwrap_or("").replace('\r', "");
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let end = line
                .find(|c: char| c.is_whitespace() || c == ':')
                .unwrap_or(line.len());
            let id: u64 = line[..end].parse().map_err(|_| {
                format!("line {n}: expected \"<accountID> <account name> [@<profile>]: <character>, ...\"")
            })?;
            let rest = &line[end..];
            let (label, chars, profile) = match rest.split_once(':') {
                Some((label, chars)) => match label.split_once('@') {
                    Some((l, p)) => {
                        let p = p.trim();
                        if p.is_empty() {
                            return Err(format!("line {n}: empty profile after '@'"));
                        }
                        (l.trim(), chars, (!is_default(p)).then(|| p.to_string()))
                    }
                    None => (label.trim(), chars, None),
                },
                None => ("", rest, None),
            };
            let characters: Vec<String> = chars
                .split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(String::from)
                .collect();
            for c in &characters {
                if let Some(other) = out.of(c).filter(|a| a.id != id) {
                    return Err(format!(
                        "line {n}: {c} is already listed under account {}",
                        other.label()
                    ));
                }
            }
            if !label.is_empty() {
                if let Some(other) = out.by_name(label).filter(|a| a.id != id) {
                    return Err(format!(
                        "line {n}: account name {label} is already used by account {}",
                        other.id
                    ));
                }
            }
            out.add(id);
            let a = out.get_mut(id).expect("just added");
            if !label.is_empty() {
                if !a.name.is_empty() && !a.name.eq_ignore_ascii_case(label) {
                    return Err(format!(
                        "line {n}: account {id} is already listed as {}",
                        a.name
                    ));
                }
                a.name = label.to_string();
            }
            if let Some(p) = profile {
                if a.profile
                    .as_ref()
                    .is_some_and(|q| !q.eq_ignore_ascii_case(&p))
                {
                    return Err(format!(
                        "line {n}: account {id} is already listed with profile {}",
                        a.profile_name()
                    ));
                }
                a.profile = Some(p);
            }
            for c in characters {
                if !a.characters.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    a.characters.push(c);
                }
            }
        }
        Ok(out)
    }

    /// Add the accounts of `other`, replacing those with the same ID.
    pub fn import(&mut self, other: Accounts) {
        for a in other.list {
            for c in &a.characters {
                self.unassign(c);
            }
            match self.get_mut(a.id) {
                Some(slot) => *slot = a,
                None => self.list.push(a),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_legacy_file() {
        let text = "# comment\n\
                    111 Main: Pilot One\n\
                    222 Alts @Potato: Alt One, Alt Two # trailing\n\
                    333 Old Style\n\
                    222: Alt Three\n";
        let a = Accounts::parse_legacy(text).unwrap();
        assert_eq!(a.list.len(), 3);
        assert_eq!(a.of("pilot one").unwrap().id, 111);
        let alts = a.get(222).unwrap();
        assert_eq!(alts.name, "Alts");
        assert_eq!(alts.profile.as_deref(), Some("Potato"));
        assert_eq!(alts.characters, vec!["Alt One", "Alt Two", "Alt Three"]);
        assert_eq!(a.get(333).unwrap().characters, vec!["Old Style"]);
        assert_eq!(a.get(111).unwrap().profile_name(), "Default");
    }

    #[test]
    fn rejects_conflicts() {
        assert!(Accounts::parse_legacy("1 A: X\n2 B: x\n").is_err());
        assert!(Accounts::parse_legacy("1 A: X\n2 a: Y\n").is_err());
        assert!(Accounts::parse_legacy("1 A @P: X\n1 @Q: Y\n").is_err());
        assert!(Accounts::parse_legacy("x A: X\n").is_err());
        assert!(Accounts::parse_legacy("1 A @: X\n").is_err());
    }

    #[test]
    fn records_detected_accounts() {
        let mut a = Accounts::default();
        a.record(5, "Alts", "Potato", &["One".into()]).unwrap();
        a.record(5, "ignored", "Potato", &["Two".into(), "one".into()])
            .unwrap();
        let acct = a.get(5).unwrap();
        assert_eq!(acct.name, "Alts");
        assert_eq!(acct.characters, vec!["One", "Two"]);
        assert!(a.record(6, "", "Default", &["Two".into()]).is_err());
        a.record(6, "", "default", &["Three".into()]).unwrap();
        assert_eq!(a.get(6).unwrap().profile, None);
    }

    #[test]
    fn assign_moves_a_character() {
        let mut a = Accounts::default();
        a.add(1);
        a.add(2);
        a.assign(1, "X");
        a.assign(2, "x");
        assert!(a.get(1).unwrap().characters.is_empty());
        assert_eq!(a.of("X").unwrap().id, 2);
    }

    #[test]
    fn round_trips_toml() {
        let mut a = Accounts::default();
        a.record(33009889, "Main", "Default", &["Pilot".into()])
            .unwrap();
        a.record(2, "", "Potato", &[]).unwrap();
        let text = toml::to_string_pretty(&a).unwrap();
        assert_eq!(toml::from_str::<Accounts>(&text).unwrap(), a);
    }
}
