use serde::{Serialize, Serializer};
use time::{OffsetDateTime, PrimitiveDateTime, UtcOffset};

/// A point in time. In JSON it has the form that the API has always used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    /// Databases know years after 9999, `time` does not: a token that expires so late is
    /// still shown.
    pub fn from_unix_micros(micros: i128) -> Self {
        let last = PrimitiveDateTime::MAX.assume_utc();
        Self(OffsetDateTime::from_unix_timestamp_nanos(micros * 1_000).unwrap_or(last))
    }
}

impl Timestamp {
    pub fn is_ahead(&self) -> bool {
        self.0 > OffsetDateTime::now_utc()
    }

    /// Whether it is at least this long ago.
    pub fn is_older_than(&self, age: std::time::Duration) -> bool {
        OffsetDateTime::now_utc() - self.0 >= age
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = self.0.to_offset(UtcOffset::UTC);
        let (hour, minute, second, micros) = at.time().as_hms_micro();
        write!(f, "{}T{hour:02}:{minute:02}:{second:02}", at.date())?;
        if micros > 0 {
            f.write_str(format!(".{micros:06}").trim_end_matches('0'))?;
        }
        f.write_str("+00:00")
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_the_form_of_the_api() {
        for (micros, text) in [
            (0, "1970-01-01T00:00:00+00:00"),
            (1_500_000, "1970-01-01T00:00:01.5+00:00"),
            (1_000_010, "1970-01-01T00:00:01.00001+00:00"),
            (946_684_799_999_999, "1999-12-31T23:59:59.999999+00:00"),
            (400_000_000_000_000_000, "9999-12-31T23:59:59.999999+00:00"),
        ] {
            assert_eq!(Timestamp::from_unix_micros(micros).to_string(), text);
        }
    }
}
