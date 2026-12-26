use crate::models::{CalendarReminder, CalendarSchedule, DateFormat, TimeFormat};
use gtk4::glib;

/// Lightweight Gregorian civil date (`YYYY-MM-DD`), independent of GTK/display servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CivilDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl CivilDate {
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let mut parts = trimmed.split('-');
        let y: i32 = parts.next()?.parse().ok()?;
        let m: u8 = parts.next()?.parse().ok()?;
        let d: u8 = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Self::new(y, m, d)
    }

    pub fn format_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Howard Hinnant's civil-to-days conversion (days since 1970-01-01).
    pub fn to_epoch_days(self) -> i64 {
        let y = self.year as i64 - i64::from(self.month <= 2);
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let m = self.month as i64;
        let d = self.day as i64;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// Howard Hinnant's days-to-civil conversion.
    pub fn from_epoch_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (y + i64::from(m <= 2)) as i32;
        Self {
            year,
            month: m as u8,
            day: d as u8,
        }
    }

    pub fn add_days(self, delta: i64) -> Self {
        Self::from_epoch_days(self.to_epoch_days() + delta)
    }

    /// Returns weekday index where Monday = 0 ..= Sunday = 6 (ISO 8601).
    pub fn weekday_mon0(self) -> u8 {
        (self.to_epoch_days() + 3).rem_euclid(7) as u8
    }

    pub fn weekday_name(self) -> &'static str {
        match self.weekday_mon0() {
            0 => "Monday",
            1 => "Tuesday",
            2 => "Wednesday",
            3 => "Thursday",
            4 => "Friday",
            5 => "Saturday",
            _ => "Sunday",
        }
    }

    pub fn month_name(self) -> &'static str {
        match self.month {
            1 => "January",
            2 => "February",
            3 => "March",
            4 => "April",
            5 => "May",
            6 => "June",
            7 => "July",
            8 => "August",
            9 => "September",
            10 => "October",
            11 => "November",
            _ => "December",
        }
    }

    pub fn format_long(self) -> String {
        format!(
            "{}, {} {}",
            self.weekday_name(),
            self.day,
            self.month_name()
        )
    }

    pub fn format_with_pref(self, pref: DateFormat) -> String {
        match pref {
            DateFormat::Iso => self.format_iso(),
            DateFormat::Us => format!("{:02}/{:02}/{:04}", self.month, self.day, self.year),
            DateFormat::Long => self.format_long(),
        }
    }

    pub fn format_group_header(self, today: CivilDate) -> String {
        let diff = self.to_epoch_days() - today.to_epoch_days();
        match diff {
            0 => format!("TODAY – {}", self.format_long()),
            1 => format!("TOMORROW – {}", self.format_long()),
            -1 => format!("YESTERDAY – {}", self.format_long()),
            _ => format!(
                "{} – {} {}",
                self.weekday_name().to_ascii_uppercase(),
                self.day,
                self.month_name()
            ),
        }
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

pub fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

/// Lightweight 24-hour local time (`HH:MM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CivilTime {
    pub hour: u8,
    pub minute: u8,
}

impl CivilTime {
    pub fn new(hour: u8, minute: u8) -> Option<Self> {
        if hour > 23 || minute > 59 {
            return None;
        }
        Some(Self { hour, minute })
    }

    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let (h_str, m_str) = trimmed.split_once(':')?;
        let h: u8 = h_str.trim().parse().ok()?;
        let m: u8 = m_str.trim().parse().ok()?;
        Self::new(h, m)
    }

    pub fn format_24h(self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    pub fn format_12h(self) -> String {
        let (period, hour12) = match self.hour {
            0 => ("AM", 12),
            1..=11 => ("AM", self.hour),
            12 => ("PM", 12),
            _ => ("PM", self.hour - 12),
        };
        format!("{hour12}:{:02} {period}", self.minute)
    }

    pub fn total_minutes(self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }
}

/// Splits a stored `start_datetime` or `end_datetime` string into date and optional time.
/// Accepts `'YYYY-MM-DD'` (all-day) or `'YYYY-MM-DDTHH:MM'`.
pub fn split_datetime(raw: &str) -> Option<(CivilDate, Option<CivilTime>)> {
    let trimmed = raw.trim();
    if let Some((d_part, t_part)) = trimmed.split_once('T') {
        let date = CivilDate::parse(d_part)?;
        let time_short = t_part.get(..5).unwrap_or(t_part);
        let time = CivilTime::parse(time_short)?;
        Some((date, Some(time)))
    } else {
        let date = CivilDate::parse(trimmed)?;
        Some((date, None))
    }
}

