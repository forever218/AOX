use aox_types::{ErrorCode, ScheduleError, ScheduleTiming, MIN_SCHEDULE_INTERVAL_SECONDS};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp};

use crate::cron::CronSpec;
use crate::rrule::RRuleSpec;

/// Validates and normalizes one timing selector and returns its first strictly
/// future occurrence.
pub(crate) fn first_occurrence(
    timing: &ScheduleTiming,
    now_ms: i64,
) -> Result<(ScheduleTiming, i64), ScheduleError> {
    match timing {
        ScheduleTiming::After { after_seconds } => {
            if *after_seconds == 0 {
                return Err(invalid("after_seconds must be positive"));
            }
            let next = add_seconds(now_ms, *after_seconds)?;
            Ok((timing.clone(), next))
        }
        ScheduleTiming::At { at } => {
            let timestamp = at
                .parse::<Timestamp>()
                .map_err(|_| invalid("at must be an RFC 3339 timestamp with an offset"))?;
            let next = timestamp.as_millisecond();
            if next <= now_ms {
                return Err(invalid("at must be strictly in the future"));
            }
            Ok((
                ScheduleTiming::At {
                    at: timestamp.to_string(),
                },
                next,
            ))
        }
        ScheduleTiming::Every { every_seconds } => {
            if *every_seconds < MIN_SCHEDULE_INTERVAL_SECONDS {
                return Err(too_frequent(*every_seconds));
            }
            let next = add_seconds(now_ms, *every_seconds)?;
            Ok((timing.clone(), next))
        }
        ScheduleTiming::Daily { time, time_zone } => {
            let (hour, minute, second) = parse_time(time)?;
            let zone = parse_zone(time_zone)?;
            let next = next_daily(&zone, hour, minute, second, now_ms)?;
            Ok((
                ScheduleTiming::Daily {
                    time: format_time(hour, minute, second),
                    time_zone: normalized_zone_name(time_zone),
                },
                next,
            ))
        }
        ScheduleTiming::Weekly {
            time,
            time_zone,
            weekdays,
        } => {
            let (hour, minute, second) = parse_time(time)?;
            let zone = parse_zone(time_zone)?;
            let days = normalize_weekdays(weekdays)?;
            let next = next_weekly(&zone, hour, minute, second, &days, now_ms)?;
            Ok((
                ScheduleTiming::Weekly {
                    time: format_time(hour, minute, second),
                    time_zone: normalized_zone_name(time_zone),
                    weekdays: days,
                },
                next,
            ))
        }
        ScheduleTiming::Cron {
            expression,
            time_zone,
        } => {
            let spec = CronSpec::parse(expression)?;
            let zone = parse_zone(time_zone)?;
            let next = spec.next_after(&zone, now_ms).ok_or_else(|| {
                invalid("cron expression has no occurrence in the next five years")
            })?;
            Ok((
                ScheduleTiming::Cron {
                    expression: expression.split_whitespace().collect::<Vec<_>>().join(" "),
                    time_zone: normalized_zone_name(time_zone),
                },
                next,
            ))
        }
        ScheduleTiming::RRule { rrule } => {
            let spec = RRuleSpec::parse(rrule)?;
            let next = spec
                .next_after(now_ms)
                .ok_or_else(|| invalid("rrule has no future occurrence"))?;
            Ok((
                ScheduleTiming::RRule {
                    rrule: spec.normalized().to_string(),
                },
                next,
            ))
        }
    }
}

/// Next occurrence strictly after `after_ms` for a recurring kind.
pub(crate) fn next_occurrence(
    timing: &ScheduleTiming,
    after_ms: i64,
) -> Result<Option<i64>, ScheduleError> {
    match timing {
        ScheduleTiming::After { .. } | ScheduleTiming::At { .. } => Ok(None),
        ScheduleTiming::Every { every_seconds } => Ok(Some(add_seconds(after_ms, *every_seconds)?)),
        ScheduleTiming::Daily { time, time_zone } => {
            let (hour, minute, second) = parse_time(time)?;
            let zone = parse_zone(time_zone)?;
            Ok(Some(next_daily(&zone, hour, minute, second, after_ms)?))
        }
        ScheduleTiming::Weekly {
            time,
            time_zone,
            weekdays,
        } => {
            let (hour, minute, second) = parse_time(time)?;
            let zone = parse_zone(time_zone)?;
            Ok(Some(next_weekly(
                &zone, hour, minute, second, weekdays, after_ms,
            )?))
        }
        ScheduleTiming::Cron {
            expression,
            time_zone,
        } => {
            let spec = CronSpec::parse(expression)?;
            let zone = parse_zone(time_zone)?;
            Ok(spec.next_after(&zone, after_ms))
        }
        ScheduleTiming::RRule { rrule } => {
            let spec = RRuleSpec::parse(rrule)?;
            Ok(spec.next_after(after_ms))
        }
    }
}

