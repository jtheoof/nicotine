//! When the grid scan alerts: when a client's overview lists more entries
//! than it did, once for every client of a system that sees it.
//!
//! Unlike Local, the overview is per grid: two clients in one system may
//! be on different grids and see different things. So each client keeps
//! its own baseline, the highest count it had over the last
//! `alerts::SETTLE` (the same rules as Local: a wobble stays quiet, a lower
//! count that holds becomes the new baseline). A client that lists more
//! than its baseline alerts.
//!
//! Each alerting tab has its own baselines: going from a tab listing 2 to
//! one listing 3 isn't 3 newcomers.
//!
//! Clients on one grid see a newcomer within a capture or two of each
//! other: a system's alerts on a tab within `ECHO` of the last one, and
//! for no more entries than it reported, are that same newcomer and stay
//! quiet.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use super::alerts::SETTLE;

/// How long after an alert the same count from another client of the
/// system is taken for the same arrival.
pub const ECHO: Duration = Duration::from_secs(4);

/// What a client's overview shows.
#[derive(Debug, Clone)]
pub struct Client {
    pub character: String,
    /// The solar system, if the Local log told us; clients with no known
    /// system are alerted on alone.
    pub system: Option<String>,
    /// The selected tab's name ("Tab N" when the user didn't name it).
    pub tab: Option<String>,
    /// Entries listed; `None` when a tab that doesn't alert is selected or
    /// the client has no recent frame: its baselines are kept as they were.
    pub entries: Option<u32>,
}

/// One notification to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    /// The system name, or the character's when the system is unknown.
    pub place: String,
    pub known_system: bool,
    /// The tab's name.
    pub tab: Option<String>,
    /// The most entries any of `characters` lists.
    pub entries: u32,
    /// The clients that see more than before, in input order.
    pub characters: Vec<String>,
}

/// A character or a place, and a saved tab's name (`None` unsaved).
type Key = (String, Option<String>);

#[derive(Default)]
pub struct Alerts {
    /// (Character, tab) -> its counts over the last `SETTLE`, oldest
    /// first. The latest is kept however old, so a client that went to
    /// another tab comes back to the count it left.
    seen: HashMap<Key, VecDeque<(Instant, u32)>>,
    /// (Place, tab) -> when it last alerted, and for how many entries.
    last: HashMap<Key, (Instant, u32)>,
}

