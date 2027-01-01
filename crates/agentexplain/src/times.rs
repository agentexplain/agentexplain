//! Reads the times in logs, and shows them the way the person's own clock would.
//! Logs save them in UTC. Rust's standard library can't convert them, but the
//! database we already use can.

use rusqlite::Connection;

/// Each time is in milliseconds since 1970. The results look like
/// `2026-12-24 01:49 PM UTC-5`. The last part can differ within a session,
/// because of daylight saving time.
pub fn local_times(times: &[u64]) -> Result<Vec<String>, rusqlite::Error> {
    let connection = Connection::open_in_memory()?;
    let mut query = connection.prepare(
        "SELECT strftime('%Y-%m-%d %I:%M %p', ?1, 'unixepoch', 'localtime'),
                unixepoch(?1, 'unixepoch', 'localtime') - ?1",
    )?;
    let mut results = Vec::new();
    for time in times {
        let (text, ahead): (String, i64) =
            query.query_row([(time / 1000) as i64], |row| Ok((row.get(0)?, row.get(1)?)))?;
        results.push(format!("{text} {}", zone(ahead / 60)));
    }
    Ok(results)
}

/// Turns a time like 2026-12-24T18:07:32.883Z into milliseconds since 1970,
/// which is how `startTime` is written. Gives nothing for any other form.
pub fn milliseconds(time: &str) -> Option<u64> {
    let (date, clock) = time.strip_suffix('Z')?.split_once('T')?;
    let [year, month, day] = numbers(date.split('-'))?;
    let [hour, minute, second, millisecond] = numbers(clock.split([':', '.']))?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let is_leap = |year: u64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if is_leap(year) { 29 } else { 28 };
    let months = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut days = day - 1;
    for earlier_year in 1970..year {
        days += if is_leap(earlier_year) { 366 } else { 365 };
    }
    for (length, _) in months.into_iter().zip(1..month) {
        days += length;
    }
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millisecond)
}

/// Exactly `COUNT` numbers, or nothing.
fn numbers<'a, const COUNT: usize>(parts: impl Iterator<Item = &'a str>) -> Option<[u64; COUNT]> {
    let numbers: Option<Vec<u64>> = parts
        .map(|part| part.parse::<u32>().ok().map(u64::from))
        .collect();
    numbers?.try_into().ok()
}

/// How far the person's clock is ahead of UTC, or behind it.
fn zone(minutes_ahead: i64) -> String {
    let sign = if minutes_ahead < 0 { '-' } else { '+' };
    let (hours, minutes) = (minutes_ahead.abs() / 60, minutes_ahead.abs() % 60);
    match (hours, minutes) {
        (0, 0) => "UTC".to_string(),
        (_, 0) => format!("UTC{sign}{hours}"),
        _ => format!("UTC{sign}{hours}:{minutes:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_zone_is_shown_as_its_distance_from_utc() {
        assert_eq!(zone(0), "UTC");
        assert_eq!(zone(-300), "UTC-5");
        assert_eq!(zone(330), "UTC+5:30");
        // 2026-12-24 18:07 UTC, whatever the zone of the computer running this.
        let time = &local_times(&[1_798_135_652_883]).unwrap()[0];
        assert!(time.contains(":") && time.contains(" UTC"), "{time}");
    }

    #[test]
    fn a_time_becomes_milliseconds_since_1970() {
        assert_eq!(milliseconds("1970-01-01T00:00:00.000Z"), Some(0));
        // The day after a leap day.
        assert_eq!(
            milliseconds("2024-03-01T00:00:00.000Z"),
            Some(1_709_251_200_000)
        );
        assert_eq!(
            milliseconds("2026-12-24T18:07:32.883Z"),
            Some(1_798_135_652_883)
        );
        assert_eq!(milliseconds("2026-12-24T18:07:32+01:00"), None);
        assert_eq!(milliseconds("yesterday"), None);
    }
}