/// Canonical RFC 3339 UTC representation used in views and receipts.
#[must_use]
pub fn format_instant(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .map_or_else(|_| ms.to_string(), |timestamp| timestamp.to_string())
}

fn add_seconds(ms: i64, seconds: u64) -> Result<i64, ScheduleError> {
    let delta = i64::try_from(seconds)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1000))
        .ok_or_else(|| invalid("the delay is too large"))?;
    ms.checked_add(delta)
        .ok_or_else(|| invalid("the resulting instant is out of range"))
}

fn parse_zone(name: &str) -> Result<TimeZone, ScheduleError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("time_zone must be a UTC or IANA zone"));
    }
    TimeZone::get(name).map_err(|_| invalid(format!("unknown time zone '{name}'")))
}

fn normalized_zone_name(name: &str) -> String {
    let name = name.trim();
    if name.eq_ignore_ascii_case("utc") || name.eq_ignore_ascii_case("z") {
        "UTC".to_string()
    } else {
        name.to_string()
    }
}

fn parse_time(value: &str) -> Result<(i8, i8, i8), ScheduleError> {
    let parts = value.trim().split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return Err(invalid("time must be HH:MM or HH:MM:SS"));
    }
    let hour = parts[0]
        .parse::<i8>()
        .map_err(|_| invalid("hour must be 0..=23"))?;
    let minute = parts[1]
        .parse::<i8>()
        .map_err(|_| invalid("minute must be 0..=59"))?;
    let second = if parts.len() == 3 {
        parts[2]
            .split('.')
            .next()
            .unwrap_or("0")
            .parse::<i8>()
            .map_err(|_| invalid("second must be 0..=59"))?
    } else {
        0
    };
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return Err(invalid("time must be a valid local wall time"));
    }
    Ok((hour, minute, second))
}

fn format_time(hour: i8, minute: i8, second: i8) -> String {
    format!("{hour:02}:{minute:02}:{second:02}")
}

fn normalize_weekdays(weekdays: &[u8]) -> Result<Vec<u8>, ScheduleError> {
    if weekdays.is_empty() {
        return Err(invalid("weekly tasks need at least one weekday"));
    }
    let mut days = weekdays.to_vec();
    if days.iter().any(|day| !(1..=7).contains(day)) {
        return Err(invalid(
            "weekdays must be ISO numbers Monday 1 through Sunday 7",
        ));
    }
    days.sort_unstable();
    days.dedup();
    Ok(days)
}

fn next_daily(
    zone: &TimeZone,
    hour: i8,
    minute: i8,
    second: i8,
    after_ms: i64,
) -> Result<i64, ScheduleError> {
    let after = Timestamp::from_millisecond(after_ms)
        .map_err(|_| invalid("the reference instant is out of range"))?;
    let today = after.to_zoned(zone.clone()).date();
    for offset in 0..2 {
        let date = today
            .checked_add(Span::new().days(offset))
            .map_err(|_| invalid("the daily occurrence is out of range"))?;
        let candidate = date
            .at(hour, minute, second, 0)
            .to_zoned(zone.clone())
            .map_err(|_| invalid("the daily occurrence is not a valid zoned time"))?
            .timestamp()
            .as_millisecond();
        if candidate > after_ms {
            return Ok(candidate);
        }
    }
    Err(invalid("no daily occurrence found"))
}

fn next_weekly(
    zone: &TimeZone,
    hour: i8,
    minute: i8,
    second: i8,
    weekdays: &[u8],
    after_ms: i64,
) -> Result<i64, ScheduleError> {
    let after = Timestamp::from_millisecond(after_ms)
        .map_err(|_| invalid("the reference instant is out of range"))?;
    let today = after.to_zoned(zone.clone()).date();
    for offset in 0..8 {
        let date = today
            .checked_add(Span::new().days(offset))
            .map_err(|_| invalid("the weekly occurrence is out of range"))?;
        if !weekdays.contains(&(date.weekday().to_monday_one_offset() as u8)) {
            continue;
        }
        let candidate = date
            .at(hour, minute, second, 0)
            .to_zoned(zone.clone())
            .map_err(|_| invalid("the weekly occurrence is not a valid zoned time"))?
            .timestamp()
            .as_millisecond();
        if candidate > after_ms {
            return Ok(candidate);
        }
    }
    Err(invalid("no weekly occurrence found"))
}

