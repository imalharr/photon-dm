//! Weekly per-queue schedule window logic and injectable clock abstraction.

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Local, Timelike, Weekday};
use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Bitmask constants for days of the week (`Mon` = bit 0 .. `Sun` = bit 6).
pub const DAY_MON: u8 = 1 << 0;
/// Tuesday bit.
pub const DAY_TUE: u8 = 1 << 1;
/// Wednesday bit.
pub const DAY_WED: u8 = 1 << 2;
/// Thursday bit.
pub const DAY_THU: u8 = 1 << 3;
/// Friday bit.
pub const DAY_FRI: u8 = 1 << 4;
/// Saturday bit.
pub const DAY_SAT: u8 = 1 << 5;
/// Sunday bit.
pub const DAY_SUN: u8 = 1 << 6;
/// All seven days enabled.
pub const DAYS_ALL: u8 = 0b0111_1111;

/// Clock abstraction so scheduler logic can be tested deterministically with a fake clock.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Returns the current local wall-clock timestamp.
    fn now(&self) -> DateTime<Local>;
}

/// Real system clock backed by `chrono::Local::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Local> {
        Local::now()
    }
}

/// Controllable clock for unit and integration tests.
#[derive(Debug, Clone)]
pub struct FakeClock {
    inner: Arc<Mutex<DateTime<Local>>>,
}

impl FakeClock {
    /// Creates a fake clock initialized to `initial`.
    #[must_use]
    pub fn new(initial: DateTime<Local>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(initial)),
        }
    }

    /// Sets the current time to `dt`.
    pub fn set(&self, dt: DateTime<Local>) {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = dt;
    }

    /// Advances the current time by `duration`.
    pub fn advance(&self, duration: chrono::Duration) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        *guard += duration;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> DateTime<Local> {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Weekly schedule attached to a queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSchedule {
    /// Unique schedule ID.
    pub id: String,
    /// Queue this schedule governs.
    pub queue_id: String,
    /// Whether the schedule window is enforced.
    pub enabled: bool,
    /// Bitmask of enabled weekdays (`DAY_MON`..=`DAY_SUN`).
    pub days_mask: u8,
    /// Start time in minutes since midnight (`0..=1439`).
    pub start_minute: u16,
    /// Stop time in minutes since midnight (`0..=1440`).
    ///
    /// When `start_minute < stop_minute`, the window is `[start_minute, stop_minute)` on each
    /// enabled day. When `start_minute > stop_minute`, the window wraps overnight from
    /// `start_minute` on an enabled day until `stop_minute` on the following day.
    /// When `start_minute == stop_minute`, the full 24 hours of each enabled day are active.
    pub stop_minute: u16,
}

impl QueueSchedule {
    /// Validates schedule bounds.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.days_mask & !DAYS_ALL != 0 {
            return Err(CoreError::InvalidArgument(format!(
                "invalid days_mask {:#x} (only bits 0..=6 are valid)",
                self.days_mask
            )));
        }
        if self.start_minute >= 1440 {
            return Err(CoreError::InvalidArgument(format!(
                "start_minute must be 0..=1439, got {}",
                self.start_minute
            )));
        }
        if self.stop_minute > 1440 {
            return Err(CoreError::InvalidArgument(format!(
                "stop_minute must be 0..=1440, got {}",
                self.stop_minute
            )));
        }
        Ok(())
    }

    /// Returns `true` if this queue is allowed to run at local timestamp `dt`.
    ///
    /// Disabled schedules always return `true`.
    #[must_use]
    pub fn is_active_at(&self, dt: DateTime<Local>) -> bool {
        if !self.enabled {
            return true;
        }
        if self.days_mask == 0 {
            return false;
        }

        let today_bit = weekday_bit(dt.weekday());
        let yesterday_bit = weekday_bit(dt.weekday().pred());
        let minute = (dt.hour() * 60 + dt.minute()) as u16;

        if self.start_minute == self.stop_minute {
            // 24-hour window on enabled days.
            (self.days_mask & today_bit) != 0
        } else if self.start_minute < self.stop_minute {
            // Same-day window: [start, stop) on enabled days.
            (self.days_mask & today_bit) != 0
                && minute >= self.start_minute
                && minute < self.stop_minute
        } else {
            // Overnight window: [start, 24:00) on enabled day, or [00:00, stop) after an enabled day.
            let in_tonight = (self.days_mask & today_bit) != 0 && minute >= self.start_minute;
            let in_prev_overnight =
                (self.days_mask & yesterday_bit) != 0 && minute < self.stop_minute;
            in_tonight || in_prev_overnight
        }
    }
}

/// Converts a `chrono::Weekday` into its single-bit mask (`DAY_MON`..`DAY_SUN`).
#[must_use]
pub const fn weekday_bit(day: Weekday) -> u8 {
    match day {
        Weekday::Mon => DAY_MON,
        Weekday::Tue => DAY_TUE,
        Weekday::Wed => DAY_WED,
        Weekday::Thu => DAY_THU,
        Weekday::Fri => DAY_FRI,
        Weekday::Sat => DAY_SAT,
        Weekday::Sun => DAY_SUN,
    }
}

