//! Shows times the way the person's own clock would. Logs save them in UTC, and
//! Rust's standard library can't convert them, but the database we already use
//! can.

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
}
