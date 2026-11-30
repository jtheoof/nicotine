//! The local date and time, without a date library: the system clock,
//! shifted by the C library's zone rules (Linux; UTC elsewhere), turned
//! into a civil date.

use std::time::SystemTime;

/// A local date and time, to the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
}

impl LocalTime {
    /// Now.
    pub fn now() -> Self {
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
        Self::from_secs(secs)
    }

    /// The civil date and time `secs` seconds after 1970-01-01 00:00.
    fn from_secs(secs: i64) -> Self {
        let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
        // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        LocalTime {
            year: yoe + era * 400 + i64::from(month <= 2),
            month,
            day,
            hour: rem / 3600,
            minute: rem % 3600 / 60,
            second: rem % 60,
        }
    }

    /// `YYYYmmdd-HHMMSS`.
    pub fn compact(&self) -> String {
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// `YYYY-mm-ddTHH-MM-SS`: ISO 8601 with dashes for colons, for file
    /// names.
    pub fn file_stamp(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}-{:02}-{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_a_known_instant() {
        // 2026-11-29 21:46:03 UTC.
        let t = LocalTime::from_secs(1_795_988_763);
        assert_eq!(t.compact(), "20261129-214603");
        assert_eq!(t.file_stamp(), "2026-11-29T21-46-03");
        // A leap day, and the epoch.
        assert_eq!(
            LocalTime::from_secs(951_782_400).compact(),
            "20000229-000000"
        );
        assert_eq!(LocalTime::from_secs(0).file_stamp(), "1970-01-01T00-00-00");
    }
}