impl Alerts {
    /// Feed the current state of every client; returns what to send.
    pub fn update(&mut self, clients: &[Client], now: Instant) -> Vec<Alert> {
        self.seen
            .retain(|(character, _), _| clients.iter().any(|c| &c.character == character));
        self.last.retain(|_, (at, _)| *at + ECHO > now);

        // (Place, tab) -> (known system, most entries, characters), in
        // order.
        let mut rising: Vec<(Key, bool, u32, Vec<String>)> = Vec::new();
        for c in clients {
            let Some(entries) = c.entries else {
                continue;
            };
            let seen = self
                .seen
                .entry((c.character.clone(), c.tab.clone()))
                .or_default();
            while seen.len() > 1 && seen[0].0 + SETTLE < now {
                seen.pop_front();
            }
            let baseline = seen.iter().map(|&(_, n)| n).max().unwrap_or(0);
            seen.push_back((now, entries));
            if entries <= baseline {
                continue;
            }
            let (place, known) = match &c.system {
                Some(s) => (s.clone(), true),
                None => (c.character.clone(), false),
            };
            let place = (place, c.tab.clone());
            match rising.iter_mut().find(|r| r.0 == place) {
                Some(r) => {
                    r.2 = r.2.max(entries);
                    r.3.push(c.character.clone());
                }
                None => rising.push((place, known, entries, vec![c.character.clone()])),
            }
        }

        let mut alerts = Vec::new();
        for (place, known_system, entries, characters) in rising {
            if self.last.get(&place).is_some_and(|&(_, n)| entries <= n) {
                continue;
            }
            self.last.insert(place.clone(), (now, entries));
            let (place, tab) = place;
            alerts.push(Alert {
                place,
                known_system,
                tab,
                entries,
                characters,
            });
        }
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ms` milliseconds into a test.
    fn at(ms: u64) -> Instant {
        thread_local!(static START: Instant = Instant::now());
        START.with(|t| *t + Duration::from_millis(ms))
    }

    fn client(character: &str, system: Option<&str>, entries: Option<u32>) -> Client {
        Client {
            character: character.into(),
            system: system.map(Into::into),
            tab: None,
            entries,
        }
    }

    fn on(tab: &str, mut c: Client) -> Client {
        c.tab = Some(tab.into());
        c
    }

    fn sent(alerts: &[Alert]) -> Vec<(&str, u32, Vec<&str>)> {
        alerts
            .iter()
            .map(|a| {
                (
                    a.place.as_str(),
                    a.entries,
                    a.characters.iter().map(String::as_str).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn one_alert_for_a_grid_of_clients() {
        let mut alerts = Alerts::default();
        let grid = |a, b| [client("A", Some("X"), a), client("B", Some("X"), b)];
        assert!(alerts.update(&grid(Some(0), Some(0)), at(0)).is_empty());
        // A rat lands; A sees it first, B a capture later.
        assert_eq!(
            sent(&alerts.update(&grid(Some(1), Some(0)), at(1000))),
            [("X", 1, vec!["A"])]
        );
        assert!(alerts.update(&grid(Some(1), Some(1)), at(2000)).is_empty());
        // Both see the next one at once: one alert naming both.
        assert_eq!(
            sent(&alerts.update(&grid(Some(2), Some(2)), at(10_000))),
            [("X", 2, vec!["A", "B"])]
        );
    }

    #[test]
    fn other_grids_of_a_system_alert_on_their_own() {
        let mut alerts = Alerts::default();
        let x = |a, b| {
            [
                client("A", Some("X"), Some(a)),
                client("B", Some("X"), Some(b)),
            ]
        };
        alerts.update(&x(3, 0), at(0));
        // A ratting with 3 rats; B, on another grid, gets its first.
        assert_eq!(
            sent(&alerts.update(&x(3, 1), at(10_000))),
            [("X", 1, vec!["B"])]
        );
        // Within ECHO of an alert, more entries than it reported still alert.
        assert_eq!(
            sent(&alerts.update(&x(3, 2), at(11_000))),
            [("X", 2, vec!["B"])]
        );
    }

    #[test]
    fn a_wobble_stays_quiet_a_new_arrival_after_settle_alerts() {
        let mut alerts = Alerts::default();
        let a = |n| [client("A", Some("X"), Some(n))];
        alerts.update(&a(2), at(0));
        // A row half scrolled out and back: nothing.
        assert!(alerts.update(&a(1), at(1000)).is_empty());
        assert!(alerts.update(&a(2), at(2000)).is_empty());
        // One killed, the lower count holds, then a new one lands.
        for s in 3..=40 {
            assert!(alerts.update(&a(1), at(s * 1000)).is_empty());
        }
        assert_eq!(
            sent(&alerts.update(&a(2), at(41_000))),
            [("X", 2, vec!["A"])]
        );
    }

    #[test]
    fn another_tab_keeps_the_baseline() {
        let mut alerts = Alerts::default();
        alerts.update(&[client("A", Some("X"), Some(2))], at(0));
        // On the Friendly tab for a while: no count.
        assert!(alerts
            .update(&[client("A", Some("X"), None)], at(60_000))
            .is_empty());
        // Back on the first tab: the same two, nothing new; a third alerts.
        assert!(alerts
            .update(&[client("A", Some("X"), Some(2))], at(61_000))
            .is_empty());
        assert_eq!(
            sent(&alerts.update(&[client("A", Some("X"), Some(3))], at(62_000))),
            [("X", 3, vec!["A"])]
        );
    }

    #[test]
    fn each_tab_has_its_own_baseline() {
        let mut alerts = Alerts::default();
        let a = |tab, n| [on(tab, client("A", Some("X"), Some(n)))];
        alerts.update(&a("Combat", 2), at(0));
        // Friendly lists 3 alts: new to that tab, it alerts once.
        let sent_now = alerts.update(&a("Friendly", 3), at(1000));
        assert_eq!(sent(&sent_now), [("X", 3, vec!["A"])]);
        assert_eq!(sent_now[0].tab.as_deref(), Some("Friendly"));
        // Back to Combat's 2, then Friendly's 3: nothing new on either.
        assert!(alerts.update(&a("Combat", 2), at(2000)).is_empty());
        assert!(alerts.update(&a("Friendly", 3), at(3000)).is_empty());
        // One more on Combat.
        assert_eq!(
            sent(&alerts.update(&a("Combat", 3), at(4000))),
            [("X", 3, vec!["A"])]
        );
    }

    #[test]
    fn unknown_systems_alert_alone() {
        let mut alerts = Alerts::default();
        let sent_now = alerts.update(
            &[
                client("A", None, Some(1)),
                client("B", None, Some(1)),
                client("C", Some("Y"), Some(0)),
            ],
            at(0),
        );
        assert_eq!(sent(&sent_now), [("A", 1, vec!["A"]), ("B", 1, vec!["B"])]);
        assert!(!sent_now[0].known_system);
    }
}