fn invalid(message: impl Into<String>) -> ScheduleError {
    ScheduleError::new(ErrorCode::ScheduleInvalid, message)
}

fn too_frequent(seconds: u64) -> ScheduleError {
    ScheduleError::new(
        ErrorCode::ScheduleTooFrequent,
        format!(
            "recurring schedules need an interval of at least {MIN_SCHEDULE_INTERVAL_SECONDS} seconds; got {seconds}"
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const NOW: i64 = 1_790_000_000_000;

    fn zone() -> TimeZone {
        TimeZone::get("Asia/Shanghai").unwrap()
    }

    #[test]
    fn after_and_every_are_relative_to_acceptance() {
        let (_, next) =
            first_occurrence(&ScheduleTiming::After { after_seconds: 90 }, NOW).unwrap();
        assert_eq!(next, NOW + 90_000);
        let error =
            first_occurrence(&ScheduleTiming::Every { every_seconds: 30 }, NOW).unwrap_err();
        assert_eq!(error.code, ErrorCode::ScheduleTooFrequent);
    }

    #[test]
    fn at_requires_a_future_offset_instant() {
        let (timing, next) = first_occurrence(
            &ScheduleTiming::At {
                at: "2027-01-01T09:00:00+08:00".to_string(),
            },
            NOW,
        )
        .unwrap();
        assert_eq!(next, 1_798_765_200_000);
        assert!(matches!(timing, ScheduleTiming::At { .. }));
        assert!(first_occurrence(
            &ScheduleTiming::At {
                at: "2020-01-01T00:00:00Z".to_string()
            },
            NOW
        )
        .is_err());
    }

    #[test]
    fn daily_uses_the_next_local_wall_time() {
        let (timing, next) = first_occurrence(
            &ScheduleTiming::Daily {
                time: "09:00".to_string(),
                time_zone: "Asia/Shanghai".to_string(),
            },
            date_to_ms(date(2026, 12, 1), 10, 0),
        )
        .unwrap();
        assert_eq!(next, date_to_ms(date(2026, 12, 2), 9, 0));
        assert_eq!(
            timing,
            ScheduleTiming::Daily {
                time: "09:00:00".to_string(),
                time_zone: "Asia/Shanghai".to_string()
            }
        );
    }

    #[test]
    fn weekly_picks_the_earliest_selected_weekday() {
        // 2026-12-01 is a Tuesday; Monday of the same week has passed.
        let now = date_to_ms(date(2026, 12, 1), 10, 0);
        let (_, next) = first_occurrence(
            &ScheduleTiming::Weekly {
                time: "09:00".to_string(),
                time_zone: "Asia/Shanghai".to_string(),
                weekdays: vec![3, 1],
            },
            now,
        )
        .unwrap();
        assert_eq!(next, date_to_ms(date(2026, 12, 2), 9, 0));
    }

    #[test]
    fn cron_and_rrule_have_future_occurrences() {
        let (_, cron) = first_occurrence(
            &ScheduleTiming::Cron {
                expression: "*/15 9-17 * * 1-5".to_string(),
                time_zone: "Asia/Shanghai".to_string(),
            },
            date_to_ms(date(2026, 12, 1), 9, 7),
        )
        .unwrap();
        assert_eq!(cron, date_to_ms(date(2026, 12, 1), 9, 15));
        let (_, rrule) = first_occurrence(
            &ScheduleTiming::RRule {
                rrule: "DTSTART:20261201T090000Z\nRRULE:FREQ=DAILY".to_string(),
            },
            date_to_ms(date(2026, 12, 1), 10, 0),
        )
        .unwrap();
        assert_eq!(rrule, date_to_ms(date(2026, 12, 1), 9, 0) + 8 * 3_600_000);
    }

    fn date_to_ms(date: jiff::civil::Date, hour: i8, minute: i8) -> i64 {
        date.at(hour, minute, 0, 0)
            .to_zoned(zone())
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    #[test]
    fn timestamps_are_canonical_utc() {
        assert_eq!(format_instant(0), "1970-01-01T00:00:00Z");
    }
}
