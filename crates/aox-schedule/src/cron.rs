use aox_types::{ErrorCode, ScheduleError};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::Timestamp;

const SEARCH_DAYS: usize = 366 * 5;

/// One parsed five-field Vixie cron expression.
#[derive(Clone, Debug)]
pub(crate) struct CronSpec {
    minutes: Vec<i8>,
    hours: Vec<i8>,
    days_of_month: Vec<i8>,
    months: Vec<i8>,
    days_of_week: Vec<i8>,
    dom_star: bool,
    dow_star: bool,
}

impl CronSpec {
    pub fn parse(expression: &str) -> Result<Self, ScheduleError> {
        let fields = expression.split_whitespace().collect::<Vec<_>>();
        if fields.len() != 5 {
            return Err(invalid(
                "cron expression must have exactly five fields: minute hour day-of-month month day-of-week",
            ));
        }
        let (minutes, _) = parse_field(fields[0], 0, 59, &[], "minute")?;
        let (hours, _) = parse_field(fields[1], 0, 23, &[], "hour")?;
        let (days_of_month, _) = parse_field(fields[2], 1, 31, &[], "day-of-month")?;
        let (months, _) = parse_field(
            fields[3],
            1,
            12,
            &[
                ("JAN", 1),
                ("FEB", 2),
                ("MAR", 3),
                ("APR", 4),
                ("MAY", 5),
                ("JUN", 6),
                ("JUL", 7),
                ("AUG", 8),
                ("SEP", 9),
                ("OCT", 10),
                ("NOV", 11),
                ("DEC", 12),
            ],
            "month",
        )?;
        let (mut days_of_week, _) = parse_field(
            fields[4],
            0,
            7,
            &[
                ("SUN", 0),
                ("MON", 1),
                ("TUE", 2),
                ("WED", 3),
                ("THU", 4),
                ("FRI", 5),
                ("SAT", 6),
            ],
            "day-of-week",
        )?;
        for day in &mut days_of_week {
            if *day == 7 {
                *day = 0;
            }
        }
        days_of_week.sort_unstable();
        days_of_week.dedup();
        Ok(Self {
            minutes,
            hours,
            days_of_month,
            months,
            days_of_week,
            dom_star: fields[2].starts_with('*'),
            dow_star: fields[4].starts_with('*'),
        })
    }

    /// First matching local minute strictly after `after_ms`, or `None` when
    /// the expression has no occurrence in the five-year search window.
    pub fn next_after(&self, zone: &TimeZone, after_ms: i64) -> Option<i64> {
        let after = Timestamp::from_millisecond(after_ms).ok()?;
        let mut date = after.to_zoned(zone.clone()).date();
        for _ in 0..SEARCH_DAYS {
            if self.months.contains(&date.month()) && self.day_matches(date) {
                if let Some(found) = self.times_on(date, zone, after_ms) {
                    return Some(found);
                }
            }
            date = date.tomorrow().ok()?;
        }
        None
    }

    fn day_matches(&self, date: Date) -> bool {
        let dom = self.days_of_month.contains(&date.day());
        let dow_number = date.weekday().to_sunday_zero_offset();
        let dow = self.days_of_week.contains(&dow_number);
        if !self.dom_star && !self.dow_star {
            dom || dow
        } else {
            dom && dow
        }
    }

    fn times_on(&self, date: Date, zone: &TimeZone, after_ms: i64) -> Option<i64> {
        for hour in &self.hours {
            for minute in &self.minutes {
                let Ok(zoned) = date.at(*hour, *minute, 0, 0).to_zoned(zone.clone()) else {
                    continue;
                };
                let at = zoned.timestamp().as_millisecond();
                if at > after_ms {
                    return Some(at);
                }
            }
        }
        None
    }
}

