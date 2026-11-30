use aox_types::{ErrorCode, ScheduleError};
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned};

const MAX_PERIODS: usize = 20_000;
const MAX_DAYS: usize = 20_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Frequency {
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// One normalized, bounded RFC 5545 recurrence.
#[derive(Clone, Debug)]
pub(crate) struct RRuleSpec {
    start: Zoned,
    frequency: Frequency,
    interval: i32,
    count: Option<u32>,
    until_ms: Option<i64>,
    by_day: Vec<Weekday>,
    by_month_day: Vec<i8>,
    normalized: String,
}

impl RRuleSpec {
    pub fn parse(value: &str) -> Result<Self, ScheduleError> {
        let mut start: Option<(Zoned, String)> = None;
        let mut rule: Option<&str> = None;
        for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if let Some(rest) = line.strip_prefix("RRULE:") {
                if rule.replace(rest).is_some() {
                    return Err(invalid("rrule must contain exactly one RRULE line"));
                }
            } else if let Some(rest) = line.strip_prefix("DTSTART") {
                if start.is_some() {
                    return Err(invalid("rrule must contain exactly one DTSTART line"));
                }
                start = Some(parse_dtstart(rest)?);
            } else {
                return Err(invalid(format!(
                    "unsupported rrule line: '{}'",
                    line.chars().take(40).collect::<String>()
                )));
            }
        }
        let (start, start_text) = start.ok_or_else(|| invalid("rrule requires a DTSTART line"))?;
        let rule = rule.ok_or_else(|| invalid("rrule requires an RRULE line"))?;
        let mut frequency = None;
        let mut interval = 1i32;
        let mut count = None;
        let mut until = None;
        let mut by_day = Vec::new();
        let mut by_month_day = Vec::new();
        for part in rule.split(';').filter(|part| !part.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| invalid(format!("rrule part '{part}' is not key=value")))?;
            let key = key.to_ascii_uppercase();
            let value = value.trim();
            match key.as_str() {
                "FREQ" => {
                    frequency = Some(match value.to_ascii_uppercase().as_str() {
                        "HOURLY" => Frequency::Hourly,
                        "DAILY" => Frequency::Daily,
                        "WEEKLY" => Frequency::Weekly,
                        "MONTHLY" => Frequency::Monthly,
                        "YEARLY" => Frequency::Yearly,
                        other => {
                            return Err(invalid(format!(
                                "rrule FREQ={other} is not supported; use HOURLY, DAILY, WEEKLY, MONTHLY, or YEARLY"
                            )));
                        }
                    });
                }
                "INTERVAL" => {
                    let parsed = value
                        .parse::<i32>()
                        .map_err(|_| invalid("rrule INTERVAL must be a positive integer"))?;
                    if parsed <= 0 {
                        return Err(invalid("rrule INTERVAL must be positive"));
                    }
                    interval = parsed;
                }
                "COUNT" => {
                    let parsed = value
                        .parse::<u32>()
                        .map_err(|_| invalid("rrule COUNT must be a positive integer"))?;
                    if parsed == 0 {
                        return Err(invalid("rrule COUNT must be positive"));
                    }
                    count = Some(parsed);
                }
                "UNTIL" => {
                    until = Some(parse_until(value, &start)?);
                }
                "BYDAY" => {
                    for day in value.split(',') {
                        let day = day.trim().to_ascii_uppercase();
                        let weekday = match day.as_str() {
                            "MO" => Weekday::Monday,
                            "TU" => Weekday::Tuesday,
                            "WE" => Weekday::Wednesday,
                            "TH" => Weekday::Thursday,
                            "FR" => Weekday::Friday,
                            "SA" => Weekday::Saturday,
                            "SU" => Weekday::Sunday,
                            _ => {
                                return Err(invalid(format!(
                                    "rrule BYDAY value '{day}' is not supported"
                                )));
                            }
                        };
                        by_day.push(weekday);
                    }
                    by_day.sort_by_key(|day| day.to_monday_one_offset());
                    by_day.dedup();
                }
                "BYMONTHDAY" => {
                    for day in value.split(',') {
                        let parsed = day
                            .trim()
                            .parse::<i8>()
                            .map_err(|_| invalid("rrule BYMONTHDAY must be 1..=31"))?;
                        if !(1..=31).contains(&parsed) {
                            return Err(invalid("rrule BYMONTHDAY must be 1..=31"));
                        }
                        by_month_day.push(parsed);
                    }
                    by_month_day.sort_unstable();
                    by_month_day.dedup();
                }
                other => {
                    return Err(invalid(format!("rrule part '{other}' is not supported")));
                }
            }
        }
        let frequency = frequency.ok_or_else(|| invalid("rrule requires FREQ"))?;
        if count.is_some() && until.is_some() {
            return Err(invalid("rrule COUNT and UNTIL cannot be combined"));
        }
        let mut normalized = format!("{start_text}\nRRULE:FREQ=");
        normalized.push_str(match frequency {
            Frequency::Hourly => "HOURLY",
            Frequency::Daily => "DAILY",
            Frequency::Weekly => "WEEKLY",
            Frequency::Monthly => "MONTHLY",
            Frequency::Yearly => "YEARLY",
        });
        if interval != 1 {
            normalized.push_str(&format!(";INTERVAL={interval}"));
        }
        if let Some(count) = count {
            normalized.push_str(&format!(";COUNT={count}"));
        }
        if let Some(until) = until {
            normalized.push_str(&format!(";UNTIL={}", format_utc_compact(until)?));
        }
        if !by_day.is_empty() {
            normalized.push_str(";BYDAY=");
            normalized.push_str(
                &by_day
                    .iter()
                    .map(|day| match day {
                        Weekday::Monday => "MO",
                        Weekday::Tuesday => "TU",
                        Weekday::Wednesday => "WE",
                        Weekday::Thursday => "TH",
                        Weekday::Friday => "FR",
                        Weekday::Saturday => "SA",
                        Weekday::Sunday => "SU",
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if !by_month_day.is_empty() {
            normalized.push_str(";BYMONTHDAY=");
            normalized.push_str(
                &by_month_day
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        Ok(Self {
            start,
            frequency,
            interval,
            count,
            until_ms: until,
            by_day,
            by_month_day,
            normalized,
        })
    }

    #[must_use]
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// First occurrence strictly after `after_ms`, respecting COUNT and UNTIL.
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        let mut produced = 0u32;
        let mut result = None;
        match self.frequency {
            Frequency::Hourly | Frequency::Daily => {
                let start = self.start.clone();
                let step = match self.frequency {
                    Frequency::Hourly => Span::new().hours(self.interval),
                    _ => Span::new().days(self.interval),
                };
                let mut current = start;
                for _ in 0..MAX_DAYS {
                    let candidate = current.timestamp().as_millisecond();
                    if self.accepts_day(current.date()) && self.accept_until(candidate) {
                        produced += 1;
                        if candidate > after_ms {
                            result = Some(candidate);
                            break;
                        }
                        if self.count.is_some_and(|count| produced >= count) {
                            break;
                        }
                    }
                    current = current.checked_add(step).ok()?;
                }
            }
            Frequency::Weekly => {
                let start_date = self.start.date();
                let monday = start_date
                    .checked_sub(
                        Span::new().days((start_date.weekday().to_monday_one_offset() - 1) as i64),
                    )
                    .ok()?;
                let days = if self.by_day.is_empty() {
                    vec![start_date.weekday()]
                } else {
                    self.by_day.clone()
                };
                'weeks: for week in 0..MAX_PERIODS {
                    let offset = (week as i64) * (self.interval as i64) * 7;
                    for weekday in &days {
                        let day_offset = (weekday.to_monday_one_offset() - 1) as i64;
                        let Some(date) = monday
                            .checked_add(Span::new().days(offset + day_offset))
                            .ok()
                        else {
                            continue;
                        };
                        if date < start_date || !self.accepts_month_day(date) {
                            continue;
                        }
                        let Some(candidate) = self.occurrence(date) else {
                            continue;
                        };
                        if !self.accept_until(candidate) {
                            break 'weeks;
                        }
                        produced += 1;
                        if candidate > after_ms {
                            result = Some(candidate);
                            break 'weeks;
                        }
                        if self.count.is_some_and(|count| produced >= count) {
                            break 'weeks;
                        }
                    }
                }
            }
            Frequency::Monthly | Frequency::Yearly => {
                let start_date = self.start.date();
                let mut cursor = start_date.first_of_month();
                'months: for month in 0..MAX_PERIODS {
                    if month > 0 {
                        let step = if self.frequency == Frequency::Yearly {
                            Span::new().years(self.interval)
                        } else {
                            Span::new().months(self.interval)
                        };
                        let Some(next) = cursor.checked_add(step).ok() else {
                            break;
                        };
                        cursor = next.first_of_month();
                    }
                    let days = if self.by_month_day.is_empty() {
                        vec![start_date.day()]
                    } else {
                        self.by_month_day.clone()
                    };
                    for day in days {
                        let Ok(date) = Date::new(cursor.year(), cursor.month(), day) else {
                            continue;
                        };
                        if date < start_date || !self.accepts_by_day(date) {
                            continue;
                        }
                        let Some(candidate) = self.occurrence(date) else {
                            continue;
                        };
                        if !self.accept_until(candidate) {
                            break 'months;
                        }
                        produced += 1;
                        if candidate > after_ms {
                            result = Some(candidate);
                            break 'months;
                        }
                        if self.count.is_some_and(|count| produced >= count) {
                            break 'months;
                        }
                    }
                }
            }
        }
        result
    }

    fn accepts_day(&self, date: Date) -> bool {
        self.accepts_by_day(date) && self.accepts_month_day(date)
    }

    fn accepts_by_day(&self, date: Date) -> bool {
        self.by_day.is_empty() || self.by_day.contains(&date.weekday())
    }

    fn accepts_month_day(&self, date: Date) -> bool {
        self.by_month_day.is_empty() || self.by_month_day.contains(&date.day())
    }

    fn accept_until(&self, candidate: i64) -> bool {
        self.until_ms.is_none_or(|until| candidate <= until)
    }

    fn occurrence(&self, date: Date) -> Option<i64> {
        let time = self.start.datetime();
        let civil = date.at(
            time.hour(),
            time.minute(),
            time.second(),
            time.subsec_nanosecond(),
        );
        civil
            .to_zoned(self.start.time_zone().clone())
            .ok()
            .map(|zoned| zoned.timestamp().as_millisecond())
    }
}

fn parse_dtstart(rest: &str) -> Result<(Zoned, String), ScheduleError> {
    let (params, value) = rest
        .split_once(':')
        .ok_or_else(|| invalid("DTSTART must be followed by ':' and a value"))?;
    let mut zone_name = None;
    for param in params.split(';').filter(|param| !param.is_empty()) {
        let (key, value) = param
            .split_once('=')
            .ok_or_else(|| invalid("DTSTART parameters must be key=value"))?;
        if key.eq_ignore_ascii_case("TZID") {
            zone_name = Some(value.trim().to_string());
        } else if !key.eq_ignore_ascii_case("VALUE") {
            return Err(invalid(format!("unsupported DTSTART parameter '{key}'")));
        }
    }
    let value = value.trim();
    let utc = value.ends_with('Z');
    let core = value.trim_end_matches('Z');
    if core.len() != 15 || &core[8..9] != "T" {
        return Err(invalid(
            "DTSTART value must be YYYYMMDDTHHMMSS, optionally followed by Z",
        ));
    }
    let date = Date::new(
        core[0..4].parse().map_err(|_| invalid("DTSTART year"))?,
        core[4..6].parse().map_err(|_| invalid("DTSTART month"))?,
        core[6..8].parse().map_err(|_| invalid("DTSTART day"))?,
    )
    .map_err(|_| invalid("DTSTART date is invalid"))?;
    let time = date.at(
        core[9..11].parse().map_err(|_| invalid("DTSTART hour"))?,
        core[11..13]
            .parse()
            .map_err(|_| invalid("DTSTART minute"))?,
        core[13..15]
            .parse()
            .map_err(|_| invalid("DTSTART second"))?,
        0,
    );
    let zone = if utc {
        if zone_name.is_some() {
            return Err(invalid("DTSTART must not combine TZID with a trailing Z"));
        }
        TimeZone::UTC
    } else {
        let name = zone_name
            .as_deref()
            .ok_or_else(|| invalid("DTSTART requires TZID or a trailing Z"))?;
        TimeZone::get(name).map_err(|_| invalid(format!("unknown time zone '{name}'")))?
    };
    let zoned = time
        .to_zoned(zone)
        .map_err(|_| invalid("DTSTART is not a valid zoned instant"))?;
    let start_text = if utc {
        format!("DTSTART:{core}Z")
    } else {
        format!(
            "DTSTART;TZID={}:{core}",
            zone_name.unwrap_or_else(|| "UTC".to_string())
        )
    };
    Ok((zoned, start_text))
}

fn parse_until(value: &str, start: &Zoned) -> Result<i64, ScheduleError> {
    let value = value.trim();
    if value.ends_with('Z') && value.len() == 16 && &value[8..9] == "T" {
        let date = Date::new(
            value[0..4].parse().map_err(|_| invalid("UNTIL year"))?,
            value[4..6].parse().map_err(|_| invalid("UNTIL month"))?,
            value[6..8].parse().map_err(|_| invalid("UNTIL day"))?,
        )
        .map_err(|_| invalid("UNTIL date is invalid"))?;
        let time = date.at(
            value[9..11].parse().map_err(|_| invalid("UNTIL hour"))?,
            value[11..13].parse().map_err(|_| invalid("UNTIL minute"))?,
            value[13..15].parse().map_err(|_| invalid("UNTIL second"))?,
            0,
        );
        return time
            .to_zoned(TimeZone::UTC)
            .map(|zoned| zoned.timestamp().as_millisecond())
            .map_err(|_| invalid("UNTIL is not a valid instant"));
    }
    if value.len() == 8 {
        let date = Date::new(
            value[0..4].parse().map_err(|_| invalid("UNTIL year"))?,
            value[4..6].parse().map_err(|_| invalid("UNTIL month"))?,
            value[6..8].parse().map_err(|_| invalid("UNTIL day"))?,
        )
        .map_err(|_| invalid("UNTIL date is invalid"))?;
        return date
            .at(23, 59, 59, 0)
            .to_zoned(start.time_zone().clone())
            .map(|zoned| zoned.timestamp().as_millisecond())
            .map_err(|_| invalid("UNTIL is not a valid date"));
    }
    Err(invalid("UNTIL must be YYYYMMDD or YYYYMMDDTHHMMSSZ"))
}

fn format_utc_compact(ms: i64) -> Result<String, ScheduleError> {
    let zoned = Timestamp::from_millisecond(ms)
        .map_err(|_| invalid("UNTIL is out of range"))?
        .to_zoned(TimeZone::UTC);
    let civil = zoned.datetime();
    Ok(format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        civil.year(),
        civil.month(),
        civil.day(),
        civil.hour(),
        civil.minute(),
        civil.second()
    ))
}

fn invalid(message: impl Into<String>) -> ScheduleError {
    ScheduleError::new(ErrorCode::ScheduleInvalid, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(rule: &str, after: i64) -> Option<i64> {
        RRuleSpec::parse(rule).unwrap().next_after(after)
    }

    #[test]
    fn daily_interval_and_count() {
        let start = "2026-12-01T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let rule = "DTSTART:20261201T090000Z\nRRULE:FREQ=DAILY;INTERVAL=2;COUNT=2";
        assert_eq!(next(rule, start), Some(start + 2 * 86_400_000));
        assert_eq!(next(rule, start + 2 * 86_400_000), None);
    }

    #[test]
    fn weekly_byday_produces_the_selected_days() {
        let start = "2026-12-01T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        // 2026-12-01 is a Tuesday.
        let rule = "DTSTART:20261201T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE";
        assert_eq!(next(rule, start), Some(start + 86_400_000)); // Wednesday
        assert_eq!(next(rule, start + 86_400_000), Some(start + 6 * 86_400_000));
        // Monday
    }

    #[test]
    fn until_is_inclusive() {
        let start = "2026-12-01T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let rule = "DTSTART:20261201T090000Z\nRRULE:FREQ=DAILY;UNTIL=20261202T090000Z";
        assert_eq!(next(rule, start), Some(start + 86_400_000));
        assert_eq!(next(rule, start + 86_400_000), None);
    }

    #[test]
    fn rejects_unsupported_frequencies_and_parameters() {
        assert!(RRuleSpec::parse("DTSTART:20261201T090000Z\nRRULE:FREQ=MINUTELY").is_err());
        assert!(RRuleSpec::parse("DTSTART:20261201T090000Z\nRRULE:FREQ=DAILY;BYSETPOS=1").is_err());
        assert!(RRuleSpec::parse("RRULE:FREQ=DAILY").is_err());
    }
}
