//! Typed input for single fields and nested drafts. The command owns the draft, so restoring it also restores
//! its phase. Only the codec knows what a complete value looks like.
use crate::fsm::{Finite, Parallel, Region, Step};
use std::{fmt::Display, str::FromStr};

pub trait Codec: FromStr + Display + Eq {
    fn incomplete(text: &str) -> bool {
        text.is_empty()
    }
    /// Native-only synthetic witnesses. No customer data goes into the graph.
    #[cfg(not(target_arch = "wasm32"))]
    const EXAMPLES: &'static [(&'static str, Phase)];
}

/// How a stored value reads as text and back. One pair for every screen.
pub trait Text: Sized {
    fn read(text: &str) -> Result<Self, &'static str>;
    fn show(&self) -> String;
}

impl Codec for String {
    // Text is already decoded. Its action owns trimming and requiredness.
    #[cfg(not(target_arch = "wasm32"))]
    const EXAMPLES: &'static [(&'static str, Phase)] = &[];
}

#[derive(Clone, Copy, PartialEq, Eq, Finite, Debug)]
pub enum Phase {
    Incomplete,
    Invalid,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq, Finite)]
enum Event {
    Partial,
    Malformed,
    Decoded,
    Emit,
}

impl Region<Event> for Phase {
    fn react(self, event: Event) -> Step<Self> {
        use {Event::*, Phase::*, Step::*};
        match event {
            Partial => To(Incomplete),
            Malformed => To(Invalid),
            Decoded => To(Ready),
            Emit if self == Ready => To(self),
            Emit => Refuse,
        }
    }
}

/// Preserve the entered text, even when the value cannot be emitted. Replace
/// the whole draft on edit so the text and decoded value cannot diverge.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft<T> {
    text: String,
    phase: Phase,
    value: Option<T>,
}

impl<T> AsRef<str> for Draft<T> {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl<T: Codec> From<String> for Draft<T> {
    fn from(text: String) -> Self {
        let parsed = text.parse::<T>();
        let event = match &parsed {
            Ok(_) => Event::Decoded,
            Err(_) if T::incomplete(&text) => Event::Partial,
            Err(_) => Event::Malformed,
        };
        // Replacing the text supersedes the old phase, including after a bad paste.
        let (phase,) = (Phase::Incomplete,)
            .step(event)
            .expect("edits never refuse text");
        Self {
            text,
            phase,
            value: parsed.ok(),
        }
    }
}

impl<T: Codec> Default for Draft<T> {
    fn default() -> Self {
        Self::read("")
    }
}

impl<T: Codec> Draft<T> {
    pub fn from_value(value: T) -> Self {
        Self {
            text: value.to_string(),
            phase: Phase::Ready,
            value: Some(value),
        }
    }

    pub fn read(text: &str) -> Self {
        Self::from(text.to_owned())
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn emit(self) -> Option<T> {
        (self.phase,).step(Event::Emit)?;
        self.value
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn proof() -> Result<crate::fsm::Report, String> {
    use {Event::*, Phase::*};
    crate::fsm::Proof::new("Typed input", (Incomplete,))
        .law(
            "An unfinished edit withdraws the value",
            Partial,
            (),
            Incomplete,
        )
        .law(
            "A malformed edit withdraws the value",
            Malformed,
            (),
            Invalid,
        )
        .law(
            "A correction replaces the previous draft",
            Decoded,
            (),
            Ready,
        )
        .law(
            "Only a decoded value reaches the action",
            Emit,
            Ready,
            Ready,
        )
        .check()
}

#[cfg(not(target_arch = "wasm32"))]
mod verify;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use verify::verify;
#[cfg(not(target_arch = "wasm32"))]
pub use verify::{Evidence, probe};

#[cfg(not(target_arch = "wasm32"))]
mod trace;
#[cfg(not(target_arch = "wasm32"))]
pub use trace::Trace;
