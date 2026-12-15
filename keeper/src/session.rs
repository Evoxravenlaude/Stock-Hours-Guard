//! US equity session state from a UTC timestamp.
//!
//! Regular:    09:30-16:00 ET, Mon-Fri, non-holiday
//! PreMarket:  04:00-09:30 ET
//! PostMarket: 16:00-20:00 ET
//! Overnight:  20:00-04:00 ET on the 24/5 schedule (Sun 20:00 ET to Fri 20:00 ET)
//! Closed:     Fri 20:00 ET to Sun 20:00 ET, and NYSE holidays (all day)
//!
//! Contract enum order: Closed=0, PreMarket=1, Regular=2, PostMarket=3, Overnight=4

use chrono::{DateTime, Datelike, Timelike, Utc, Weekday};
use chrono_tz::America::New_York;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Session {
    Closed = 0,
    PreMarket = 1,
    Regular = 2,
    PostMarket = 3,
    Overnight = 4,
}

impl Session {
    /// Value of the matching `IStockGuard.Session` enum member.
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Closed => "Closed",
            Self::PreMarket => "PreMarket",
            Self::Regular => "Regular",
            Self::PostMarket => "PostMarket",
            Self::Overnight => "Overnight",
        }
    }
}

/// NYSE full-day holidays. Extend yearly; early closes (13:00 ET) listed separately.
#[rustfmt::skip]
pub const NYSE_HOLIDAYS: &[&str] = &[
    "2026-01-01", "2026-01-19", "2026-02-16", "2026-04-03", "2026-05-25", "2026-06-19",
    "2026-07-03", "2026-09-07", "2026-11-26", "2026-12-25",
    "2027-01-01", "2027-01-18", "2027-02-15", "2027-03-26", "2027-05-31", "2027-06-18",
    "2027-07-05", "2027-09-06", "2027-11-25", "2027-12-24",
];
pub const NYSE_EARLY_CLOSE: &[&str] = &["2026-11-27", "2026-12-24", "2027-11-26"];

pub fn session_at(t: DateTime<Utc>) -> Session {
    let et = t.with_timezone(&New_York);
    let ymd = et.format("%Y-%m-%d").to_string();
    let mins = et.hour() * 60 + et.minute();
    let holiday = NYSE_HOLIDAYS.contains(&ymd.as_str());
    let close = if NYSE_EARLY_CLOSE.contains(&ymd.as_str()) { 13 * 60 } else { 16 * 60 };
    let overnight_hours = !(4 * 60..20 * 60).contains(&mins); // 20:00-04:00 ET

    match et.weekday() {
        Weekday::Sat => return Session::Closed,
        Weekday::Sun => return if mins >= 20 * 60 { Session::Overnight } else { Session::Closed },
        Weekday::Fri if mins >= 20 * 60 => return Session::Closed,
        _ => {}
    }
    if holiday {
        // holiday: no regular/pre/post; overnight keeps running on 24/5 rails
        return if overnight_hours { Session::Overnight } else { Session::Closed };
    }
    if overnight_hours {
        return Session::Overnight;
    }
    if mins < 9 * 60 + 30 {
        return Session::PreMarket;
    }
    if mins < close {
        return Session::Regular;
    }
    Session::PostMarket
}

pub fn session_now() -> Session {
    session_at(Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ISO strings with an explicit -04:00 (EDT) or -05:00 (EST) offset, as in the original suite.
    fn et(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn regular_hours() {
        assert_eq!(session_at(et("2026-09-22T10:00:00-04:00")), Session::Regular);
    }
    #[test]
    fn pre_market() {
        assert_eq!(session_at(et("2026-09-22T08:00:00-04:00")), Session::PreMarket);
    }
    #[test]
    fn post_market() {
        assert_eq!(session_at(et("2026-09-22T17:30:00-04:00")), Session::PostMarket);
    }
    #[test]
    fn overnight_weekday() {
        assert_eq!(session_at(et("2026-09-23T02:00:00-04:00")), Session::Overnight);
    }
    #[test]
    fn saturday_closed() {
        assert_eq!(session_at(et("2026-09-26T12:00:00-04:00")), Session::Closed);
    }
    #[test]
    fn sunday_before_8pm_closed() {
        assert_eq!(session_at(et("2026-09-27T18:00:00-04:00")), Session::Closed);
    }
    #[test]
    fn sunday_8pm_overnight_opens() {
        assert_eq!(session_at(et("2026-09-27T20:30:00-04:00")), Session::Overnight);
    }
    #[test]
    fn friday_after_8pm_closed() {
        assert_eq!(session_at(et("2026-09-25T21:00:00-04:00")), Session::Closed);
    }
    #[test]
    fn thanksgiving_closed_midday() {
        assert_eq!(session_at(et("2026-11-26T11:00:00-05:00")), Session::Closed);
    }
    #[test]
    fn early_close_day_post_market_at_2pm() {
        assert_eq!(session_at(et("2026-11-27T14:00:00-05:00")), Session::PostMarket);
    }
}
