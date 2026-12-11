//! When a cron job runs, as typed values instead of a string, so a mistake is found where it is
//! written. Always UTC.
//!
//! ```
//! use graft::{Schedule, Weekday};
//! let nightly = Schedule::daily(3, 0); // every day at 03:00
//! let digest = Schedule::weekly(&[Weekday::Mon, Weekday::Fri], 9, 0);
//! let refresh = Schedule::every(std::time::Duration::from_secs(6 * 3600));
//! ```
//!
//! A schedule that cannot exist (hour 24, April 31st) panics where it is written, before the
//! service starts, like the other declaration mistakes. graft-engine also refuses anything that would
//! run more than once an hour.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weekday {
    Sun = 0,
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Month {
    Jan = 1,
    Feb,
    Mar,
    Apr,
    May,
    Jun,
    Jul,
    Aug,
    Sep,
    Oct,
    Nov,
    Dec,
}

impl Month {
    fn longest(self) -> u32 {
        [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][self as usize - 1]
    }
}

/// A cron schedule as 5 fields. Build one with the constructors; pass it to `App::cron`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule(String);

impl AsRef<str> for Schedule {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn at(hour: u32, minute: u32) -> (u32, u32) {
    assert!(hour < 24, "graft: schedule hour {hour} must be 0 to 23");
    assert!(minute < 60, "graft: schedule minute {minute} must be 0 to 59");
    (hour, minute)
}

fn on(dom: &str, month: &str, dow: &str, hour: u32, minute: u32) -> Schedule {
    let (h, m) = at(hour, minute);
    Schedule(format!("{m} {h} {dom} {month} {dow}"))
}

impl Schedule {
    /// Every `d`, a whole number of hours from 1 to 23 (every 6 hours is at 00:00, 06:00, 12:00
    /// and 18:00). Use `daily` for once a day.
    pub fn every(d: Duration) -> Schedule {
        let secs = d.as_secs();
        assert!(
            d.subsec_nanos() == 0 && secs % 3600 == 0 && (1..24).contains(&(secs / 3600)),
            "graft: Schedule::every({d:?}) must be a whole number of hours from 1 to 23 (use daily for once a day)"
        );
        match secs / 3600 {
            1 => Schedule("0 * * * *".into()),
            n => Schedule(format!("0 */{n} * * *")),
        }
    }

    /// Every hour, `minute` past it.
    pub fn hourly(minute: u32) -> Schedule {
        assert!(minute < 60, "graft: Schedule::hourly({minute}): minute must be 0 to 59");
        Schedule(format!("{minute} * * * *"))
    }

    /// Every day at `hour`:`minute`.
    pub fn daily(hour: u32, minute: u32) -> Schedule {
        on("*", "*", "*", hour, minute)
    }

    /// On each of `days`, at `hour`:`minute`.
    pub fn weekly(days: &[Weekday], hour: u32, minute: u32) -> Schedule {
        assert!(!days.is_empty(), "graft: Schedule::weekly needs at least one weekday");
        let mut nums: Vec<u32> = days.iter().map(|d| *d as u32).collect();
        nums.sort_unstable();
        nums.dedup();
        let list = nums.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        on("*", "*", &list, hour, minute)
    }

    /// Monday to Friday.
    pub fn weekdays(hour: u32, minute: u32) -> Schedule {
        on("*", "*", "1-5", hour, minute)
    }

    /// Saturday and Sunday.
    pub fn weekends(hour: u32, minute: u32) -> Schedule {
        on("*", "*", "0,6", hour, minute)
    }

    /// On `day` (1 to 31; a month without it is skipped) of every month.
    pub fn monthly(day: u32, hour: u32, minute: u32) -> Schedule {
        assert!((1..=31).contains(&day), "graft: Schedule::monthly({day}): day must be 1 to 31");
        on(&day.to_string(), "*", "*", hour, minute)
    }

    /// Once a year, on `month` and `day`.
    pub fn yearly(month: Month, day: u32, hour: u32, minute: u32) -> Schedule {
        assert!(
            (1..=month.longest()).contains(&day),
            "graft: Schedule::yearly: {month:?} has no day {day}"
        );
        on(&day.to_string(), &(month as u32).to_string(), "*", hour, minute)
    }
}
