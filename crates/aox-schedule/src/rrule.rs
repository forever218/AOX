use aox_types::{ErrorCode, ScheduleError};
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, Zoned};

/// Gregorian calendar repeats weekdays and leap days every 400 years.
const GREGORIAN_CYCLE_DAYS: usize = 146_097;
const GREGORIAN_CYCLE_WEEKS: usize = 20_871;
const GREGORIAN_CYCLE_MONTHS: usize = 4_800;
const MAX_CALENDAR_YEAR: i16 = 9999;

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
    by_day: Vec<(Option<i8>, Weekday)>,
    by_month_day: Vec<i8>,
    by_month: Vec<i8>,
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
        let mut by_month = Vec::new();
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
                        if day.len() < 2 {
                            return Err(invalid(format!(
                                "rrule BYDAY value '{day}' is not supported"
                            )));
                        }
                        let (ord_str, wd_str) = day.split_at(day.len() - 2);
                        let ordinal = if ord_str.is_empty() {
                            None
                        } else {
                            let parsed = ord_str.parse::<i8>().map_err(|_| {
                                invalid(format!("rrule BYDAY ordinal '{day}' is invalid"))
                            })?;
                            if parsed == 0 || !(-53..=53).contains(&parsed) {
                                return Err(invalid(format!(
                                    "rrule BYDAY ordinal '{day}' must be -53..=53 and non-zero"
                                )));
                            }
                            Some(parsed)
                        };
                        let weekday = parse_weekday(wd_str).ok_or_else(|| {
                            invalid(format!("rrule BYDAY value '{day}' is not supported"))
                        })?;
                        by_day.push((ordinal, weekday));
                    }
                    by_day.sort_by_key(|(ord, day)| (ord.unwrap_or(0), day.to_monday_one_offset()));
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
                "BYMONTH" => {
                    for month in value.split(',') {
                        let parsed = month
                            .trim()
                            .parse::<i8>()
                            .map_err(|_| invalid("rrule BYMONTH must be 1..=12"))?;
                        if !(1..=12).contains(&parsed) {
                            return Err(invalid("rrule BYMONTH must be 1..=12"));
                        }
                        by_month.push(parsed);
                    }
                    by_month.sort_unstable();
                    by_month.dedup();
                }
                other => {
                    return Err(invalid(format!("rrule part '{other}' is not supported")));
                }
            }
        }
        let frequency = frequency.ok_or_else(|| invalid("rrule requires FREQ"))?;
        if matches!(
            frequency,
            Frequency::Hourly | Frequency::Daily | Frequency::Weekly
        ) && by_day.iter().any(|(ord, _)| ord.is_some())
        {
            return Err(invalid(
                "rrule BYDAY ordinal is only supported with MONTHLY and YEARLY",
            ));
        }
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
                    .map(|(ord, day)| {
                        let code = weekday_code(*day);
                        match ord {
                            Some(n) => format!("{n}{code}"),
                            None => code.to_string(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        if !by_month.is_empty() {
            normalized.push_str(";BYMONTH=");
            normalized.push_str(
                &by_month
                    .iter()
                    .map(i8::to_string)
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
            by_month,
            normalized,
        })
    }

    #[must_use]
    pub fn normalized(&self) -> &str {
        &self.normalized
    }

    /// First occurrence strictly after `after_ms`, respecting COUNT and UNTIL.
    pub fn next_after(&self, after_ms: i64) -> Option<i64> {
        if self.until_ms.is_some_and(|until| after_ms >= until) {
            return None;
        }
        let start_ms = self.start.timestamp().as_millisecond();
        let interval = i64::from(self.interval);
        match self.frequency {
            Frequency::Hourly => self.next_hourly(start_ms, interval, after_ms),
            Frequency::Daily => self.next_daily(interval, after_ms),
            Frequency::Weekly => self.next_weekly(interval, after_ms),
            Frequency::Monthly => self.next_monthly(interval, after_ms),
            Frequency::Yearly => self.next_yearly(interval, after_ms),
        }
    }

    fn next_hourly(&self, start_ms: i64, interval: i64, after_ms: i64) -> Option<i64> {
        let step_ms = interval.checked_mul(3_600_000)?;
        if self.by_day.is_empty() && self.by_month_day.is_empty() {
            let k = if after_ms < start_ms {
                0
            } else {
                (after_ms - start_ms) / step_ms + 1
            };
            if self.count.is_some_and(|count| k >= i64::from(count)) {
                return None;
            }
            let candidate = start_ms.checked_add(k.checked_mul(step_ms)?)?;
            return self.accept_until(candidate).then_some(candidate);
        }

        let zone = self.start.time_zone();
        if self.count.is_none() {
            let mut k = if after_ms < start_ms {
                0
            } else {
                (after_ms - start_ms) / step_ms + 1
            };
            let mut skipped_days = 0usize;
            while skipped_days <= GREGORIAN_CYCLE_DAYS {
                let candidate = start_ms.checked_add(k.checked_mul(step_ms)?)?;
                if !self.accept_until(candidate) {
                    return None;
                }
                let zoned = Timestamp::from_millisecond(candidate)
                    .ok()?
                    .to_zoned(zone.clone());
                let date = zoned.date();
                if date.year() > MAX_CALENDAR_YEAR {
                    return None;
                }
                if self.accepts_day(date) {
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                    k += 1;
                } else {
                    skipped_days += 1;
                    let next_day = date.tomorrow().ok()?;
                    let next_day_ms = next_day
                        .at(0, 0, 0, 0)
                        .to_zoned(zone.clone())
                        .ok()?
                        .timestamp()
                        .as_millisecond();
                    if next_day_ms > candidate {
                        let jump = (next_day_ms - start_ms + step_ms - 1) / step_ms;
                        k = jump.max(k + 1);
                    } else {
                        k += 1;
                    }
                }
            }
            return None;
        }

        let count = self.count.unwrap_or(0);
        let mut produced = 0u32;
        let mut k = 0i64;
        let mut skipped_days = 0usize;
        while skipped_days <= GREGORIAN_CYCLE_DAYS || produced > 0 {
            let candidate = start_ms.checked_add(k.checked_mul(step_ms)?)?;
            if !self.accept_until(candidate) {
                return None;
            }
            let zoned = Timestamp::from_millisecond(candidate)
                .ok()?
                .to_zoned(zone.clone());
            let date = zoned.date();
            if date.year() > MAX_CALENDAR_YEAR {
                return None;
            }
            if self.accepts_day(date) {
                produced += 1;
                if candidate > after_ms {
                    return Some(candidate);
                }
                if produced >= count {
                    return None;
                }
                k += 1;
            } else {
                skipped_days += 1;
                let next_day = date.tomorrow().ok()?;
                let next_day_ms = next_day
                    .at(0, 0, 0, 0)
                    .to_zoned(zone.clone())
                    .ok()?
                    .timestamp()
                    .as_millisecond();
                if next_day_ms > candidate {
                    let jump = (next_day_ms - start_ms + step_ms - 1) / step_ms;
                    k = jump.max(k + 1);
                } else {
                    k += 1;
                }
            }
        }
        None
    }

    fn next_daily(&self, interval: i64, after_ms: i64) -> Option<i64> {
        let start_date = self.start.date();
        let zone = self.start.time_zone();
        let after_date = Timestamp::from_millisecond(after_ms)
            .ok()?
            .to_zoned(zone.clone())
            .date();
        let days_diff = days_between(start_date, after_date);

        if self.by_day.is_empty() && self.by_month_day.is_empty() {
            let mut k = if days_diff <= 0 {
                0
            } else {
                (days_diff / interval).saturating_sub(1)
            };
            loop {
                if self.count.is_some_and(|count| k >= i64::from(count)) {
                    return None;
                }
                let date = start_date
                    .checked_add(Span::new().days(k * interval))
                    .ok()?;
                if date.year() > MAX_CALENDAR_YEAR {
                    return None;
                }
                if let Some(candidate) = self.occurrence(date) {
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                }
                k += 1;
            }
        }

        if self.count.is_none() {
            let start_k = if days_diff <= 0 {
                0
            } else {
                (days_diff / interval).saturating_sub(1)
            };
            for offset in 0..=GREGORIAN_CYCLE_DAYS {
                let k = start_k + offset as i64;
                let date = start_date
                    .checked_add(Span::new().days(k * interval))
                    .ok()?;
                if date.year() > MAX_CALENDAR_YEAR {
                    return None;
                }
                if !self.accepts_day(date) {
                    continue;
                }
                if let Some(candidate) = self.occurrence(date) {
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                }
            }
            return None;
        }

        let count = self.count.unwrap_or(0);
        let mut produced = 0u32;
        let mut k = 0i64;
        loop {
            if produced == 0 && k as usize > GREGORIAN_CYCLE_DAYS {
                return None;
            }
            let date = start_date
                .checked_add(Span::new().days(k * interval))
                .ok()?;
            if date.year() > MAX_CALENDAR_YEAR {
                return None;
            }
            if self.accepts_day(date) {
                if let Some(candidate) = self.occurrence(date) {
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    produced += 1;
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                    if produced >= count {
                        return None;
                    }
                }
            }
            k += 1;
        }
    }

    fn next_weekly(&self, interval: i64, after_ms: i64) -> Option<i64> {
        let start_date = self.start.date();
        let zone = self.start.time_zone();
        let monday = start_date
            .checked_sub(Span::new().days((start_date.weekday().to_monday_one_offset() - 1) as i64))
            .ok()?;
        let days = if self.by_day.is_empty() {
            vec![start_date.weekday()]
        } else {
            let mut weekdays: Vec<Weekday> = self.by_day.iter().map(|(_, day)| *day).collect();
            weekdays.sort_by_key(|day| day.to_monday_one_offset());
            weekdays.dedup();
            weekdays
        };

        let after_date = Timestamp::from_millisecond(after_ms)
            .ok()?
            .to_zoned(zone.clone())
            .date();
        let after_monday = after_date
            .checked_sub(Span::new().days((after_date.weekday().to_monday_one_offset() - 1) as i64))
            .ok()?;
        let weeks_diff = days_between(monday, after_monday) / 7;

        if self.by_month_day.is_empty() {
            let start_week = if weeks_diff <= 0 {
                0
            } else {
                (weeks_diff / interval).saturating_sub(1)
            };
            let week0_count = days
                .iter()
                .filter(|d| d.to_monday_one_offset() >= start_date.weekday().to_monday_one_offset())
                .count() as i64;
            let per_week = days.len() as i64;
            let mut produced = if start_week == 0 {
                0
            } else {
                week0_count + (start_week - 1) * per_week
            };
            let mut week = start_week;
            loop {
                if self.count.is_some_and(|count| produced >= i64::from(count)) {
                    return None;
                }
                let offset = week * interval * 7;
                for weekday in &days {
                    let day_offset = (weekday.to_monday_one_offset() - 1) as i64;
                    let Ok(date) = monday.checked_add(Span::new().days(offset + day_offset)) else {
                        continue;
                    };
                    if date < start_date {
                        continue;
                    }
                    if date.year() > MAX_CALENDAR_YEAR {
                        return None;
                    }
                    let Some(candidate) = self.occurrence(date) else {
                        continue;
                    };
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    produced += 1;
                    if self.count.is_some_and(|count| produced > i64::from(count)) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                    if self.count.is_some_and(|count| produced >= i64::from(count)) {
                        return None;
                    }
                }
                week += 1;
            }
        }

        if self.count.is_none() {
            let start_week = if weeks_diff <= 0 {
                0
            } else {
                (weeks_diff / interval).saturating_sub(1)
            };
            for w in 0..=GREGORIAN_CYCLE_WEEKS {
                let week = start_week + w as i64;
                let offset = week * interval * 7;
                for weekday in &days {
                    let day_offset = (weekday.to_monday_one_offset() - 1) as i64;
                    let Ok(date) = monday.checked_add(Span::new().days(offset + day_offset)) else {
                        continue;
                    };
                    if date < start_date || !self.accepts_month_day(date) {
                        continue;
                    }
                    if date.year() > MAX_CALENDAR_YEAR {
                        return None;
                    }
                    let Some(candidate) = self.occurrence(date) else {
                        continue;
                    };
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                }
            }
            return None;
        }

        let count = self.count.unwrap_or(0);
        let mut produced = 0u32;
        let mut week = 0i64;
        loop {
            if produced == 0 && week as usize > GREGORIAN_CYCLE_WEEKS {
                return None;
            }
            let offset = week * interval * 7;
            for weekday in &days {
                let day_offset = (weekday.to_monday_one_offset() - 1) as i64;
                let Ok(date) = monday.checked_add(Span::new().days(offset + day_offset)) else {
                    continue;
                };
                if date < start_date || !self.accepts_month_day(date) {
                    continue;
                }
                if date.year() > MAX_CALENDAR_YEAR {
                    return None;
                }
                let Some(candidate) = self.occurrence(date) else {
                    continue;
                };
                if !self.accept_until(candidate) {
                    return None;
                }
                produced += 1;
                if candidate > after_ms {
                    return Some(candidate);
                }
                if produced >= count {
                    return None;
                }
            }
            week += 1;
        }
    }

    fn next_monthly(&self, interval: i64, after_ms: i64) -> Option<i64> {
        let start_date = self.start.date();
        let zone = self.start.time_zone();
        let after_date = Timestamp::from_millisecond(after_ms)
            .ok()?
            .to_zoned(zone.clone())
            .date();
        let months_diff = (i64::from(after_date.year()) - i64::from(start_date.year())) * 12
            + (i64::from(after_date.month()) - i64::from(start_date.month()));

        if self.by_day.is_empty() && self.by_month.is_empty() {
            let days = if self.by_month_day.is_empty() {
                vec![start_date.day()]
            } else {
                self.by_month_day.clone()
            };
            if days.iter().all(|&d| d <= 28) {
                let start_m = if months_diff <= 0 {
                    0
                } else {
                    (months_diff / interval).saturating_sub(1)
                };
                let month0_count = days.iter().filter(|&&d| d >= start_date.day()).count() as i64;
                let per_month = days.len() as i64;
                let mut produced = if start_m == 0 {
                    0
                } else {
                    month0_count + (start_m - 1) * per_month
                };
                let mut m = start_m;
                loop {
                    if self.count.is_some_and(|count| produced >= i64::from(count)) {
                        return None;
                    }
                    let (year, month) =
                        add_months(start_date.year(), start_date.month(), m * interval)?;
                    if year > MAX_CALENDAR_YEAR {
                        return None;
                    }
                    for &day in &days {
                        let Ok(date) = Date::new(year, month, day) else {
                            continue;
                        };
                        if date < start_date {
                            continue;
                        }
                        let Some(candidate) = self.occurrence(date) else {
                            continue;
                        };
                        if !self.accept_until(candidate) {
                            return None;
                        }
                        produced += 1;
                        if self.count.is_some_and(|count| produced > i64::from(count)) {
                            return None;
                        }
                        if candidate > after_ms {
                            return Some(candidate);
                        }
                        if self.count.is_some_and(|count| produced >= i64::from(count)) {
                            return None;
                        }
                    }
                    m += 1;
                }
            }
        }

        if self.count.is_none() {
            let start_m = if months_diff <= 0 {
                0
            } else {
                (months_diff / interval).saturating_sub(1)
            };
            for offset in 0..=GREGORIAN_CYCLE_MONTHS {
                let m = start_m + offset as i64;
                let (year, month) =
                    add_months(start_date.year(), start_date.month(), m * interval)?;
                if year > MAX_CALENDAR_YEAR {
                    return None;
                }
                if !self.by_month.is_empty() && !self.by_month.contains(&month) {
                    continue;
                }
                for date in self.monthly_dates(year, month, start_date.day()) {
                    if date < start_date {
                        continue;
                    }
                    let Some(candidate) = self.occurrence(date) else {
                        continue;
                    };
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                }
            }
            return None;
        }

        let count = self.count.unwrap_or(0);
        let mut produced = 0u32;
        let mut m = 0i64;
        loop {
            if produced == 0 && m as usize > GREGORIAN_CYCLE_MONTHS {
                return None;
            }
            let (year, month) = add_months(start_date.year(), start_date.month(), m * interval)?;
            if year > MAX_CALENDAR_YEAR {
                return None;
            }
            if !self.by_month.is_empty() && !self.by_month.contains(&month) {
                m += 1;
                continue;
            }
            for date in self.monthly_dates(year, month, start_date.day()) {
                if date < start_date {
                    continue;
                }
                let Some(candidate) = self.occurrence(date) else {
                    continue;
                };
                if !self.accept_until(candidate) {
                    return None;
                }
                produced += 1;
                if candidate > after_ms {
                    return Some(candidate);
                }
                if produced >= count {
                    return None;
                }
            }
            m += 1;
        }
    }

    fn next_yearly(&self, interval: i64, after_ms: i64) -> Option<i64> {
        let start_date = self.start.date();
        let zone = self.start.time_zone();
        let after_date = Timestamp::from_millisecond(after_ms)
            .ok()?
            .to_zoned(zone.clone())
            .date();
        let years_diff = i64::from(after_date.year()) - i64::from(start_date.year());

        if self.by_day.is_empty() && self.by_month.is_empty() {
            let days = if self.by_month_day.is_empty() {
                vec![start_date.day()]
            } else {
                self.by_month_day.clone()
            };
            if days.iter().all(|&d| d <= 28) {
                let start_y = if years_diff <= 0 {
                    0
                } else {
                    (years_diff / interval).saturating_sub(1)
                };
                let year0_count = days.iter().filter(|&&d| d >= start_date.day()).count() as i64;
                let per_year = days.len() as i64;
                let mut produced = if start_y == 0 {
                    0
                } else {
                    year0_count + (start_y - 1) * per_year
                };
                let mut y = start_y;
                loop {
                    if self.count.is_some_and(|count| produced >= i64::from(count)) {
                        return None;
                    }
                    let year = i64::from(start_date.year()) + y * interval;
                    if year > i64::from(MAX_CALENDAR_YEAR) {
                        return None;
                    }
                    let year = year as i16;
                    for &day in &days {
                        let Ok(date) = Date::new(year, start_date.month(), day) else {
                            continue;
                        };
                        if date < start_date {
                            continue;
                        }
                        let Some(candidate) = self.occurrence(date) else {
                            continue;
                        };
                        if !self.accept_until(candidate) {
                            return None;
                        }
                        produced += 1;
                        if self.count.is_some_and(|count| produced > i64::from(count)) {
                            return None;
                        }
                        if candidate > after_ms {
                            return Some(candidate);
                        }
                        if self.count.is_some_and(|count| produced >= i64::from(count)) {
                            return None;
                        }
                    }
                    y += 1;
                }
            }
        }

        if self.count.is_none() {
            let start_y = if years_diff <= 0 {
                0
            } else {
                (years_diff / interval).saturating_sub(1)
            };
            let mut y = start_y;
            let mut empty_years = 0usize;
            loop {
                let year = i64::from(start_date.year()) + y * interval;
                if year > i64::from(MAX_CALENDAR_YEAR) || empty_years > 400 {
                    return None;
                }
                let year = year as i16;
                let dates = self.yearly_dates(year, start_date);
                if dates.is_empty() {
                    empty_years += 1;
                } else {
                    empty_years = 0;
                }
                for date in dates {
                    if date < start_date {
                        continue;
                    }
                    let Some(candidate) = self.occurrence(date) else {
                        continue;
                    };
                    if !self.accept_until(candidate) {
                        return None;
                    }
                    if candidate > after_ms {
                        return Some(candidate);
                    }
                }
                y += 1;
            }
        }

        let count = self.count.unwrap_or(0);
        let mut produced = 0u32;
        let mut y = 0i64;
        let mut empty_years = 0usize;
        loop {
            let year = i64::from(start_date.year()) + y * interval;
            if year > i64::from(MAX_CALENDAR_YEAR) || (produced == 0 && empty_years > 400) {
                return None;
            }
            let year = year as i16;
            let dates = self.yearly_dates(year, start_date);
            if dates.is_empty() {
                empty_years += 1;
            } else {
                empty_years = 0;
            }
            for date in dates {
                if date < start_date {
                    continue;
                }
                let Some(candidate) = self.occurrence(date) else {
                    continue;
                };
                if !self.accept_until(candidate) {
                    return None;
                }
                produced += 1;
                if candidate > after_ms {
                    return Some(candidate);
                }
                if produced >= count {
                    return None;
                }
            }
            y += 1;
        }
    }

    fn monthly_dates(&self, year: i16, month: i8, default_day: i8) -> Vec<Date> {
        if self.by_month_day.is_empty() && !self.by_day.is_empty() {
            return expand_by_day_in_range(month_dates(year, month), &self.by_day);
        }
        let days = if self.by_month_day.is_empty() {
            vec![default_day]
        } else {
            self.by_month_day.clone()
        };
        let allowed_by_day = (!self.by_day.is_empty())
            .then(|| expand_by_day_in_range(month_dates(year, month), &self.by_day));
        days.into_iter()
            .filter_map(|day| Date::new(year, month, day).ok())
            .filter(|date| {
                allowed_by_day
                    .as_ref()
                    .is_none_or(|allowed| allowed.contains(date))
            })
            .collect()
    }

    fn yearly_dates(&self, year: i16, start_date: Date) -> Vec<Date> {
        if !self.by_month.is_empty() {
            let mut dates = Vec::new();
            for &month in &self.by_month {
                dates.extend(self.monthly_dates(year, month, start_date.day()));
            }
            dates.sort_unstable();
            dates.dedup();
            return dates;
        }
        if self.by_month_day.is_empty() && !self.by_day.is_empty() {
            let year_dates: Vec<Date> = (1..=12).flat_map(|m| month_dates(year, m)).collect();
            return expand_by_day_in_range(year_dates, &self.by_day);
        }
        self.monthly_dates(year, start_date.month(), start_date.day())
    }

    fn accepts_day(&self, date: Date) -> bool {
        self.accepts_by_day(date) && self.accepts_month_day(date) && self.accepts_month(date)
    }

    fn accepts_by_day(&self, date: Date) -> bool {
        self.by_day.is_empty()
            || self
                .by_day
                .iter()
                .any(|(_, weekday)| *weekday == date.weekday())
    }

    fn accepts_month_day(&self, date: Date) -> bool {
        self.by_month_day.is_empty() || self.by_month_day.contains(&date.day())
    }

    fn accepts_month(&self, date: Date) -> bool {
        self.by_month.is_empty() || self.by_month.contains(&date.month())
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

fn parse_weekday(value: &str) -> Option<Weekday> {
    match value {
        "MO" => Some(Weekday::Monday),
        "TU" => Some(Weekday::Tuesday),
        "WE" => Some(Weekday::Wednesday),
        "TH" => Some(Weekday::Thursday),
        "FR" => Some(Weekday::Friday),
        "SA" => Some(Weekday::Saturday),
        "SU" => Some(Weekday::Sunday),
        _ => None,
    }
}

fn weekday_code(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "MO",
        Weekday::Tuesday => "TU",
        Weekday::Wednesday => "WE",
        Weekday::Thursday => "TH",
        Weekday::Friday => "FR",
        Weekday::Saturday => "SA",
        Weekday::Sunday => "SU",
    }
}

fn month_dates(year: i16, month: i8) -> Vec<Date> {
    (1..=31)
        .filter_map(|day| Date::new(year, month, day).ok())
        .collect()
}

fn expand_by_day_in_range(dates: Vec<Date>, rules: &[(Option<i8>, Weekday)]) -> Vec<Date> {
    let mut matched = Vec::new();
    for &(ord, weekday) in rules {
        let matching: Vec<Date> = dates
            .iter()
            .copied()
            .filter(|date| date.weekday() == weekday)
            .collect();
        match ord {
            None => matched.extend(matching),
            Some(pos) if pos > 0 => {
                if let Some(&date) = matching.get((pos - 1) as usize) {
                    matched.push(date);
                }
            }
            Some(neg) => {
                let offset = (-neg) as usize;
                if let Some(index) = matching.len().checked_sub(offset) {
                    matched.push(matching[index]);
                }
            }
        }
    }
    matched.sort_unstable();
    matched.dedup();
    matched
}

fn days_between(start: Date, end: Date) -> i64 {
    start
        .until(end)
        .map_or(0, |span| i64::from(span.get_days()))
}

fn add_months(start_year: i16, start_month: i8, delta_months: i64) -> Option<(i16, i8)> {
    let total = i64::from(start_year) * 12 + i64::from(start_month - 1) + delta_months;
    let year = total.div_euclid(12);
    let month = total.rem_euclid(12) + 1;
    let year = i16::try_from(year).ok()?;
    let month = i8::try_from(month).ok()?;
    Some((year, month))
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

    #[test]
    fn jumps_directly_past_twenty_thousand_periods() {
        let start = "2020-01-01T00:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        // 10 years later (> 87,600 hourly periods, well past the old 20,000 cap).
        let ten_years_later = "2030-01-01T00:30:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        let expected_hourly = "2030-01-01T01:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(
            next(
                "DTSTART:20200101T000000Z\nRRULE:FREQ=HOURLY",
                ten_years_later
            ),
            Some(expected_hourly)
        );

        // 100 years later for daily, weekly, monthly, yearly.
        let century_later = "2120-06-15T08:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(
            next("DTSTART:20200101T090000Z\nRRULE:FREQ=DAILY", century_later),
            Some(
                "2120-06-15T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        assert_eq!(
            next(
                "DTSTART:20200101T090000Z\nRRULE:FREQ=MONTHLY;BYMONTHDAY=20",
                century_later
            ),
            Some(
                "2120-06-20T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        assert_eq!(
            next("DTSTART:20200101T090000Z\nRRULE:FREQ=YEARLY", century_later),
            Some(
                "2121-01-01T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );

        // COUNT past 20,000 works without artificial cap.
        let after_30k_hours = start + 30_000 * 3_600_000;
        assert_eq!(
            next(
                "DTSTART:20200101T000000Z\nRRULE:FREQ=HOURLY;COUNT=30005",
                after_30k_hours
            ),
            Some(after_30k_hours + 3_600_000)
        );
        assert_eq!(
            next(
                "DTSTART:20200101T000000Z\nRRULE:FREQ=HOURLY;COUNT=30000",
                after_30k_hours
            ),
            None
        );
    }

    #[test]
    fn monthly_and_yearly_byday_expand_correctly() {
        // Last Friday of December 2026 is 2026-12-25.
        let before = "2026-12-01T08:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(
            next(
                "DTSTART:20261201T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=-1FR",
                before
            ),
            Some(
                "2026-12-25T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        // Second Monday of December 2026 is 2026-12-14.
        assert_eq!(
            next(
                "DTSTART:20261201T090000Z\nRRULE:FREQ=MONTHLY;BYDAY=2MO",
                before
            ),
            Some(
                "2026-12-14T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        // 4th Thursday of November 2027 (2027-11-25) when querying after Thanksgiving 2026.
        let dec_2026 = "2026-12-01T09:00:00Z"
            .parse::<Timestamp>()
            .unwrap()
            .as_millisecond();
        assert_eq!(
            next(
                "DTSTART:20260101T090000Z\nRRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
                dec_2026
            ),
            Some(
                "2027-11-25T09:00:00Z"
                    .parse::<Timestamp>()
                    .unwrap()
                    .as_millisecond()
            )
        );
        assert!(RRuleSpec::parse("DTSTART:20261201T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=1MO").is_err());
    }
}
