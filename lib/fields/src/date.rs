use chrono::{Datelike, NaiveDate};
use std::{fmt, str::FromStr};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct CalendarDay(NaiveDate);

impl CalendarDay {
    pub fn date(self) -> NaiveDate {
        self.0
    }
}

impl fmt::Display for CalendarDay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}/{:02}/{:04}",
            self.0.month(),
            self.0.day(),
            self.0.year()
        )
    }
}

fn digits(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_digit())
}

impl FromStr for CalendarDay {
    type Err = &'static str;
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let mut parts = raw.split('/');
        let (Some(m), Some(d), Some(y), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("Enter MM/DD/YYYY.");
        };
        if m.len() != 2 || d.len() != 2 || y.len() != 4 || ![m, d, y].into_iter().all(digits) {
            return Err("Enter MM/DD/YYYY.");
        }
        let year = y.parse().map_err(|_| "Invalid year")?;
        NaiveDate::from_ymd_opt(
            year,
            m.parse().map_err(|_| "Invalid month")?,
            d.parse().map_err(|_| "Invalid day")?,
        )
        .filter(|_| year > 0)
        .map(Self)
        .ok_or("That date doesn't exist.")
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(super) mod editor {
    use super::digits;
    // Apply widths to the grouped edit, including any auto-inserted zeroes.
    // Replacing a selection frees its slots. Refuse overflow as a whole.
    fn fits_groups(text: &str, separator: char, widths: &[usize]) -> bool {
        text.split(separator).enumerate().all(|(index, part)| {
            widths
                .get(index)
                .is_some_and(|&size| part.len() <= size && digits(part))
        })
    }

    pub(crate) fn edit(raw: &str) -> Option<String> {
        let display = group(raw);
        fits_groups(&display, '/', &WIDTHS).then_some(display)
    }

    const WIDTHS: [usize; 3] = [2, 2, 4];
    // Group known input shapes only. Never drop characters to turn a bad paste into a day.
    fn group(raw: &str) -> String {
        if raw.len() == 10
            && raw.is_ascii()
            && &raw[4..5] == "-"
            && &raw[7..8] == "-"
            && [&raw[0..4], &raw[5..7], &raw[8..]].into_iter().all(digits)
        {
            return format!("{}/{}/{}", &raw[5..7], &raw[8..], &raw[..4]);
        }
        let compact = |text: &str| match text.len() {
            0..=2 => text.to_owned(),
            3..=4 => format!("{}/{}", &text[..2], &text[2..]),
            _ => format!("{}/{}/{}", &text[..2], &text[2..4], &text[4..]),
        };
        if digits(raw) && raw.len() <= 8 {
            return compact(raw);
        }
        let Some((m, tail)) = raw.split_once('/') else {
            return raw.to_owned();
        };
        if !digits(m) || m.is_empty() {
            return raw.to_owned();
        }
        if m.len() == 4 && digits(tail) && tail.len() == 4 {
            return compact(&format!("{m}{tail}"));
        }
        if m.len() > 2 {
            return raw.to_owned();
        }
        if digits(tail) && tail.len() <= 6 {
            return if tail.is_empty() {
                format!("{m:0>2}/")
            } else {
                compact(&format!("{m:0>2}{tail}"))
            };
        }
        if let Some((d, y)) = tail.split_once('/')
            && (1..=2).contains(&d.len())
            && y.len() <= 4
            && digits(d)
            && digits(y)
        {
            return format!("{m:0>2}/{d:0>2}/{y}");
        }
        raw.to_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::CalendarDay;
        #[test]
        fn only_a_complete_day_can_leave_the_field() {
            for keys in ["06151975", "06/15/1975", "6/15/1975", "1/2/1980"] {
                let mut text = String::new();
                for (i, key) in keys.chars().enumerate() {
                    text.push(key);
                    text = edit(&text).unwrap();
                    assert_eq!(
                        text.parse::<CalendarDay>().is_ok(),
                        i + 1 == keys.len(),
                        "{text}"
                    );
                }
            }
            for raw in ["02/29/202", "02/29/2023", "01/01/0000"] {
                assert!(raw.parse::<CalendarDay>().is_err());
            }
            let leap = "02/29/2024".parse::<CalendarDay>().unwrap();
            assert_eq!(leap.date().to_string(), "2024-02-29");
            assert_eq!(leap.to_string(), "02/29/2024");
        }

        #[test]
        fn overflow_rejects_the_edit_without_truncating_it() {
            for raw in [
                "06/15/19759",
                "123120269",
                "06/155/197",
                "006/15/197",
                "6/5/19759",
            ] {
                assert_eq!(edit(raw), None, "{raw}");
            }
            assert_eq!(edit("02/30/2026").as_deref(), Some("02/30/2026"));
        }

        #[test]
        fn edit_and_restore_keep_the_intended_digits() {
            for raw in [
                "1975-06-15",
                "0615/1975",
                "06/151975",
                "06151975",
                "6/15/1975",
            ] {
                assert_eq!(group(raw), "06/15/1975");
            }
            assert_eq!(group("1/"), "01/");
            for raw in [
                "02/30/2026",
                "12/13/20265",
                "01x02/1980",
                "1//1980",
                "13/01/1980",
            ] {
                assert_eq!(group(raw), raw);
                assert!(raw.parse::<CalendarDay>().is_err());
            }
        }
    }
}