/// Parses a `HH:MM` time string into minutes since midnight (`0..=1439`, or `24:00` -> `1440` when allowed).
pub fn parse_hhmm(raw: &str, allow_2400: bool) -> Result<u16, CoreError> {
    let trimmed = raw.trim();
    let Some((h_str, m_str)) = trimmed.split_once(':') else {
        return Err(CoreError::InvalidArgument(format!(
            "invalid time '{raw}' (expected HH:MM)"
        )));
    };
    let hours: u16 = h_str
        .parse()
        .map_err(|_| CoreError::InvalidArgument(format!("invalid hour in '{raw}'")))?;
    let mins: u16 = m_str
        .parse()
        .map_err(|_| CoreError::InvalidArgument(format!("invalid minute in '{raw}'")))?;

    if allow_2400 && hours == 24 && mins == 0 {
        return Ok(1440);
    }
    if hours >= 24 || mins >= 60 {
        return Err(CoreError::InvalidArgument(format!(
            "time '{raw}' out of range"
        )));
    }
    Ok(hours * 60 + mins)
}

/// Formats minutes since midnight into `HH:MM`.
#[must_use]
pub fn format_hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// Parses a comma-separated list of weekday names (for example `"mon,wed,fri"` or `"all"`).
pub fn parse_days_mask(raw: &str) -> Result<u8, CoreError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidArgument(
            "days list cannot be empty".to_owned(),
        ));
    }
    if trimmed == "all" || trimmed == "daily" {
        return Ok(DAYS_ALL);
    }
    if trimmed == "weekdays" {
        return Ok(DAY_MON | DAY_TUE | DAY_WED | DAY_THU | DAY_FRI);
    }
    if trimmed == "weekends" {
        return Ok(DAY_SAT | DAY_SUN);
    }

    let mut mask = 0u8;
    for token in trimmed.split(',') {
        let bit = match token.trim() {
            "mon" | "monday" => DAY_MON,
            "tue" | "tues" | "tuesday" => DAY_TUE,
            "wed" | "wednesday" => DAY_WED,
            "thu" | "thur" | "thurs" | "thursday" => DAY_THU,
            "fri" | "friday" => DAY_FRI,
            "sat" | "saturday" => DAY_SAT,
            "sun" | "sunday" => DAY_SUN,
            other => {
                return Err(CoreError::InvalidArgument(format!(
                    "unknown weekday '{other}'"
                )));
            }
        };
        mask |= bit;
    }
    Ok(mask)
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn local_dt(year: i32, month: u32, day: u32, hour: u32, min: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, min, 0)
            .single()
            .expect("valid local datetime")
    }

    #[test]
    fn same_day_window_checks_day_and_bounds() {
        // 2026-12-07 is a Monday.
        let sched = QueueSchedule {
            id: "s1".to_owned(),
            queue_id: "default".to_owned(),
            enabled: true,
            days_mask: DAY_MON | DAY_WED,
            start_minute: 9 * 60,
            stop_minute: 17 * 60,
        };

        assert!(!sched.is_active_at(local_dt(2026, 12, 7, 8, 59)));
        assert!(sched.is_active_at(local_dt(2026, 12, 7, 9, 0)));
        assert!(sched.is_active_at(local_dt(2026, 12, 7, 16, 59)));
        assert!(!sched.is_active_at(local_dt(2026, 12, 7, 17, 0)));
        // Tuesday is not enabled.
        assert!(!sched.is_active_at(local_dt(2026, 12, 8, 12, 0)));
        // Wednesday is enabled.
        assert!(sched.is_active_at(local_dt(2026, 12, 9, 12, 0)));
    }

    #[test]
    fn overnight_window_spans_into_next_morning() {
        // 2026-12-07 is Monday; window is Monday 23:00 -> Tuesday 06:00.
        let sched = QueueSchedule {
            id: "s2".to_owned(),
            queue_id: "night".to_owned(),
            enabled: true,
            days_mask: DAY_MON,
            start_minute: 23 * 60,
            stop_minute: 6 * 60,
        };

        assert!(!sched.is_active_at(local_dt(2026, 12, 7, 22, 59)));
        assert!(sched.is_active_at(local_dt(2026, 12, 7, 23, 0)));
        assert!(sched.is_active_at(local_dt(2026, 12, 8, 3, 30)));
        assert!(!sched.is_active_at(local_dt(2026, 12, 8, 6, 0)));
        assert!(!sched.is_active_at(local_dt(2026, 12, 8, 23, 30)));
    }

    #[test]
    fn disabled_schedule_is_always_active() {
        let sched = QueueSchedule {
            id: "s3".to_owned(),
            queue_id: "default".to_owned(),
            enabled: false,
            days_mask: 0,
            start_minute: 9 * 60,
            stop_minute: 10 * 60,
        };
        assert!(sched.is_active_at(local_dt(2026, 12, 7, 12, 0)));
    }
}
