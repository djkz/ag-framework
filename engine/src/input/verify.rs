use super::*;
use crate::{Operation, Resource};
use serde::Serialize;

/// Check the real codec, separately from the proof over finite phases.
pub(crate) fn verify<T: Codec + 'static>() -> Result<(), String> {
    // Identity input has no partial parse or error branch.
    if std::any::TypeId::of::<T>() == std::any::TypeId::of::<String>() {
        return Ok(());
    }
    let mut seen = Vec::new();
    for (i, &(text, expected)) in T::EXAMPLES.iter().enumerate() {
        let draft = Draft::<T>::read(text);
        if draft.phase != expected {
            return Err(format!(
                "example {i}: expected {expected:?}, got {:?}",
                draft.phase
            ));
        }
        seen.push(expected);
        match draft.emit() {
            None if expected != Phase::Ready => (),
            Some(value) if expected == Phase::Ready => {
                let rendered = value.to_string();
                if Draft::<T>::read(&rendered).emit().as_ref() != Some(&value) {
                    return Err(format!(
                        "example {i}: decode(encode(value)) changed the value"
                    ));
                }
            }
            _ => return Err(format!("example {i}: unexpected output for {expected:?}")),
        }
    }
    for phase in Phase::ALL {
        if !seen.contains(phase) {
            return Err(format!("missing {phase:?} input example"));
        }
    }
    Ok(())
}

#[derive(Serialize, Default)]
pub struct Evidence {
    pub refused: usize,
    pub accepted: usize,
    pub blocked: usize,
}

/// Generated accessors change only the edited property. A policy or a stronger
/// domain rule may block a valid value. No rule may accept an undecodable one.
#[doc(hidden)]
pub fn probe<M: Resource, A: Operation<M> + Clone, T: Codec>(
    model: &M,
    initial: &A,
    edit: fn(&mut A) -> &mut String,
    output: fn(&A::Change) -> &T,
) -> Result<Option<Evidence>, String> {
    if T::EXAMPLES.is_empty() {
        return Ok(None);
    }
    let mut evidence = Evidence::default();
    for (i, &(raw, phase)) in T::EXAMPLES.iter().enumerate() {
        let mut command = initial.clone();
        *edit(&mut command) = raw.to_owned();
        match command.bind().propose(model) {
            Err(_) if phase == Phase::Ready => evidence.blocked += 1,
            Err(_) => evidence.refused += 1,
            Ok(_) if phase != Phase::Ready => {
                return Err(format!("example {i}: action accepted {phase:?} input"));
            }
            Ok(change) => {
                if Draft::<T>::read(raw).emit().as_ref() != Some(output(&change)) {
                    return Err(format!("example {i}: action changed the decoded value"));
                }
                evidence.accepted += 1;
            }
        }
    }
    Ok(Some(evidence))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phase::*;
    use chrono::{DateTime, FixedOffset, NaiveDate};

    // A calendar day and an instant have different output schemas. No clock or
    // local time zone is needed to test the handoff.
    impl Codec for NaiveDate {
        fn incomplete(text: &str) -> bool {
            text.is_empty() || text.ends_with('-')
        }
        const EXAMPLES: &'static [(&'static str, Phase)] = &[
            ("2024-02-", Incomplete),
            ("2023-02-29", Invalid),
            ("2024-02-29", Ready),
        ];
    }
    impl Codec for DateTime<FixedOffset> {
        const EXAMPLES: &'static [(&'static str, Phase)] = &[
            ("", Incomplete),
            ("2024-11-03T01:30:00", Invalid),
            ("2024-11-03T01:30:00-05:00", Ready),
            ("2024-11-03T01:30:00-06:00", Ready),
        ];
    }

    #[test]
    fn calendar_day_and_offset_date_time_are_distinct() {
        verify::<NaiveDate>().unwrap();
        verify::<DateTime<FixedOffset>>().unwrap();
        let instant = |text| Draft::<DateTime<FixedOffset>>::read(text).emit().unwrap();
        let first = instant("2024-11-03T01:30:00-05:00");
        let second = instant("2024-11-03T01:30:00-06:00");
        assert_eq!((second - first).num_hours(), 1);
    }
}