fn parse_field(
    field: &str,
    min: i8,
    max: i8,
    names: &[(&str, i8)],
    label: &str,
) -> Result<(Vec<i8>, bool), ScheduleError> {
    if field.is_empty() {
        return Err(invalid(format!("cron {label} field is empty")));
    }
    let star = field.starts_with('*');
    let mut values = Vec::new();
    for part in field.split(',') {
        if part.is_empty() {
            return Err(invalid(format!(
                "cron {label} field has an empty list item"
            )));
        }
        let (base, step) = match part.split_once('/') {
            Some((base, step)) => {
                let step = step
                    .parse::<i32>()
                    .map_err(|_| invalid(format!("cron {label} step is not a number")))?;
                if step <= 0 {
                    return Err(invalid(format!("cron {label} step must be positive")));
                }
                (base, step)
            }
            None => (part, 1),
        };
        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((left, right)) = base.split_once('-') {
            let start = parse_value(left, min, max, names, label)?;
            let end = parse_value(right, min, max, names, label)?;
            if start > end {
                return Err(invalid(format!("cron {label} range must be ascending")));
            }
            (start, end)
        } else {
            let value = parse_value(base, min, max, names, label)?;
            (value, value)
        };
        let mut value = i32::from(start);
        while value <= i32::from(end) {
            values.push(value as i8);
            value += step;
        }
    }
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(invalid(format!("cron {label} field selects no value")));
    }
    Ok((values, star))
}

fn parse_value(
    value: &str,
    min: i8,
    max: i8,
    names: &[(&str, i8)],
    label: &str,
) -> Result<i8, ScheduleError> {
    let upper = value.to_ascii_uppercase();
    let parsed = names
        .iter()
        .find(|(name, _)| *name == upper)
        .map(|(_, number)| *number)
        .or_else(|| upper.parse::<i8>().ok())
        .ok_or_else(|| invalid(format!("cron {label} value '{value}' is invalid")))?;
    if parsed < min || parsed > max {
        return Err(invalid(format!(
            "cron {label} value {parsed} is outside {min}..={max}"
        )));
    }
    Ok(parsed)
}

fn invalid(message: impl Into<String>) -> ScheduleError {
    ScheduleError::new(ErrorCode::ScheduleInvalid, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn zone() -> TimeZone {
        TimeZone::get("Asia/Shanghai").unwrap()
    }

    fn ms(date: Date, hour: i8, minute: i8) -> i64 {
        date.at(hour, minute, 0, 0)
            .to_zoned(zone())
            .unwrap()
            .timestamp()
            .as_millisecond()
    }

    #[test]
    fn parses_lists_ranges_steps_and_names() {
        let spec = CronSpec::parse("*/15 9-17 * JAN-MAR MON,WED,FRI").unwrap();
        assert_eq!(spec.minutes, vec![0, 15, 30, 45]);
        assert_eq!(spec.hours, (9..=17).collect::<Vec<_>>());
        assert_eq!(spec.months, vec![1, 2, 3]);
        assert_eq!(spec.days_of_week, vec![1, 3, 5]);
    }

    #[test]
    fn next_occurrence_skips_to_the_matching_minute() {
        let spec = CronSpec::parse("*/15 9-17 * * 1-5").unwrap();
        let after = ms(date(2026, 12, 1), 9, 7);
        let next = spec.next_after(&zone(), after).unwrap();
        assert_eq!(next, ms(date(2026, 12, 1), 9, 15));
    }

    #[test]
    fn day_of_month_and_weekday_are_ored_when_both_are_restricted() {
        let spec = CronSpec::parse("0 9 15 * MON").unwrap();
        // 2026-12-01 is a Tuesday; the next Monday matches the weekday arm.
        let after = ms(date(2026, 12, 1), 0, 0);
        let next = Timestamp::from_millisecond(spec.next_after(&zone(), after).unwrap())
            .unwrap()
            .to_zoned(zone())
            .date();
        assert_eq!(next, date(2026, 12, 7));
    }

    #[test]
    fn rejects_bad_arity_and_values() {
        assert!(CronSpec::parse("* * * *").is_err());
        assert!(CronSpec::parse("60 * * * *").is_err());
        assert!(CronSpec::parse("*/0 * * * *").is_err());
        assert!(CronSpec::parse("5-1 * * * *").is_err());
    }

    #[test]
    fn large_step_above_i8_max_does_not_overflow_or_loop() {
        let spec = CronSpec::parse("*/128 * * * *").unwrap();
        assert_eq!(spec.minutes, vec![0]);
    }
}
