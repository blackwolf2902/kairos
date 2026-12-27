use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

/// Time of day used when only a date is given.
const DEFAULT_TIME: (u32, u32) = (9, 0);

/// Parse a due date typed by the user into a unix timestamp (local time).
///
/// Accepted: `30` / `30m` / `2h` / `1d` (from now), `18:30` (next occurrence),
/// `tomorrow [18:30]`, `2026-12-31`, `2026-12-31 18:30`.
pub fn parse_due(input: &str, now: DateTime<Local>) -> Option<i64> {
    let s = input.trim().to_lowercase();
    let local = |dt: NaiveDateTime| Local.from_local_datetime(&dt).earliest();
    let time = |t: &str| NaiveTime::parse_from_str(t, "%H:%M").ok();
    let at_default = NaiveTime::from_hms_opt(DEFAULT_TIME.0, DEFAULT_TIME.1, 0)?;

    // relative: bare number = minutes
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    if let Ok(n) = num.parse::<i64>() {
        let d = match unit {
            "" | "m" => Duration::minutes(n),
            "h" => Duration::hours(n),
            "d" => Duration::days(n),
            _ => return parse_absolute(&s, now, &local, &time, at_default),
        };
        return Some((now + d).timestamp());
    }
    parse_absolute(&s, now, &local, &time, at_default)
}

fn parse_absolute(
    s: &str,
    now: DateTime<Local>,
    local: &impl Fn(NaiveDateTime) -> Option<DateTime<Local>>,
    time: &impl Fn(&str) -> Option<NaiveTime>,
    at_default: NaiveTime,
) -> Option<i64> {
    let today = now.date_naive();
    if let Some(t) = time(s) {
        let dt = local(today.and_time(t))?;
        // already passed today -> tomorrow
        let dt = if dt <= now {
            local((today + Duration::days(1)).and_time(t))?
        } else {
            dt
        };
        return Some(dt.timestamp());
    }
    if let Some(rest) = s.strip_prefix("tomorrow") {
        let t = if rest.trim().is_empty() {
            at_default
        } else {
            time(rest.trim())?
        };
        return Some(local((today + Duration::days(1)).and_time(t))?.timestamp());
    }
    if let Some((d, t)) = s.split_once(' ') {
        let date = NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()?;
        return Some(local(date.and_time(time(t.trim())?))?.timestamp());
    }
    let date = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
    Some(local(date.and_time(at_default))?.timestamp())
}

/// Tracked time for display: `45s`, `12m`, `1h 05m`.
pub fn format_duration(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// Local calendar fields -> unix timestamp (used by the date/time pickers).
pub fn local_ts(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<i64> {
    let dt = NaiveDate::from_ymd_opt(year, month, day)?.and_hms_opt(hour, minute, 0)?;
    Some(Local.from_local_datetime(&dt).earliest()?.timestamp())
}

/// How many minutes before `due` a reminder at `remind` fires (None if it would be after due).
pub fn minutes_before(due: i64, remind: i64) -> Option<u32> {
    u32::try_from((due - remind).div_euclid(60)).ok()
}

/// Display time of a task's reminder: due minus the lead time.
pub fn remind_at(due: i64, before_mins: u32) -> i64 {
    due - i64::from(before_mins) * 60
}

/// Unix timestamp of the next local midnight; "Today" means due before this.
pub fn end_of_today() -> i64 {
    let tomorrow = Local::now().date_naive() + Duration::days(1);
    Local
        .from_local_datetime(&tomorrow.and_time(NaiveTime::MIN))
        .earliest()
        .map_or(i64::MAX, |d| d.timestamp())
}

pub fn parse_due_now(input: &str) -> Option<i64> {
    parse_due(input, Local::now())
}

/// "Mon 28 Dec 14:30" in local time, for display.
pub fn format_due(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&Local).format("%a %d %b %H:%M").to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 27, 10, 0, 0).unwrap()
    }
    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> i64 {
        Local
            .with_ymd_and_hms(y, mo, d, h, mi, 0)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn relative() {
        let n = now().timestamp();
        assert_eq!(parse_due("30", now()), Some(n + 30 * 60));
        assert_eq!(parse_due("30m", now()), Some(n + 30 * 60));
        assert_eq!(parse_due("2h", now()), Some(n + 7200));
        assert_eq!(parse_due("1d", now()), Some(n + 86400));
    }

    #[test]
    fn absolute() {
        assert_eq!(parse_due("18:30", now()), Some(at(2026, 12, 27, 18, 30)));
        assert_eq!(parse_due("09:00", now()), Some(at(2026, 12, 28, 9, 0))); // passed -> tomorrow
        assert_eq!(parse_due("tomorrow", now()), Some(at(2026, 12, 28, 9, 0)));
        assert_eq!(
            parse_due("tomorrow 7:15", now()),
            Some(at(2026, 12, 28, 7, 15))
        );
        assert_eq!(parse_due("2026-12-31", now()), Some(at(2026, 12, 31, 9, 0)));
        assert_eq!(
            parse_due("2026-12-31 18:30", now()),
            Some(at(2026, 12, 31, 18, 30))
        );
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(59), "59s");
        assert_eq!(format_duration(720), "12m");
        assert_eq!(format_duration(3900), "1h 05m");
        assert_eq!(format_duration(-5), "0s");
    }

    #[test]
    fn reminder_math() {
        let due = at(2026, 12, 28, 14, 30);
        let remind = local_ts(2026, 12, 28, 14, 0).unwrap();
        assert_eq!(remind, at(2026, 12, 28, 14, 0));
        assert_eq!(minutes_before(due, remind), Some(30));
        assert_eq!(remind_at(due, 30), remind);
        assert_eq!(minutes_before(remind, due), None); // reminder after due
        assert_eq!(local_ts(2026, 2, 30, 0, 0), None);
    }

    #[test]
    fn garbage_is_none() {
        for s in ["", "soon", "2026-13-01", "5x", "25:99"] {
            assert_eq!(parse_due(s, now()), None, "{s}");
        }
    }
}
