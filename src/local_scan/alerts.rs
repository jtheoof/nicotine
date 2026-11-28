//! When to alert: once per system, again when more threats show up.
//!
//! Every client in a system sees the same Local, so they are grouped by
//! system and the system's threat count is the highest any of its
//! clients reports (one may lag behind, or be covered by a window).
//!
//! A system alerts when its count goes above the highest it had over the
//! last `SETTLE` ("3 threats"). A count that wobbles (13, 12, 13: a flag
//! scrolled half out of view, a pilot who logs off and back on) stays
//! quiet; a lower count that holds for `SETTLE` becomes the new
//! baseline, so a pilot who arrives after another left alerts again.
//!
//! Standing flags can blink (EVE's "blink" colortag option): in the dark
//! phase a flag is too dim to tell from the space behind the window, so
//! it is missing from that frame. A client's count is the highest of its
//! frames over the last `HOLD`, which spans several blinks.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// How far back a client's count looks.
pub const HOLD: Duration = Duration::from_secs(2);
/// How long a lower count must hold before it becomes the baseline.
pub const SETTLE: Duration = Duration::from_secs(30);

/// A client's recent threat counts, with when they were seen.
#[derive(Debug, Default)]
pub struct Samples(VecDeque<(Instant, u32)>);

impl Samples {
    pub fn push(&mut self, at: Instant, count: u32) {
        while self.0.front().is_some_and(|&(t, _)| t + HOLD < at) {
            self.0.pop_front();
        }
        self.0.push_back((at, count));
    }