pub fn format_datetime(date: CivilDate, time: Option<CivilTime>) -> String {
    match time {
        Some(t) => format!("{}T{}", date.format_iso(), t.format_24h()),
        None => date.format_iso(),
    }
}

/// Returns current local date, local time, and system IANA timezone name via GLib.
pub fn current_local_datetime() -> (CivilDate, CivilTime, String) {
    let tz_name = glib::TimeZone::local().identifier().to_string();
    let tz = if tz_name.is_empty() {
        "UTC".to_string()
    } else {
        tz_name
    };

    if let Ok(now) = glib::DateTime::now_local() {
        let date = CivilDate::new(now.year(), now.month() as u8, now.day_of_month() as u8)
            .unwrap_or(CivilDate {
                year: 2026,
                month: 1,
                day: 1,
            });
        let time = CivilTime::new(now.hour() as u8, now.minute() as u8)
            .unwrap_or(CivilTime { hour: 9, minute: 0 });
        (date, time, tz)
    } else {
        (
            CivilDate {
                year: 2026,
                month: 1,
                day: 1,
            },
            CivilTime { hour: 9, minute: 0 },
            tz,
        )
    }
}

/// Validates a schedule's dates/times and ensures end is not earlier than start.
pub fn validate_schedule_times(
    title: &str,
    start_date: CivilDate,
    start_time: Option<CivilTime>,
    end_date: CivilDate,
    end_time: Option<CivilTime>,
    is_all_day: bool,
) -> Result<(), String> {
    if title.trim().is_empty() {
        return Err("Title is required.".into());
    }
    if is_all_day {
        if end_date < start_date {
            return Err("End date cannot be earlier than start date.".into());
        }
        return Ok(());
    }
    let st = start_time.ok_or_else(|| "Start time must be in HH:MM format.".to_string())?;
    let et = end_time.ok_or_else(|| "End time must be in HH:MM format.".to_string())?;
    if end_date < start_date || (end_date == start_date && et < st) {
        return Err("End date/time cannot be earlier than start date/time.".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecurrenceFreq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

impl RecurrenceFreq {
    pub fn as_rrule_str(self) -> &'static str {
        match self {
            Self::Daily => "DAILY",
            Self::Weekly => "WEEKLY",
            Self::Monthly => "MONTHLY",
            Self::Yearly => "YEARLY",
        }
    }

    pub fn from_rrule_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "DAILY" => Some(Self::Daily),
            "WEEKLY" => Some(Self::Weekly),
            "MONTHLY" => Some(Self::Monthly),
            "YEARLY" => Some(Self::Yearly),
            _ => None,
        }
    }
}

/// RFC 5545-compatible recurrence rule parsed from `calendar_schedules.recurrence_rule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecurrenceRule {
    pub freq: RecurrenceFreq,
    pub interval: u32,
    /// ISO weekday indices (Monday = 0 ..= Sunday = 6) for `BYDAY`.
    pub by_days: Vec<u8>,
    /// Day of month (1..=31) for `BYMONTHDAY`.
    pub by_month_day: Option<u8>,
}

impl RecurrenceRule {
    pub fn every_weekday() -> Self {
        Self {
            freq: RecurrenceFreq::Weekly,
            interval: 1,
            by_days: vec![0, 1, 2, 3, 4],
            by_month_day: None,
        }
    }

    pub fn is_every_weekday(&self) -> bool {
        self.freq == RecurrenceFreq::Weekly
            && self.interval == 1
            && self.by_days == [0, 1, 2, 3, 4]
            && self.by_month_day.is_none()
    }

