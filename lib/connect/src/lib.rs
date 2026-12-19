//! Latest-request-wins for replaceable reads. Never use this to settle writes.
use c1::fsm::{Finite, Parallel, Region, Step};
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
mod script;
#[cfg(not(target_arch = "wasm32"))]
pub use script::bun;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Finite)]
pub enum Phase {
    Idle,
    Loading,
    Current,
    Refreshing,
    Stale,
    Unavailable,
}
#[derive(Clone, Copy, Eq, PartialEq, Finite)]
enum Event {
    Select,
    Refresh,
    Received,
    Failed,
    Late,
    Clear,
}

use {Event::*, Phase::*};
impl Region<Event> for Phase {
    fn react(self, event: Event) -> Step<Self> {
        Step::To(match (self, event) {
            (_, Select) => Loading,
            (Current | Refreshing | Stale, Refresh) => Refreshing,
            (Loading | Unavailable, Refresh) => Loading,
            (Loading | Refreshing, Received) => Current,
            (Loading, Failed) => Unavailable,
            (Refreshing, Failed) => Stale,
            (_, Late) => self,
            (_, Clear) => Idle,
            _ => return Step::Refuse,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn oracle() -> Result<c1::fsm::Report, String> {
    c1::fsm::Proof::new("Replaceable read", (Idle,))
        .law("A new key hides the old value", Select, (), Loading)
        .law("A late answer cannot change the phase", Late, (), ())
        .law("Leaving retires the read", Clear, (), Idle)
        .check()
}

/// A ticket belongs to one fetch. A second visit to the same key has a new identity.
pub struct Ticket(Arc<()>);
pub struct Read<K, V> {
    key: Option<K>,
    pending: Option<Arc<()>>,
    phase: Phase,
    value: Option<V>,
}
impl<K, V> Default for Read<K, V> {
    fn default() -> Self {
        Self {
            key: None,
            pending: None,
            phase: Idle,
            value: None,
        }
    }
}
impl<K: Eq, V> Read<K, V> {
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn value(&self) -> Option<&V> {
        self.value.as_ref()
    }
    fn advance(&mut self, event: Event) {
        self.phase = (self.phase,).step(event).expect("valid read transition").0;
        if matches!(self.phase, Idle | Loading | Unavailable) {
            self.value = None
        }
    }
    pub fn begin(&mut self, key: K) -> Ticket {
        let same = self.key.as_ref() == Some(&key);
        self.key = Some(key);
        self.advance(if same { Refresh } else { Select });
        let token = Arc::new(());
        self.pending = Some(token.clone());
        Ticket(token)
    }
    /// None means the provider could not produce a valid response.
    pub fn finish(&mut self, ticket: Ticket, result: Option<V>) {
        if !self
            .pending
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &ticket.0))
        {
            self.advance(Late);
            return;
        }
        self.pending = None;
        if let Some(value) = result {
            self.advance(Received);
            self.value = Some(value);
        } else {
            self.advance(Failed);
        }
    }
    pub fn clear(&mut self) {
        self.key = None;
        self.pending = None;
        self.advance(Clear);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visits_and_refreshes_do_not_share_tickets() {
        oracle().unwrap();
        let mut read = Read::default();
        let first = read.begin("A");
        let other = read.begin("B");
        let current = read.begin("A");
        read.finish(first, Some(1));
        read.finish(other, None);
        assert_eq!((read.phase(), read.value()), (Loading, None));
        read.finish(current, Some(3));
        let old = read.begin("A");
        let new = read.begin("A");
        read.finish(new, None);
        read.finish(old, Some(4));
        assert_eq!((read.phase(), read.value()), (Stale, Some(&3)));
        let changed = read.begin("B");
        assert_eq!(read.value(), None);
        read.finish(changed, None);
        assert_eq!(read.phase(), Unavailable);
        let last = read.begin("B");
        read.clear();
        read.finish(last, Some(4));
        assert_eq!((read.phase(), read.value()), (Idle, None));
    }
}