    /// The highest count over the `HOLD` before the latest sample.
    pub fn count(&self) -> Option<u32> {
        self.0.iter().map(|&(_, n)| n).max()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Where a client is and what it sees.
#[derive(Debug, Clone)]
pub struct Client {
    pub character: String,
    /// The solar system, if the Local log told us; clients with no known
    /// system are alerted on alone.
    pub system: Option<String>,
    /// `None` when the client has no recent frame (minimized, still
    /// loading...): it neither raises nor lowers its system's count.
    pub threats: Option<u32>,
}

/// One notification to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    /// The system name, or the character's when the system is unknown.
    pub place: String,
    pub known_system: bool,
    pub threats: u32,
    /// The characters in that system, in input order.
    pub characters: Vec<String>,
}

#[derive(Default)]
pub struct Alerts {
    /// Place -> its counts over the last `SETTLE`, oldest first. The latest
    /// is kept however old, so a client that goes blind for a while comes
    /// back to the count it left.
    seen: HashMap<String, VecDeque<(Instant, u32)>>,
}

impl Alerts {
    /// Feed the current state of every client; returns what to send.
    pub fn update(&mut self, clients: &[Client], now: Instant) -> Vec<Alert> {
        // Place -> (known system, highest count, characters), in order.
        let mut places: Vec<(String, bool, Option<u32>, Vec<String>)> = Vec::new();
        for c in clients {
            let (place, known) = match &c.system {
                Some(s) => (s.clone(), true),
                None => (c.character.clone(), false),
            };
            let entry = match places.iter_mut().position(|p| p.0 == place) {
                Some(i) => &mut places[i],
                None => {
                    places.push((place, known, None, Vec::new()));
                    places.last_mut().unwrap()
                }
            };
            entry.2 = entry.2.max(c.threats);
            entry.3.push(c.character.clone());
        }

        // Forget places no client is in any more.
        self.seen
            .retain(|place, _| places.iter().any(|p| &p.0 == place));

        let mut alerts = Vec::new();
        for (place, known_system, threats, characters) in places {
            let Some(threats) = threats else {
                continue;
            };
            let seen = self.seen.entry(place.clone()).or_default();
            while seen.len() > 1 && seen[0].0 + SETTLE < now {
                seen.pop_front();
            }
            let baseline = seen.iter().map(|&(_, n)| n).max().unwrap_or(0);
            if threats > baseline {
                alerts.push(Alert {
                    place,
                    known_system,
                    threats,
                    characters,
                });
            }
            seen.push_back((now, threats));
        }
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `s` seconds into a test.
    fn at(s: u64) -> Instant {
        thread_local!(static START: Instant = Instant::now());
        START.with(|t| *t + Duration::from_secs(s))
    }

    fn client(character: &str, system: Option<&str>, threats: Option<u32>) -> Client {
        Client {
            character: character.into(),
            system: system.map(Into::into),
            threats,
        }
    }

    fn places(alerts: &[Alert]) -> Vec<(&str, u32)> {
        alerts
            .iter()
            .map(|a| (a.place.as_str(), a.threats))
            .collect()
    }

    #[test]
    fn one_alert_per_system() {
        let mut alerts = Alerts::default();
        let sent = alerts.update(
            &[
                client("A", Some("N2IS-B"), Some(1)),
                client("B", Some("N2IS-B"), Some(1)),
                client("C", Some("Jita"), Some(0)),
            ],
            at(0),
        );
        assert_eq!(places(&sent), [("N2IS-B", 1)]);
        assert_eq!(sent[0].characters, ["A", "B"]);
        // Same state: nothing new.
        assert!(alerts
            .update(
                &[
                    client("A", Some("N2IS-B"), Some(1)),
                    client("B", Some("N2IS-B"), Some(1)),
                ],
                at(1)
            )
            .is_empty());
    }

    #[test]
    fn more_threats_alert_again_a_wobble_does_not() {
        let mut alerts = Alerts::default();
        alerts.update(&[client("A", Some("X"), Some(1))], at(0));
        // One client lags: the highest count counts.
        let sent = alerts.update(
            &[
                client("A", Some("X"), Some(3)),
                client("B", Some("X"), Some(1)),
            ],
            at(1),
        );
        assert_eq!(places(&sent), [("X", 3)]);
        // 3, 2, 3 within `SETTLE`: one flag flickered, nothing new.
        let x = |n| [client("A", Some("X"), Some(n))];
        assert!(alerts.update(&x(2), at(2)).is_empty());
        assert!(alerts.update(&x(3), at(3)).is_empty());
        // 2 for longer than `SETTLE`, then 3: someone new came in.
        for s in 4..=40 {
            assert!(alerts.update(&x(2), at(s)).is_empty());
        }
        assert_eq!(places(&alerts.update(&x(3), at(41))), [("X", 3)]);
    }

    #[test]
    fn clears_at_zero_and_ignores_blind_clients() {
        let mut alerts = Alerts::default();
        let x = |n| [client("A", Some("X"), n)];
        alerts.update(&x(Some(2)), at(0));
        // No frame for a long while: the count it left is kept.
        assert!(alerts.update(&x(None), at(1)).is_empty());
        assert!(alerts.update(&x(Some(2)), at(100)).is_empty());
        assert!(alerts.update(&x(Some(0)), at(101)).is_empty());
        // Back too soon: the same pilot.
        assert!(alerts.update(&x(Some(1)), at(102)).is_empty());
        assert!(alerts.update(&x(Some(0)), at(103)).is_empty());
        // Clear for `SETTLE`: the next one alerts.
        assert!(alerts.update(&x(Some(0)), at(134)).is_empty());
        assert_eq!(places(&alerts.update(&x(Some(1)), at(135))), [("X", 1)]);
    }

    #[test]
    fn each_system_and_unknown_systems_alone() {
        let mut alerts = Alerts::default();
        let sent = alerts.update(
            &[
                client("A", Some("X"), Some(1)),
                client("B", Some("Y"), Some(2)),
                client("C", None, Some(1)),
                client("D", None, Some(1)),
            ],
            at(2),
        );
        assert_eq!(places(&sent), [("X", 1), ("Y", 2), ("C", 1), ("D", 1)]);
        assert!(!sent[2].known_system);
    }

    #[test]
    fn jumping_into_a_hostile_system_alerts() {
        let mut alerts = Alerts::default();
        alerts.update(
            &[
                client("A", Some("X"), Some(1)),
                client("B", Some("Y"), Some(0)),
            ],
            at(3),
        );
        // B jumps into X: X already alerted for 1, nothing new.
        assert!(alerts
            .update(
                &[
                    client("A", Some("X"), Some(1)),
                    client("B", Some("X"), Some(1)),
                ],
                at(4)
            )
            .is_empty());
        // A leaves X for Z, where 2 are waiting.
        assert_eq!(
            places(&alerts.update(
                &[
                    client("A", Some("Z"), Some(2)),
                    client("B", Some("X"), Some(1)),
                ],
                at(5)
            )),
            [("Z", 2)]
        );
    }

    #[test]
    fn samples_ride_over_a_blink() {
        let ms = |n| at(0) + Duration::from_millis(n);
        let mut s = Samples::default();
        assert_eq!(s.count(), None);
        // A flag in its dark phase every other frame, a third of a second
        // apart: still counted.
        for (i, n) in [1, 0, 1, 0, 0].into_iter().enumerate() {
            s.push(ms(i as u64 * 333), n);
            assert_eq!(s.count(), Some(1));
        }
        // Gone for longer than `HOLD`.
        s.push(ms(3500), 0);
        assert_eq!(s.count(), Some(0));
    }
}
