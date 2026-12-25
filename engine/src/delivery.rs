//! Single-flight delivery. The outbox carries data. These finite states
//! govern admission, including replies for the wrong in-flight request.
#[cfg(not(target_arch = "wasm32"))]
use crate::fsm;
use crate::fsm::{Finite, Region, Step};

#[derive(Clone, Copy, PartialEq, Eq, Finite, serde::Deserialize)]
pub enum Sender {
    Idle,
    Sending,
    Uncertain,
}
#[derive(Clone, Copy, PartialEq, Eq, Finite, serde::Deserialize)]
pub enum Delivery {
    Begin,
    Retry,
    Reply,
    Lost,
    Stale,
}
impl Region<Delivery> for Sender {
    fn react(self, event: Delivery) -> Step<Self> {
        use {Delivery::*, Sender::*, Step::*};
        match (self, event) {
            (Idle, Begin) | (Uncertain, Retry) => To(Sending),
            (Sending, Lost) => To(Uncertain),
            (Sending, Reply) => To(Idle),
            (_, Stale) => To(self),
            _ => Refuse,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn proof() -> Result<fsm::Report, String> {
    use {Delivery::*, Sender::*};
    fsm::Proof::new("Delivery", (Idle,))
        .law("One request at a time", Begin, Idle, Sending)
        .law("Only a lost answer allows retry", Retry, Uncertain, Sending)
        .law(
            "Missing or mismatched answer keeps the request",
            Lost,
            Sending,
            Uncertain,
        )
        .law("Matching answer settles the request", Reply, Sending, Idle)
        .law("A late callback changes nothing", Stale, (), ())
        .check()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Settlement {
    Stale,
    Matched,
    Uncertain,
}
