//! Recognises an ISO-8601 instant such as `2026-08-18T10:00:00.000Z`.
//!
//! The grammar is the extended ISO form with a few deliberate allowances:
//! - The year has four digits, or more behind a mandatory sign. A negative year needs a sign
//!   and may not be zero.
//! - `T` and `Z` match in either case.
//! - Seconds are required. A fraction of up to nine digits may follow a `.`, and the `.` may
//!   stand alone.
//! - The offset is `Z` or `±HH:MM` with optional `:SS`, at most 18 hours either way.
//! - `24:00:00` with no fraction means the start of the next day, and second 60 is accepted
//!   only at `23:59:60`.
//! - The instant must fall between the years -1,000,000,000 and 1,000,000,000.

/// The earliest second representable: -1000000000-01-01T00:00:00Z.
const MIN_SECOND: i64 = -31_557_014_167_219_200;

/// The latest second representable: +1000000000-12-31T23:59:59Z.
const MAX_SECOND: i64 = 31_556_889_864_403_199;

/// Widest year accepted, in digits.
const MAX_YEAR_DIGITS: usize = 10;

/// Most fraction digits accepted: nanosecond precision.
const MAX_FRACTION_DIGITS: usize = 9;

/// Largest offset from UTC either way, in seconds.
const MAX_OFFSET_SECONDS: i64 = 18 * 3600;

/// Whether `text` is an instant in the grammar above, with nothing before or after it.
pub(crate) fn is_instant(text: &str) -> bool {
    parse(text.as_bytes()).is_some()
}

fn parse(bytes: &[u8]) -> Option<()> {
    let mut cursor = Cursor { bytes, pos: 0 };

    let year = cursor.year()?;
    cursor.literal(b'-')?;
    let month = cursor.fixed(2)?;
    cursor.literal(b'-')?;
    let day = cursor.fixed(2)?;
    cursor.literal_ignoring_case(b'T')?;
    let mut hour = cursor.fixed(2)?;
    cursor.literal(b':')?;
    let minute = cursor.fixed(2)?;
    cursor.literal(b':')?;
    let mut second = cursor.fixed(2)?;
    let nano = cursor.fraction();
    let offset = cursor.offset()?;
    if cursor.pos != bytes.len() {
        return None;
    }

    let mut extra_days = 0;
    if hour == 24 && minute == 0 && second == 0 && nano == 0 {
        hour = 0;
        extra_days = 1;
    } else if hour == 23 && minute == 59 && second == 60 {
        second = 59;
    }
    if !(1..=12).contains(&month)
        || day < 1
        || day > month_length(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let days = days_from_civil(year, month, day) + extra_days;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second - offset;
    (MIN_SECOND..=MAX_SECOND).contains(&seconds).then_some(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn literal(&mut self, expected: u8) -> Option<()> {
        (self.peek()? == expected).then(|| self.pos += 1)
    }

    fn literal_ignoring_case(&mut self, expected: u8) -> Option<()> {
        self.peek()?
            .eq_ignore_ascii_case(&expected)
            .then(|| self.pos += 1)
    }

    /// Reads up to `max` ASCII digits, returning their value and how many there were.
    fn digits(&mut self, max: usize) -> (i64, usize) {
        let mut value = 0i64;
        let mut count = 0;
        while count < max {
            match self.peek() {
                Some(digit @ b'0'..=b'9') => {
                    value = value * 10 + i64::from(digit - b'0');
                    self.pos += 1;
                    count += 1;
                }
                _ => break,
            }
        }
        (value, count)
    }

    /// Reads exactly `width` digits.
    fn fixed(&mut self, width: usize) -> Option<i64> {
        let (value, count) = self.digits(width);
        (count == width).then_some(value)
    }

    /// Reads a year: four digits unsigned, more only behind a `+`, any of four or more behind
    /// a `-` as long as the year is not zero.
    fn year(&mut self) -> Option<i64> {
        let sign = match self.peek() {
            Some(b'+') => 1,
            Some(b'-') => -1,
            _ => 0,
        };
        if sign != 0 {
            self.pos += 1;
        }
        let (value, count) = self.digits(MAX_YEAR_DIGITS);
        let valid = count >= 4
            && match sign {
                1 => count > 4,
                -1 => value != 0,
                _ => count == 4,
            };
        valid.then_some(if sign < 0 { -value } else { value })
    }

    /// Reads an optional fraction of a second, returning it in nanoseconds.
    fn fraction(&mut self) -> i64 {
        if self.peek() != Some(b'.') {
            return 0;
        }
        self.pos += 1;
        let (value, count) = self.digits(MAX_FRACTION_DIGITS);
        value * 10i64.pow((MAX_FRACTION_DIGITS - count) as u32)
    }

    /// Reads the offset from UTC, in seconds east.
    fn offset(&mut self) -> Option<i64> {
        let negative = match self.peek()? {
            b'Z' | b'z' => {
                self.pos += 1;
                return Some(0);
            }
            b'+' => false,
            b'-' => true,
            _ => return None,
        };
        self.pos += 1;
        let hours = self.fixed(2)?;
        self.literal(b':')?;
        let minutes = self.fixed(2)?;
        let mut seconds = 0;
        if self.peek() == Some(b':') {
            self.pos += 1;
            seconds = self.fixed(2)?;
        }
        if minutes > 59 || seconds > 59 {
            return None;
        }
        let total = hours * 3_600 + minutes * 60 + seconds;
        if total > MAX_OFFSET_SECONDS {
            return None;
        }
        Some(if negative { -total } else { total })
    }
}

fn is_leap(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

fn month_length(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bounds_are_the_first_and_last_second_of_the_range() {
        assert_eq!(MIN_SECOND, days_from_civil(-1_000_000_000, 1, 1) * 86_400);
        assert_eq!(
            MAX_SECOND,
            days_from_civil(1_000_000_000, 12, 31) * 86_400 + 86_399
        );
        assert_eq!(0, days_from_civil(1970, 1, 1));
    }
}
