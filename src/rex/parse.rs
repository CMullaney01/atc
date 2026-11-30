//! Turns the bytes of a store file into the few values atc reads, giving up one
//! entry rather than the whole file, and makes every string in it safe to put
//! on a screen.
use super::{Job, Route, Run, Snapshot, StoreError};
use serde::Deserialize;
use std::path::Path;

/// One entry or value whose shape atc does not recognise is dropped on its own,
/// rather than taking the whole snapshot with it.
#[derive(Debug)]
struct Lenient<T>(Option<T>);

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Lenient(None)
    }
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        Ok(Lenient(T::deserialize(value).ok()))
    }
}

/// The fields atc reads. Every other field of the file is ignored, every one of
/// these defaults when it is missing, and a value of an unexpected shape costs
/// only itself.
#[derive(Debug, Default, Deserialize)]
struct Parsed {
    #[serde(default)]
    version: Lenient<u64>,
    #[serde(default)]
    session: Lenient<String>,
    #[serde(default)]
    written_at: Lenient<String>,
    #[serde(default)]
    jobs: Vec<Lenient<Job>>,
    #[serde(default)]
    runs: Vec<Lenient<Run>>,
    #[serde(default)]
    questions: Vec<serde_json::Value>,
}

pub(super) fn parse(path: &Path, route: Route, raw: &str) -> Result<Snapshot, StoreError> {
    let malformed = || StoreError::Malformed {
        path: path.to_path_buf(),
    };
    let parsed: Parsed = serde_json::from_str(raw).map_err(|_| malformed())?;
    let session = cleaned(parsed.session.0, 64).ok_or_else(malformed)?;
    let mut jobs: Vec<Job> = parsed.jobs.into_iter().filter_map(|j| j.0).collect();
    let mut runs: Vec<Run> = parsed.runs.into_iter().filter_map(|r| r.0).collect();
    for job in &mut jobs {
        job.tidy();
    }
    for run in &mut runs {
        run.tidy();
    }
    Ok(Snapshot {
        path: path.to_path_buf(),
        route,
        version: parsed.version.0,
        session,
        written_at: cleaned(parsed.written_at.0, 32),
        jobs,
        runs,
        questions: parsed.questions.len(),
    })
}

/// Reduces one string from the store to something that can be drawn or put in
/// a prompt: its first non-empty line, with control characters replaced and a
/// width it cannot exceed. These strings are written by other people's agents
/// and a job's request is free text, so none of them is trusted anywhere.
pub(super) fn cleaned(value: Option<String>, width: usize) -> Option<String> {
    let value = value?;
    let line = value.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let safe: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cropped: String = safe.trim().chars().take(width).collect();
    let cropped = cropped.trim_end();
    if cropped.is_empty() {
        None
    } else {
        Some(cropped.to_string())
    }
}

/// The store writes its times as RFC 3339, so reading one is part of knowing
/// its layout. Anything else gives `None`, and an age nobody can work out is
/// better than one that is wrong.
pub(super) fn epoch_secs(timestamp: &str) -> Option<u64> {
    let field = |from: usize, to: usize| timestamp.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (hour, minute, second) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let secs = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    u64::try_from(secs - zone_offset_secs(timestamp)).ok()
}

/// Howard Hinnant's days-from-civil: the number of days from 1970-01-01 to the
/// given date, with no table and no leap-year special cases.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn zone_offset_secs(timestamp: &str) -> i64 {
    let rest = timestamp.get(19..).unwrap_or("");
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let (sign, offset) = match rest.as_bytes().first() {
        Some(b'+') => (1, &rest[1..]),
        Some(b'-') => (-1, &rest[1..]),
        _ => return 0,
    };
    let part = |from: usize, to: usize| {
        offset
            .get(from..to)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    sign * (part(0, 2) * 3600 + part(3, 5) * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_from_the_store_reads_as_seconds() {
        assert_eq!(epoch_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(epoch_secs("2026-11-28T19:47:32.533Z"), Some(1_795_895_252));
        assert_eq!(
            epoch_secs("2026-11-28T20:47:32.533+01:00"),
            epoch_secs("2026-11-28T19:47:32.533Z")
        );
        assert_eq!(epoch_secs("yesterday"), None);
        assert_eq!(epoch_secs("2026-13-01T00:00:00Z"), None);
        assert_eq!(epoch_secs(""), None);
    }
}
