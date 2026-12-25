//! A standard edit's Save decision, shared by native inspection and WASM.
//! Delivery and confirmation are independent machines.
use crate::fsm::{Finite, Region, Step};
use serde::Serialize;
use std::marker::PhantomData;

/// Whether a form submits edits only or can confirm its current answer.
/// Both require a fresh binding and a successful domain proposal.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Submit {
    Changed,
    Current,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Finite, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Clean,
    Invalid,
    Ready,
    Blocked,
}
#[derive(Clone, Copy, PartialEq, Eq, Finite)]
enum Event {
    Reset,
    Reject,
    Validate,
    Block,
    Submit,
}
impl Region<Event> for Phase {
    fn react(self, event: Event) -> Step<Self> {
        use Event::*;
        match event {
            Reset => Step::To(Self::Clean),
            Reject => Step::To(Self::Invalid),
            Validate => Step::To(Self::Ready),
            Block => Step::To(Self::Blocked),
            Submit if self == Self::Ready => Step::To(Self::Blocked),
            Submit => Step::Refuse,
        }
    }
}
impl Phase {
    /// Reproject on every edit, grant change or delivery. Never cache permission.
    pub fn resolve(available: bool, changed: bool, refused: bool) -> Self {
        let event = match (available, changed, refused) {
            (false, _, _) => Event::Block,
            (_, false, _) => Event::Reset,
            (_, _, true) => Event::Reject,
            _ => Event::Validate,
        };
        let Step::To(next) = Self::Clean.react(event) else {
            unreachable!()
        };
        next
    }
    pub fn can_submit(self) -> bool {
        matches!(self.react(Event::Submit), Step::To(Self::Blocked))
    }
}
/// The standard editor exposes one decision to its label, controls and console.
/// A change can leave the editor only when the same evaluation returned Ready.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Decision {
    pub phase: Phase,
    pub hint: Option<&'static str>,
}

impl Decision {
    #[cfg(target_arch = "wasm32")]
    pub(crate) const BLOCKED: Self = Self {
        phase: Phase::Blocked,
        hint: None,
    };

    pub(crate) fn assess<C, R>(
        submit: Submit,
        available: bool,
        changed: bool,
        proposal: Result<C, R>,
        explain: fn(&R) -> &'static str,
    ) -> (Self, Option<C>) {
        let candidate = changed || submit == Submit::Current;
        let phase = Phase::resolve(available, candidate, proposal.is_err());
        let hint = if candidate {
            proposal.as_ref().err().map(explain)
        } else {
            None
        };
        let change = proposal.ok().filter(|_| phase.can_submit());
        (Self { phase, hint }, change)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn proof() -> Result<crate::fsm::Report, String> {
    use Event::{Block, Reject, Reset, Validate};
    use Phase::*;
    // Exercise the production decision, including a valid but stale answer.
    for submit in [Submit::Changed, Submit::Current] {
        for available in [false, true] {
            for changed in [false, true] {
                for refused in [false, true] {
                    let (decision, change) = Decision::assess(
                        submit,
                        available,
                        changed,
                        if refused { Err(()) } else { Ok(1) },
                        |_| "refused",
                    );
                    let expected = match (available, submit, changed, refused) {
                        (false, _, _, _) => Blocked,
                        (_, Submit::Changed, false, _) => Clean,
                        (_, _, _, true) => Invalid,
                        (_, _, _, false) => Ready,
                    };
                    let hint =
                        (refused && (changed || submit == Submit::Current)).then_some("refused");
                    if decision.phase != expected
                        || change != (expected == Ready).then_some(1)
                        || decision.hint != hint
                    {
                        return Err(format!(
                            "Invalid {submit:?} decision {decision:?} for available={available}, changed={changed}, refused={refused}"
                        ));
                    }
                }
            }
        }
    }
    crate::fsm::Proof::new("Standard form", (Clean,))
        .law("An unchanged edit needs no write", Reset, (), Clean)
        .law("A refusal blocks Save", Reject, (), Invalid)
        .law(
            "An accepted edit or explicit confirmation enables Save",
            Validate,
            (),
            Ready,
        )
        .law(
            "Unavailable or pending delivery blocks Save",
            Block,
            (),
            Blocked,
        )
        .law(
            "Only a ready edit can start delivery",
            Event::Submit,
            Ready,
            Blocked,
        )
        .check()
}

#[derive(Clone, Copy, Serialize)]
pub struct Property {
    pub name: &'static str,
    pub label: &'static str,
    pub value: &'static str,
}

/// The selector and its displayed label come from one draft member.
pub struct Member<D, V> {
    pub property: Property,
    pub select: fn(&mut D) -> Option<&mut String>,
    marker: PhantomData<fn(D) -> V>,
}
impl<D, V> Copy for Member<D, V> {}
impl<D, V> Clone for Member<D, V> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<D, V> Member<D, V> {
    #[doc(hidden)]
    pub const fn new(property: Property, select: fn(&mut D) -> Option<&mut String>) -> Self {
        Self {
            property,
            select,
            marker: PhantomData,
        }
    }
}

pub trait FormFields {
    const PROPERTIES: &'static [Property];
    fn field(&mut self, name: &str) -> Option<&mut String>;
}
