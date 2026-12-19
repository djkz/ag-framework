/// A nonnegative USD amount stored as whole cents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usd(i64);

impl TryFrom<i64> for Usd {
    type Error = &'static str;
    fn try_from(cents: i64) -> Result<Self, Self::Error> {
        if cents < 0 {
            Err("Negative USD amount")
        } else {
            Ok(Self(cents))
        }
    }
}
impl std::fmt::Display for Usd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}.{:02}",
            grouped(&(self.0 / 100).to_string()),
            self.0 % 100
        )
    }
}

impl std::str::FromStr for Usd {
    type Err = &'static str;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text).ok_or("Invalid USD amount")
    }
}

impl Usd {
    pub fn cents(self) -> i64 {
        self.0
    }
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_prefix('$').unwrap_or(text);
        Self::try_from(hundredths(text)?).ok()
    }
}
fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

// An edit can be incomplete or otherwise malformed. Only enforce the digit budget here.
pub(super) fn fits_hundredths(text: &str) -> bool {
    text.split_once('.')
        .is_none_or(|(_, fraction)| fraction.bytes().filter(u8::is_ascii_digit).nth(2).is_none())
}

fn hundredths(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = whole.replace(',', "");
    if !digits.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || !fits_hundredths(text)
        || (digits.is_empty() && fraction.is_empty())
        || (whole.contains(',') && whole != grouped(&digits))
    {
        return None;
    }
    let integer = if digits.is_empty() {
        0
    } else {
        digits.parse::<i64>().ok()?
    };
    let part = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<i64>().ok()? * 10,
        _ => fraction.parse::<i64>().ok()?,
    };
    integer.checked_mul(100)?.checked_add(part)
}
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) mod editor {
    use super::{Usd, fits_hundredths};
    #[derive(Clone, Copy, PartialEq)]
    pub enum Edit {
        InsertDigitOrPoint,
        Backspace,
        Delete,
        Replace,
    }

    /// Reflow separators we placed, never commas supplied by a paste or replacement.
    /// The DOM reports UTF-16 offsets. Unrecognised text passes through untouched.
    pub fn change(previous: &str, raw: &str, caret: usize, edit: Edit) -> (String, usize) {
        // Some browsers deliver a paste or autofill without cancelable beforeinput.
        if matches!(edit, Edit::InsertDigitOrPoint | Edit::Replace) && !fits_hundredths(raw) {
            let end = previous.encode_utf16().count();
            let pos = if edit == Edit::InsertDigitOrPoint {
                caret.saturating_sub(1).min(end)
            } else {
                end
            };
            return (previous.to_owned(), pos);
        }
        let regroup =
            edit != Edit::Replace && previous.contains(',') && previous.parse::<Usd>().is_ok();
        let plain;
        let candidate = if regroup {
            plain = raw.replace(',', "");
            &plain
        } else {
            raw
        };
        let Ok(amount) = candidate.parse::<Usd>() else {
            return (raw.to_owned(), caret);
        };
        // Keep the typed precision until blur or submit.
        let mut display = amount.to_string();
        let typed = candidate
            .trim()
            .split_once('.')
            .map_or(0, |(_, part)| part.len() + 1);
        let point = display.find('.').expect("USD has two decimal places");
        display.truncate(point + typed);
        if display == raw {
            return (display, caret);
        }
        // Anchor to the digits on the right, including when .5 becomes 0.5.
        let trailing = raw
            .encode_utf16()
            .skip(caret)
            .filter_map(|unit| char::from_u32(unit.into()))
            .filter(|c| c.is_ascii_digit() || *c == '.')
            .count();
        let mut pos = display
            .bytes()
            .enumerate()
            .rev()
            .filter(|(_, b)| *b != b',')
            .nth(trailing)
            .map_or(0, |(i, _)| i + 1);
        // Delete on a separator steps past it. Backspace lands before it.
        if edit == Edit::Delete && display == previous && display.as_bytes().get(pos) == Some(&b',')
        {
            pos += 1;
        }
        (display, pos)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn only_exact_amounts_decode() {
            assert_eq!("$10,000.25".parse::<Usd>().unwrap().cents(), 1_000_025);
            for bad in ["1,23", "123.456", "1e4", "-1", "92,233,720,368,547,758.08"] {
                assert!(bad.parse::<Usd>().is_err(), "{bad}");
            }
        }
        #[test]
        fn preserve_the_value_and_the_unfinished_fraction() {
            for (raw, expected) in [
                ("", ""),
                (".", "."),
                ("10000.", "10,000."),
                (".5", "0.5"),
                ("1.20", "1.20"),
                ("10000.0", "10,000.0"),
                ("$10000.11", "10,000.11"),
                ("1,23", "1,23"),
                ("90,071,992,547,409.92", "90,071,992,547,409.92"),
                ("1e4", "1e4"),
            ] {
                let (display, _) = change("1,000", raw, raw.len(), Edit::Replace);
                assert_eq!(display, expected);
                assert!(display.parse::<Usd>().ok() == raw.parse().ok());
            }
        }
        #[test]
        fn excess_cents_leave_the_original_draft_intact() {
            assert_eq!(
                change("123.45", "123.456", 7, Edit::InsertDigitOrPoint),
                ("123.45".into(), 6)
            );
            assert_eq!(
                change("1,000.45", "1,000.465", 8, Edit::InsertDigitOrPoint),
                ("1,000.45".into(), 7)
            );
            for pasted in ["10.012", "$10,000.115", ".000"] {
                assert_eq!(
                    change("9.99", pasted, pasted.len(), Edit::Replace),
                    ("9.99".into(), 4)
                );
                assert!(pasted.parse::<Usd>().is_err());
            }
            assert_eq!(
                change("123.45", "123.46", 6, Edit::InsertDigitOrPoint),
                ("123.46".into(), 6)
            );
        }

        #[test]
        fn every_prefix_of_a_typed_amount_round_trips() {
            for cents in [0, 1, 10, 99, 100, 10000, 99999, 100000, 1000011, i64::MAX] {
                let value = Usd::try_from(cents).unwrap();
                let mut display = String::new();
                let mut typed = String::new();
                for c in value.to_string().replace(',', "").chars() {
                    typed.push(c);
                    let raw = format!("{display}{c}");
                    let (next, pos) = change(&display, &raw, raw.len(), Edit::InsertDigitOrPoint);
                    assert_eq!(pos, next.len());
                    assert!(next.parse::<Usd>().ok() == typed.parse().ok());
                    display = next;
                }
                assert_eq!(display, value.to_string());
            }
        }

        #[test]
        fn only_reflow_existing_grouping() {
            assert_eq!(
                change("1,000", "1,0000", 6, Edit::InsertDigitOrPoint),
                ("10,000".into(), 6)
            );
            assert_eq!(
                change("1,000", "1,23", 4, Edit::Replace),
                ("1,23".into(), 4)
            );
            assert_eq!(change("1,23", "1,2", 3, Edit::Backspace), ("1,2".into(), 3));
            assert_eq!(
                change("10,000", "10000", 2, Edit::Backspace),
                ("10,000".into(), 2)
            );
            assert_eq!(
                change("10,000", "10000", 2, Edit::Delete),
                ("10,000".into(), 3)
            );
        }
    }
}