    pub fn to_rrule_string(&self) -> String {
        let mut parts = vec![format!("FREQ={}", self.freq.as_rrule_str())];
        let interval = self.interval.max(1);
        if interval > 1 {
            parts.push(format!("INTERVAL={interval}"));
        }
        if !self.by_days.is_empty() {
            let codes: Vec<&str> = self
                .by_days
                .iter()
                .filter_map(|&d| weekday_code_from_mon0(d))
                .collect();
            if !codes.is_empty() {
                parts.push(format!("BYDAY={}", codes.join(",")));
            }
        }
        if let Some(md) = self.by_month_day {
            if (1..=31).contains(&md) {
                parts.push(format!("BYMONTHDAY={md}"));
            }
        }
        parts.join(";")
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().strip_prefix("RRULE:").unwrap_or(raw.trim());
        if trimmed.is_empty() {
            return None;
        }
        let mut freq = None;
        let mut interval = 1u32;
        let mut by_days = Vec::new();
        let mut by_month_day = None;

        for part in trimmed.split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            match k.trim().to_ascii_uppercase().as_str() {
                "FREQ" => freq = RecurrenceFreq::from_rrule_str(v),
                "INTERVAL" => {
                    if let Ok(n) = v.trim().parse::<u32>() {
                        interval = n.max(1);
                    }
                }
                "BYDAY" => {
                    for code in v.split(',') {
                        if let Some(d) = weekday_mon0_from_code(code.trim()) {
                            if !by_days.contains(&d) {
                                by_days.push(d);
                            }
                        }
                    }
                    by_days.sort_unstable();
                }
                "BYMONTHDAY" => {
                    if let Ok(md) = v.trim().parse::<u8>() {
                        if (1..=31).contains(&md) {
                            by_month_day = Some(md);
                        }
                    }
                }
                _ => {}
            }
        }

        Some(Self {
            freq: freq?,
            interval,
            by_days,
            by_month_day,
        })
    }

    pub fn human_label(&self) -> String {
        if self.is_every_weekday() {
            return "Every weekday".into();
        }
        match (self.freq, self.interval) {
            (RecurrenceFreq::Daily, 1) => "Daily".into(),
            (RecurrenceFreq::Daily, n) => format!("Every {n} days"),
            (RecurrenceFreq::Weekly, 1) if self.by_days.is_empty() => "Weekly".into(),
            (RecurrenceFreq::Weekly, n) if self.by_days.is_empty() => format!("Every {n} weeks"),
            (RecurrenceFreq::Weekly, 1) => {
                let names = format_weekday_list(&self.by_days);
                format!("Weekly on {names}")
            }
            (RecurrenceFreq::Weekly, n) => {
                let names = format_weekday_list(&self.by_days);
                format!("Every {n} weeks on {names}")
            }
            (RecurrenceFreq::Monthly, 1) => match self.by_month_day {
                Some(d) => format!("Monthly on day {d}"),
                None => "Monthly".into(),
            },
            (RecurrenceFreq::Monthly, n) => match self.by_month_day {
                Some(d) => format!("Every {n} months on day {d}"),
                None => format!("Every {n} months"),
            },
            (RecurrenceFreq::Yearly, 1) => "Annually".into(),
            (RecurrenceFreq::Yearly, n) => format!("Every {n} years"),
        }
    }
}

pub fn weekday_code_from_mon0(day: u8) -> Option<&'static str> {
    match day {
        0 => Some("MO"),
        1 => Some("TU"),
        2 => Some("WE"),
        3 => Some("TH"),
        4 => Some("FR"),
        5 => Some("SA"),
        6 => Some("SU"),
        _ => None,
    }
}

pub fn weekday_mon0_from_code(code: &str) -> Option<u8> {
    match code.to_ascii_uppercase().as_str() {
        "MO" => Some(0),
        "TU" => Some(1),
        "WE" => Some(2),
        "TH" => Some(3),
        "FR" => Some(4),
        "SA" => Some(5),
        "SU" => Some(6),
        _ => None,
    }
}

