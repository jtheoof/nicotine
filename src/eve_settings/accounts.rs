//! Which characters belong to which EVE account, and the settings profile
//! each account runs with.
//!
//! None of this can be read from the settings files: account files carry
//! no name, and their save times don't reliably match the character's.
//! It is filled in by Detect (one client session, see `detect`) or by hand
//! in the panel.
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