fn format_weekday_list(days: &[u8]) -> String {
    days.iter()
        .filter_map(|&d| match d {
            0 => Some("Mon"),
            1 => Some("Tue"),
            2 => Some("Wed"),
            3 => Some("Thu"),
            4 => Some("Fri"),
            5 => Some("Sat"),
            6 => Some("Sun"),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn reminder_label(offset_min: i32) -> String {
    match offset_min {
        0 => "At time of schedule".into(),
        5 => "5 min before".into(),
        10 => "10 min before".into(),
        15 => "15 min before".into(),
        30 => "30 min before".into(),
        60 => "1 hour before".into(),
        1440 => "1 day before".into(),
        n if n > 0 && n % 1440 == 0 => format!("{} days before", n / 1440),
        n if n > 0 && n % 60 == 0 => format!("{} hr before", n / 60),
        n => format!("{n} min before"),
    }
}

pub fn format_reminders_summary(reminders: &[CalendarReminder]) -> String {
    if reminders.is_empty() {
        return "No reminder".into();
    }
    reminders
        .iter()
        .map(|r| reminder_label(r.reminder_offset_min))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One materialized agenda entry generated dynamically for a requested date range.
#[derive(Debug, Clone)]
pub struct ScheduleOccurrence {
    pub schedule: CalendarSchedule,
    pub reminders: Vec<CalendarReminder>,
    pub display_date: CivilDate,
    pub occurrence_start_date: CivilDate,
    pub occurrence_end_date: CivilDate,
    pub start_time: Option<CivilTime>,
    pub end_time: Option<CivilTime>,
    pub is_all_day: bool,
    pub is_recurring: bool,
    pub is_continuation: bool,
}

impl ScheduleOccurrence {
    pub fn time_label_with_format(&self, fmt: TimeFormat) -> String {
        if self.is_all_day {
            return "All day".into();
        }
        let fmt_time = |t: CivilTime| match fmt {
            TimeFormat::H12 => t.format_12h(),
            TimeFormat::H24 => t.format_24h(),
        };
        match (self.start_time, self.end_time) {
            (Some(st), Some(et))
                if self.occurrence_start_date == self.occurrence_end_date && st == et =>
            {
                fmt_time(st)
            }
            (Some(st), Some(et)) if self.occurrence_start_date == self.occurrence_end_date => {
                format!("{} – {}", fmt_time(st), fmt_time(et))
            }
            (Some(st), Some(et)) if !self.is_continuation => {
                format!(
                    "{} → {} ({})",
                    fmt_time(st),
                    fmt_time(et),
                    self.occurrence_end_date.day
                )
            }
            (_, Some(et)) if self.display_date == self.occurrence_end_date => {
                format!("Until {}", fmt_time(et))
            }
            _ => "All day".into(),
        }
    }

    /// Returns `Some("Now")` or `Some("Past")` when viewing today's agenda.
    pub fn status_badge(&self, now_date: CivilDate, now_time: CivilTime) -> Option<&'static str> {
        if self.is_all_day {
            return None;
        }
        if self.display_date != now_date {
            return None;
        }
        let now_m = now_time.total_minutes();
        let starts_today = self.occurrence_start_date == now_date;
        let ends_today = self.occurrence_end_date == now_date;
        let start_m = if starts_today {
            self.start_time.map(CivilTime::total_minutes).unwrap_or(0)
        } else {
            0
        };
        let end_m = if ends_today {
            self.end_time
                .map(CivilTime::total_minutes)
                .unwrap_or(start_m)
        } else {
            24 * 60
        };
        if now_m >= start_m && now_m < end_m {
            Some("Ongoing")
        } else if now_m > end_m {
            Some("Overdue")
        } else {
            None
        }
    }
}

/// Expands a set of schedules and their reminders into sorted occurrences within `[range_start, range_end]`.
/// Never pre-generates unbounded future rows; caps expansion safely per schedule.
pub fn expand_schedules_in_range(
    entries: &[(CalendarSchedule, Vec<CalendarReminder>)],
    range_start: CivilDate,
    range_end: CivilDate,
    search_query: Option<&str>,
) -> Vec<ScheduleOccurrence> {
    let query_lower = search_query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);

    let mut out = Vec::new();
    for (schedule, reminders) in entries {
        if schedule.is_cancelled {
            continue;
        }
        if let Some(ref q) = query_lower {
            let matches = schedule.title.to_lowercase().contains(q)
                || schedule.description.to_lowercase().contains(q);
            if !matches {
                continue;
            }
        }
        let Some((base_start, start_time)) = split_datetime(&schedule.start_datetime) else {
            continue;
        };
        let (base_end, end_time) =
            split_datetime(&schedule.end_datetime).unwrap_or((base_start, start_time));
        let duration_days = (base_end.to_epoch_days() - base_start.to_epoch_days()).max(0);
        let rule = schedule
            .recurrence_rule
            .as_deref()
            .and_then(RecurrenceRule::parse);
        let is_recurring = rule.is_some();

        let until_date = schedule
            .recurrence_end_date
            .as_deref()
            .and_then(CivilDate::parse);
        let max_count = schedule.recurrence_count.filter(|&c| c > 0);

        let starts = match &rule {
            None => vec![base_start],
            Some(r) => generate_occurrence_starts(
                base_start,
                r,
                until_date,
                max_count,
                range_start.add_days(-duration_days),
                range_end,
            ),
        };

        for occ_start in starts {
            let occ_end = occ_start.add_days(duration_days);
            let vis_start = occ_start.max(range_start);
            let vis_end = occ_end.min(range_end);
            if vis_start > vis_end {
                continue;
            }
            let mut day = vis_start;
            while day <= vis_end {
                out.push(ScheduleOccurrence {
                    schedule: schedule.clone(),
                    reminders: reminders.clone(),
                    display_date: day,
                    occurrence_start_date: occ_start,
                    occurrence_end_date: occ_end,
                    start_time,
                    end_time,
                    is_all_day: schedule.is_all_day,
                    is_recurring,
                    is_continuation: day > occ_start,
                });
                day = day.add_days(1);
            }
        }
    }

    out.sort_by(|a, b| {
        a.display_date
            .cmp(&b.display_date)
            .then_with(|| b.is_all_day.cmp(&a.is_all_day))
            .then_with(|| {
                let ta = a.start_time.map(CivilTime::total_minutes).unwrap_or(0);
                let tb = b.start_time.map(CivilTime::total_minutes).unwrap_or(0);
                ta.cmp(&tb)
            })
            .then_with(|| {
                a.schedule
                    .title
                    .to_lowercase()
                    .cmp(&b.schedule.title.to_lowercase())
            })
    });

    out
}

fn generate_occurrence_starts(
    base_start: CivilDate,
    rule: &RecurrenceRule,
    until_date: Option<CivilDate>,
    max_count: Option<i32>,
    window_start: CivilDate,
    window_end: CivilDate,
) -> Vec<CivilDate> {
    let mut results = Vec::new();
    let hard_end = match until_date {
        Some(u) if u < window_end => u,
        _ => window_end,
    };
    if hard_end < base_start {
        return results;
    }
    let interval = rule.interval.max(1) as i64;
    let max_iterations = 5_000usize;
    let mut count = 0i32;

    match rule.freq {
        RecurrenceFreq::Daily => {
            let mut d = base_start;
            for _ in 0..max_iterations {
                if d > hard_end {
                    break;
                }
                count += 1;
                if d >= window_start {
                    results.push(d);
                }
                if max_count.map(|m| count >= m).unwrap_or(false) {
                    break;
                }
                d = d.add_days(interval);
            }
        }
        RecurrenceFreq::Weekly => {
            let days_filter: Vec<u8> = if rule.by_days.is_empty() {
                vec![base_start.weekday_mon0()]
            } else {
                rule.by_days.clone()
            };
            let week_zero_monday = base_start.add_days(-i64::from(base_start.weekday_mon0()));
            for week_idx in 0..max_iterations as i64 {
                let week_start = week_zero_monday.add_days(week_idx * interval * 7);
                if week_start > hard_end {
                    break;
                }
                for &wd in &days_filter {
                    let d = week_start.add_days(i64::from(wd));
                    if d < base_start {
                        continue;
                    }
                    if d > hard_end {
                        return results;
                    }
                    count += 1;
                    if d >= window_start {
                        results.push(d);
                    }
                    if max_count.map(|m| count >= m).unwrap_or(false) {
                        return results;
                    }
                }
            }
        }
        RecurrenceFreq::Monthly => {
            let target_day = rule.by_month_day.unwrap_or(base_start.day);
            let mut month_offset = 0i64;
            for _ in 0..max_iterations {
                let total_months =
                    (base_start.year as i64) * 12 + i64::from(base_start.month - 1) + month_offset;
                let y = (total_months.div_euclid(12)) as i32;
                let m = (total_months.rem_euclid(12) + 1) as u8;
                let day = target_day.min(days_in_month(y, m));
                let d = CivilDate {
                    year: y,
                    month: m,
                    day,
                };
                month_offset += interval;
                if d < base_start {
                    continue;
                }
                if d > hard_end {
                    break;
                }
                count += 1;
                if d >= window_start {
                    results.push(d);
                }
                if max_count.map(|m| count >= m).unwrap_or(false) {
                    break;
                }
            }
        }
        RecurrenceFreq::Yearly => {
            let mut y = base_start.year;
            for _ in 0..max_iterations {
                let day = base_start.day.min(days_in_month(y, base_start.month));
                let d = CivilDate {
                    year: y,
                    month: base_start.month,
                    day,
                };
                if d > hard_end {
                    break;
                }
                count += 1;
                if d >= window_start {
                    results.push(d);
                }
                if max_count.map(|m| count >= m).unwrap_or(false) {
                    break;
                }
                y += interval as i32;
            }
        }
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_sched(
        title: &str,
        start: &str,
        end: &str,
        all_day: bool,
        rrule: Option<&str>,
    ) -> (CalendarSchedule, Vec<CalendarReminder>) {
        let s = CalendarSchedule {
            id: format!("id-{title}"),
            note_id: "cal-1".into(),
            title: title.into(),
            description: String::new(),
            start_datetime: start.into(),
            end_datetime: end.into(),
            is_all_day: all_day,
            timezone: "UTC".into(),
            recurrence_rule: rrule.map(str::to_string),
            recurrence_end_date: None,
            recurrence_count: None,
            parent_schedule_id: None,
            exception_date: None,
            is_cancelled: false,
            created_at: 0,
            updated_at: 0,
        };
        (s, Vec::new())
    }

    #[test]
    fn civil_date_roundtrip_and_weekday() {
        // 2026-12-26 is a Saturday (mon0 = 5)
        let d = CivilDate::parse("2026-12-26").expect("valid date");
        assert_eq!(d.weekday_mon0(), 5);
        assert_eq!(d.weekday_name(), "Saturday");
        assert_eq!(CivilDate::from_epoch_days(d.to_epoch_days()), d);
        assert_eq!(d.format_long(), "Saturday, 26 December");
    }

    #[test]
    fn rrule_roundtrip_and_human_labels() {
        let wd = RecurrenceRule::every_weekday();
        assert_eq!(wd.to_rrule_string(), "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR");
        assert_eq!(
            RecurrenceRule::parse("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"),
            Some(wd)
        );
        let custom = RecurrenceRule {
            freq: RecurrenceFreq::Monthly,
            interval: 2,
            by_days: Vec::new(),
            by_month_day: Some(15),
        };
        assert_eq!(
            custom.to_rrule_string(),
            "FREQ=MONTHLY;INTERVAL=2;BYMONTHDAY=15"
        );
        assert_eq!(custom.human_label(), "Every 2 months on day 15");
    }

    #[test]
    fn expand_weekday_and_multiday_schedules() {
        let entries = vec![
            mk_sched(
                "Standup",
                "2026-12-25T09:00",
                "2026-12-25T09:30",
                false,
                Some("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"),
            ),
            mk_sched("Conference", "2026-12-26", "2026-12-28", true, None),
        ];
        let start = CivilDate::new(2026, 12, 25).unwrap();
        let end = CivilDate::new(2026, 12, 29).unwrap();
        let occ = expand_schedules_in_range(&entries, start, end, None);
        // Standup on Fri 25, Mon 28, Tue 29 = 3; Conference on Sat 26, Sun 27, Mon 28 = 3
        assert_eq!(occ.len(), 6);
        assert_eq!(
            occ.iter().filter(|o| o.schedule.title == "Standup").count(),
            3
        );
        assert_eq!(
            occ.iter()
                .filter(|o| o.schedule.title == "Conference")
                .count(),
            3
        );
    }

    #[test]
    fn validate_rejects_inverted_range() {
        let d = CivilDate::new(2026, 12, 26).unwrap();
        assert!(validate_schedule_times(
            "Meet",
            d,
            CivilTime::new(14, 0),
            d,
            CivilTime::new(13, 0),
            false
        )
        .is_err());
        assert!(validate_schedule_times("", d, None, d, None, true).is_err());
        assert!(validate_schedule_times(
            "Meet",
            d,
            CivilTime::new(14, 0),
            d,
            CivilTime::new(15, 0),
            false
        )
        .is_ok());
    }
}
