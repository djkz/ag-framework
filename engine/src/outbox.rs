//! Every edit from the click until the stream shows it, in one ordered list.
//! What the screen shows, what is sent next and what survives a reload are all
//! read from this list, so they cannot disagree. No browser API in here.
use crate::{
    At, Dispatch, Intent, Observation, RequestId, Resident, Screen,
    delivery::{Delivery, Sender, Settlement},
    fsm::Parallel,
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Reactive lifecycle state of a direct one-shot command submitted via `Controls::submit_command`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubmissionState {
    Pending,
    Applied(Option<Uuid>),
    Refused(String),
}

pub const COMMITTED_DIFFERS_REASON: &str =
    "Committed, but the record differs. Review before retrying.";

/// One edit the server has not answered. This is what a reload restores.
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry<C> {
    pub id: RequestId,
    pub(crate) command: At<C>,
    /// Where it was made, for an edit already on screen with its editor closed.
    /// None belongs to a form or confirmation that waits for the answer.
    pub route: Option<String>,
    /// True only for commands submitted via `Controls::submit_command`.
    #[serde(default)]
    pub(crate) direct: bool,
    /// Earlier edits it was built on. A row they predicted has a version the
    /// server never issued, so this edit cannot outlive their refusal.
    needs: Vec<RequestId>,
    /// The value it was made over, as an edit back to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    over: Option<At<C>>,
}
impl<C> Entry<C> {
    pub fn command(&self) -> &C {
        &self.command.command
    }
}

struct Item<M: Screen> {
    entry: Entry<M::Command>,
    change: Option<Arc<M::Change>>,
    /// Committed, as this version of its row.
    answer: Option<Option<i32>>,
}

/// Entry and proposed change extracted when a waiting or direct submission commits.
pub type Committed<M> = (
    Entry<<M as crate::Resource>::Command>,
    Option<<M as crate::Resource>::Change>,
);

/// What a refusal leaves behind.
pub struct Refused<C> {
    /// The refused edit. None when a newer edit of the same value stands.
    pub entry: Option<Entry<C>>,
    /// Edits that depended on it, in the order they were made. Never sent.
    pub dropped: Vec<Entry<C>>,
}

pub struct Outbox<M: Screen> {
    base: Option<Resident<M>>,
    items: Vec<Item<M>>,
    sender: Sender,
}
#[cfg(not(target_arch = "wasm32"))]
impl<M: Screen> Clone for Outbox<M> {
    fn clone(&self) -> Self {
        Self {
            base: self.base.clone(),
            sender: self.sender,
            items: self
                .items
                .iter()
                .map(|i| Item {
                    entry: i.entry.clone(),
                    change: i.change.clone(),
                    answer: i.answer,
                })
                .collect(),
        }
    }
}
impl<M: Screen> Default for Outbox<M> {
    fn default() -> Self {
        Self {
            base: None,
            items: vec![],
            sender: Sender::Idle,
        }
    }
}

/// The same value: one command, one row, one part of it.
pub fn same_slot<M: crate::Resource, C: Dispatch<M>>(a: &C, b: &C) -> bool {
    a.name() == b.name() && a.part() == b.part() && a.action().subject() == b.action().subject()
}
/// The rule's answer over one model, and the model once it commits.
pub fn decide<M: Screen>(
    model: &M,
    command: &M::Command,
) -> Result<(M::Change, Option<M>), M::Refusal> {
    let change = command.action().propose(model)?;
    let next = M::Command::predict(&change, model);
    Ok((change, next))
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl<M: Screen> Outbox<M> {
    pub(crate) fn base(&self) -> Option<&Resident<M>> {
        self.base.as_ref()
    }
    /// The stream is the only writer of confirmed rows. Losing them keeps the
    /// edits. They return to the screen with the next snapshot.
    pub(crate) fn confirm(&mut self, base: Option<Resident<M>>) -> bool {
        if self.base == base {
            return false;
        }
        self.base = base;
        self.settle_landed();
        self.restate();
        true
    }
    // A reload restores requests, not what they would change.
    fn restate(&mut self) {
        for at in 0..self.items.len() {
            if self.items[at].change.is_none() {
                self.items[at].change = self.proposal(at).map(Arc::new);
            }
        }
    }
    fn proposal(&self, at: usize) -> Option<M::Change> {
        let command = &self.items[at].entry.command;
        let before = self.replay(at, None)?;
        Some(decide(before.resolve(command)?, &command.command).ok()?.0)
    }
    /// Confirmed rows with the first `upto` edits run again on top. One that
    /// no longer applies changes nothing.
    fn replay(&self, upto: usize, without: Option<RequestId>) -> Option<Resident<M>> {
        let mut next = self.base.clone()?;
        if let Resident::One(desk) = &mut next {
            for item in &self.items[..upto] {
                if item.entry.route.is_some()
                    && Some(item.entry.id) != without
                    && let Ok((_, Some(model))) = decide(&desk.model, item.entry.command())
                {
                    desk.model = model;
                }
            }
        }
        Some(next)
    }
    pub(crate) fn shown(&self) -> Option<Resident<M>> {
        self.replay(self.items.len(), None)
    }
    // An answered edit stays on top until the stream carries the version it
    // wrote. Comparing values instead would mistake a value put back for one
    // that never arrived.
    fn settle_landed(&mut self) {
        let Some(Resident::One(desk)) = &self.base else {
            return;
        };
        self.items
            .retain(|item| match (&item.answer, &item.change) {
                (None, _) => true,
                (Some(Some(version)), Some(change)) => {
                    !M::Command::reached(change, &desk.model, *version)
                }
                _ => false,
            });
    }
    fn needs(&self, at: usize, command: &At<M::Command>) -> Vec<RequestId> {
        let valid = |without| {
            self.replay(at, without)
                .as_ref()
                .and_then(|r| r.resolve(command))
                .is_some_and(|m| decide(m, &command.command).is_ok())
        };
        if !valid(None) {
            return vec![];
        }
        self.items[..at]
            .iter()
            .filter(|i| i.answer.is_none() && i.entry.route.is_some())
            .map(|i| i.entry.id)
            .filter(|id| !valid(Some(*id)))
            .collect()
    }
    /// With a route the edit is shown at once, if its rule accepts it here and
    /// its result can be predicted. Otherwise its form waits for the answer.
    pub(crate) fn submit(
        &mut self,
        command: At<M::Command>,
        route: Option<String>,
        direct: bool,
    ) -> Result<&Entry<M::Command>, M::Refusal> {
        let end = self.items.len();
        let seen = self.replay(end, None);
        let model = seen.as_ref().and_then(|r| r.resolve(&command));
        let decision = model.map(|m| decide(m, &command.command));
        let over = model
            .and_then(|m| command.command.rebase(m))
            .map(|(now, _)| At {
                target: command.target,
                command: now,
            });
        let (change, predicted) = match decision {
            Some(Ok((change, next))) => (Some(change), next.is_some()),
            Some(Err(reason)) if route.is_some() => return Err(reason),
            _ => (None, false),
        };
        let needs = self.needs(end, &command);
        self.items.push(Item {
            entry: Entry {
                id: RequestId::fresh(),
                command,
                route: if direct {
                    None
                } else {
                    route.filter(|_| predicted)
                },
                direct,
                needs,
                over,
            },
            change: change.map(Arc::new),
            answer: None,
        });
        Ok(&self.items[end].entry)
    }
    /// Nothing was sent, or the answer ended it.
    pub(crate) fn withdraw(&mut self, id: RequestId) -> Option<Entry<M::Command>> {
        let at = self.items.iter().position(|i| i.entry.id == id)?;
        Some(self.items.remove(at).entry)
    }

    pub(crate) fn sender(&self) -> Sender {
        self.sender
    }
    fn unanswered(&self) -> impl Iterator<Item = &Entry<M::Command>> {
        self.items
            .iter()
            .filter(|i| i.answer.is_none())
            .map(|i| &i.entry)
    }
    /// The request being sent, or next in line.
    pub(crate) fn head(&self) -> Option<&Entry<M::Command>> {
        self.unanswered().next()
    }
    /// A form or confirmation that waits for its answer.
    pub(crate) fn waiting(
        &self,
        mut matches: impl FnMut(&M::Command) -> bool,
    ) -> Option<&Entry<M::Command>> {
        self.unanswered()
            .find(|e| e.route.is_none() && matches(e.command()))
    }
    pub(crate) fn begin(&mut self) -> Option<Intent<At<M::Command>>> {
        self.start(Delivery::Begin)
    }
    pub(crate) fn retry(&mut self) -> Option<Intent<At<M::Command>>> {
        self.start(Delivery::Retry)
    }
    fn start(&mut self, event: Delivery) -> Option<Intent<At<M::Command>>> {
        let head = self.head()?;
        let intent = Intent {
            id: head.id,
            command: head.command.clone(),
        };
        let (next @ Sender::Sending,) = (self.sender,).step(event)? else {
            return None;
        };
        self.sender = next;
        Some(intent)
    }
    /// Only the request in flight can be answered, and only by its own answer.
    pub(crate) fn settle(&mut self, sent: RequestId, reply: Option<RequestId>) -> Settlement {
        if self.sender != Sender::Sending || self.head().is_none_or(|e| e.id != sent) {
            return Settlement::Stale;
        }
        let (event, outcome) = if reply == Some(sent) {
            (Delivery::Reply, Settlement::Matched)
        } else {
            (Delivery::Lost, Settlement::Uncertain)
        };
        let Some((next,)) = (self.sender,).step(event) else {
            return Settlement::Stale;
        };
        self.sender = next;
        outcome
    }
    /// Returns the entry and original proposed change of a route-less submission
    /// (form or direct command), which reconciles against confirmed stream state.
    pub(crate) fn committed(
        &mut self,
        id: RequestId,
        version: Option<i32>,
    ) -> Option<Committed<M>> {
        let at = self.items.iter().position(|i| i.entry.id == id)?;
        if self.items[at].entry.route.is_none() {
            let item = self.items.remove(at);
            let mut change = item.change.and_then(|arc| Arc::try_unwrap(arc).ok());
            if let (Some(c), Some(v)) = (change.as_mut(), version) {
                M::Command::wrote(c, v);
            }
            return Some((item.entry, change));
        }
        self.items[at].answer = Some(version);
        self.settle_landed();
        None
    }
    /// Take back a refused edit and every edit built on it. If nobody else
    /// changed the row, a later edit of the same value moves onto it instead.
    pub(crate) fn refused(&mut self, id: RequestId, overtaken: bool) -> Refused<M::Command> {
        let Some(at) = self.items.iter().position(|i| i.entry.id == id) else {
            return Refused {
                entry: None,
                dropped: vec![],
            };
        };
        let refused = self.items.remove(at).entry;
        // The value it was made over must still be there. Otherwise a later
        // edit would land on a colleague's value nobody here has seen.
        let unmoved = !overtaken
            && self
                .replay(at, None)
                .as_ref()
                .and_then(|r| r.resolve(&refused.command))
                .is_some_and(|m| decide(m, refused.command()).is_ok());
        let (mut gone, mut dropped, mut stands) = (vec![id], vec![], false);
        let mut at = at;
        while at < self.items.len() {
            let entry = &self.items[at].entry;
            if !entry.needs.iter().any(|n| gone.contains(n)) {
                at += 1;
                continue;
            }
            let same = same_slot(entry.command(), refused.command());
            // A later edit of another value was made over that value, so it is
            // the one that has to be there still.
            let still = unmoved && (same || self.untouched(at));
            let moved = (still && entry.route.is_some())
                .then(|| self.rebased(at))
                .flatten();
            match moved {
                // Back to the value that is already there. Nothing to send.
                Some(None) => {
                    gone.push(self.items.remove(at).entry.id);
                    stands |= same;
                }
                Some(Some(command)) => {
                    let needs = self.needs(at, &command);
                    let entry = &mut self.items[at].entry;
                    (entry.command, entry.needs) = (command, needs);
                    stands |= same;
                    at += 1;
                }
                None => {
                    let entry = self.items.remove(at).entry;
                    gone.push(entry.id);
                    dropped.push(entry);
                }
            }
        }
        Refused {
            entry: (!stands).then_some(refused),
            dropped,
        }
    }
    /// The value this edit was made over is the one on screen before it.
    fn untouched(&self, at: usize) -> bool {
        let before = self.replay(at, None);
        self.items[at].entry.over.as_ref().is_some_and(|over| {
            before
                .as_ref()
                .and_then(|r| r.resolve(over))
                .and_then(|m| over.command.rebase(m))
                .is_some_and(|(now, then)| now == then)
        })
    }
    fn rebased(&self, at: usize) -> Option<Option<At<M::Command>>> {
        let before = self.replay(at, None)?;
        let entry = &self.items[at].entry;
        let model = before.resolve(&entry.command)?;
        let (now, mine) = entry.command().rebase(model)?;
        if now == mine {
            return Some(None);
        }
        decide(model, &mine).ok()?.1?;
        Some(Some(At {
            target: entry.command.target,
            command: mine,
        }))
    }

    /// In order, everything the server has not answered that is safe to persist
    /// across reloads. Commands marked `is_secret()` stay strictly in memory.
    pub(crate) fn journal(&self) -> Vec<&Entry<M::Command>> {
        self.unanswered()
            .filter(|e| !e.command().is_secret())
            .collect()
    }
    /// The first may have been committed before the reload. It is asked again
    /// under the same ID.
    pub(crate) fn restore(entries: Vec<Entry<M::Command>>) -> Self {
        Self {
            sender: if entries.is_empty() {
                Sender::Idle
            } else {
                Sender::Uncertain
            },
            items: entries
                .into_iter()
                .map(|entry| Item {
                    entry,
                    change: None,
                    answer: None,
                })
                .collect(),
            base: None,
        }
    }
}

/// Drive the list without a browser. For tests of an application's own rules.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
impl<M: Screen> Outbox<M> {
    pub fn stream(&mut self, target: uuid::Uuid, model: Option<M>) {
        self.confirm(model.map(|model| Resident::One(crate::Workspace { target, model })));
    }
    pub fn screen(&self) -> Option<M> {
        match self.shown()? {
            Resident::One(desk) => Some(desk.model),
            Resident::Collection(_) => None,
        }
    }
    pub fn click(
        &mut self,
        target: uuid::Uuid,
        command: M::Command,
        waits: bool,
    ) -> Result<RequestId, M::Refusal> {
        self.submit(At { target, command }, (!waits).then(String::new), false)
            .map(|e| e.id)
    }
    pub fn click_direct(
        &mut self,
        target: uuid::Uuid,
        command: M::Command,
    ) -> Result<RequestId, M::Refusal> {
        self.submit(At { target, command }, None, true)
            .map(|e| e.id)
    }
    /// Commit a direct or waiting request and return its extracted `(Entry, Option<Change>)`.
    pub fn commit_direct(&mut self, id: RequestId, version: Option<i32>) -> Option<Committed<M>> {
        if self.settle(id, Some(id)) == Settlement::Matched {
            self.committed(id, version)
        } else {
            None
        }
    }
    /// The next request on the wire, new or repeated.
    pub fn send(&mut self) -> Option<(RequestId, M::Command)> {
        let sent = match self.sender {
            Sender::Idle => self.begin(),
            Sender::Uncertain => self.retry(),
            Sender::Sending => None,
        }?;
        Some((sent.id, sent.command.command))
    }
    pub fn lose(&mut self, id: RequestId) {
        self.settle(id, None);
    }
    pub fn commit(&mut self, id: RequestId, version: Option<i32>) {
        if self.settle(id, Some(id)) == Settlement::Matched {
            self.committed(id, version);
        }
    }
    /// What a reply for `reply` does to the request `sent`.
    pub fn answer(&mut self, sent: RequestId, reply: RequestId) -> Settlement {
        self.settle(sent, Some(reply))
    }
    pub fn refuse(&mut self, id: RequestId, overtaken: bool) -> Refused<M::Command> {
        assert!(self.settle(id, Some(id)) == Settlement::Matched);
        self.refused(id, overtaken)
    }
    pub fn reload(&mut self) {
        let saved = serde_json::to_string(&self.journal()).unwrap();
        *self = Self::restore(serde_json::from_str(&saved).unwrap());
    }
    pub fn confirmed(&self) -> Option<M> {
        match self.base.clone()? {
            Resident::One(desk) => Some(desk.model),
            Resident::Collection(_) => None,
        }
    }
    /// Everything that decides what happens next, apart from the confirmed rows.
    pub fn fingerprint(&self) -> String {
        let items = self.items.iter().map(|i| (&i.entry, i.answer));
        let sender = match self.sender {
            Sender::Idle => 0,
            Sender::Sending => 1,
            Sender::Uncertain => 2,
        };
        serde_json::to_string(&(sender, items.collect::<Vec<_>>())).unwrap()
    }
    pub fn idle(&self) -> bool {
        self.items.is_empty()
    }
}

struct PendingObservation<M: Screen> {
    id: Uuid,
    change: M::Change,
    receipt: Uuid,
}

/// Pure memory-only tracker for direct one-shot submissions (`Controls::submit_command`).
/// Reconciles committed direct changes against confirmed `Outbox::base` via `Command::observe`
/// in either order (commit-before-SSE or SSE-before-commit), records terminal refusals
/// (including dropped direct dependents), and clears on session reset.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) struct DirectTracker<M: Screen> {
    states: BTreeMap<Uuid, SubmissionState>,
    waiting: Vec<PendingObservation<M>>,
}

impl<M: Screen> Default for DirectTracker<M> {
    fn default() -> Self {
        Self {
            states: BTreeMap::new(),
            waiting: Vec::new(),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl<M: Screen> DirectTracker<M> {
    pub(crate) fn register_pending(&mut self, id: Uuid) {
        self.states.insert(id, SubmissionState::Pending);
    }

    pub(crate) fn restore_entries(&mut self, entries: &[Entry<M::Command>]) {
        for entry in entries {
            if entry.direct {
                self.states.insert(entry.id.0, SubmissionState::Pending);
            }
        }
    }

    /// Record a matched server `Committed` reply for a direct submission.
    /// Returns `true` when the change is still awaiting confirmed stream visibility.
    pub(crate) fn on_committed(
        &mut self,
        id: Uuid,
        change: Option<M::Change>,
        receipt: Uuid,
        base: Option<&Resident<M>>,
    ) -> bool {
        self.waiting.retain(|w| w.id != id);
        let Some(change) = change else {
            self.states.insert(
                id,
                SubmissionState::Refused(format!(
                    "Committed (receipt {receipt}), but the record differs. Review before retrying."
                )),
            );
            return false;
        };
        if let Some(Resident::One(desk)) = base {
            match M::Command::observe(&change, &desk.model, receipt) {
                Observation::Applied => {
                    self.states
                        .insert(id, SubmissionState::Applied(Some(receipt)));
                    return false;
                }
                Observation::Mismatch | Observation::Superseded => {
                    self.states.insert(
                        id,
                        SubmissionState::Refused(COMMITTED_DIFFERS_REASON.into()),
                    );
                    return false;
                }
                Observation::Waiting => {}
            }
        }
        self.states.insert(id, SubmissionState::Pending);
        self.waiting.push(PendingObservation {
            id,
            change,
            receipt,
        });
        true
    }

    /// Re-run `Command::observe` for all committed direct changes waiting on SSE.
    /// Returns `true` when any tracked submission transitioned to a terminal state.
    pub(crate) fn reconcile(&mut self, base: Option<&Resident<M>>) -> bool {
        let Some(Resident::One(desk)) = base else {
            return false;
        };
        let mut changed = false;
        let mut remaining = Vec::with_capacity(self.waiting.len());
        for pending in self.waiting.drain(..) {
            match M::Command::observe(&pending.change, &desk.model, pending.receipt) {
                Observation::Applied => {
                    self.states
                        .insert(pending.id, SubmissionState::Applied(Some(pending.receipt)));
                    changed = true;
                }
                Observation::Mismatch | Observation::Superseded => {
                    self.states.insert(
                        pending.id,
                        SubmissionState::Refused(COMMITTED_DIFFERS_REASON.into()),
                    );
                    changed = true;
                }
                Observation::Waiting => remaining.push(pending),
            }
        }
        self.waiting = remaining;
        changed
    }

    pub(crate) fn on_refused(&mut self, id: Uuid, reason: &str) {
        self.waiting.retain(|w| w.id != id);
        self.states
            .insert(id, SubmissionState::Refused(reason.to_owned()));
    }

    /// Dismiss a terminal (`Applied` or `Refused`) entry. Pending entries stay tracked.
    pub(crate) fn dismiss(&mut self, id: Uuid) -> bool {
        if matches!(
            self.states.get(&id),
            Some(SubmissionState::Applied(_) | SubmissionState::Refused(_))
        ) {
            self.states.remove(&id);
            true
        } else {
            false
        }
    }

    pub(crate) fn clear(&mut self) {
        self.states.clear();
        self.waiting.clear();
    }

    #[cfg(test)]
    pub(crate) fn get(&self, id: Uuid) -> Option<SubmissionState> {
        self.states.get(&id).cloned()
    }

    pub(crate) fn states(&self) -> &BTreeMap<Uuid, SubmissionState> {
        &self.states
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod direct_tracker_tests {
    use super::*;
    use crate::{Action, Effect, Keyed, Operation, Page, Permissions, Policy, Resource, Rows};

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Atom {
        Read,
        Order,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Refusal {
        Denied,
        Bad,
    }
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(transparent)]
    struct OrderId(Uuid);
    impl From<Uuid> for OrderId {
        fn from(id: Uuid) -> Self {
            Self(id)
        }
    }
    impl From<OrderId> for Uuid {
        fn from(id: OrderId) -> Self {
            id.0
        }
    }
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Keyed)]
    struct OrderRow {
        id: OrderId,
        total: i64,
    }
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct PlaceOrder {
        total: i64,
    }
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    struct PlaceOrderChange {
        total: i64,
    }
    #[derive(Serialize)]
    struct DummySteps;
    impl crate::pg::Statements for DummySteps {
        type Inputs = ();
        fn declarations() -> Vec<crate::pg::Declaration> {
            vec![]
        }
        fn step(&self) -> &'static str {
            ""
        }
        fn pg_params(
            &self,
        ) -> Result<std::collections::BTreeMap<&'static str, crate::pg::PgValue>, crate::pg::Error>
        {
            Ok(Default::default())
        }
    }
    impl crate::pg::Persist<Book> for PlaceOrderChange {
        type Steps = DummySteps;
        async fn persist(
            self,
            _grant: crate::pg::Grant<'_, '_, Book, Self>,
        ) -> Result<crate::pg::Write<Refusal, OrderId>, crate::pg::Error> {
            Ok(crate::pg::Write::Applied(OrderId(Uuid::nil())))
        }
    }
    impl Effect<Book> for PlaceOrderChange {
        type Row = OrderRow;
        fn observe(&self, model: &Book, receipt: OrderId) -> Observation {
            match model.orders.get(receipt) {
                Some(row) if row.total == self.total => Observation::Applied,
                Some(_) => Observation::Mismatch,
                None => Observation::Waiting,
            }
        }
    }
    impl Operation<Book> for PlaceOrder {
        type Change = PlaceOrderChange;
        fn bind(&self) -> Action<'_, Book, PlaceOrderChange> {
            Action::create("PlaceOrder", Policy::Whole(&[Atom::Order]), || {
                if self.total <= 0 {
                    return Err(Refusal::Bad);
                }
                Ok(PlaceOrderChange { total: self.total })
            })
        }
    }
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, crate::Actions)]
    #[serde(rename_all = "snake_case")]
    #[actions(Book)]
    enum Command {
        PlaceOrder(PlaceOrder),
    }
    #[derive(Clone, PartialEq, Serialize, Deserialize, crate::Replicated)]
    #[reads]
    struct Book {
        access: Permissions<Atom>,
        #[list]
        orders: Rows<OrderRow>,
    }
    impl Resource for Book {
        type Atom = Atom;
        type Command = Command;
        type Change = Change;
        type Refusal = Refusal;
        const NAME: &'static str = "track_test";
        const DENIED: Refusal = Refusal::Denied;
        const SEES: Atom = Atom::Read;
        const ATOMS: &'static [Atom] = &[Atom::Read, Atom::Order];
        fn permissions(&self) -> &Permissions<Atom> {
            &self.access
        }
    }
    impl Screen for Book {
        const SECTION: &'static str = "Orders";
        fn page(&self) -> Page<crate::Form<Command>> {
            Page::new("Orders")
        }
        fn refusal(_: &Refusal) -> &'static str {
            "Refused"
        }
    }

    fn book_with(orders: Vec<OrderRow>) -> Book {
        serde_json::from_value(serde_json::json!({
            "access": { "read": true, "order": true },
            "orders": orders,
        }))
        .unwrap()
    }

    #[test]
    fn tracks_pending_applied_refused_mismatch_reload_dismiss_and_reset() {
        let target = Uuid::from_u128(1);
        let mut outbox = Outbox::<Book>::default();
        let mut tracker = DirectTracker::<Book>::default();
        outbox.stream(target, Some(book_with(vec![])));

        // 1. Commit-before-SSE: Pending -> Waiting -> Applied(Some(receipt)) when SSE lands!
        let req1 = outbox
            .click_direct(target, Command::PlaceOrder(PlaceOrder { total: 500 }))
            .unwrap();
        tracker.register_pending(req1.0);
        assert_eq!(tracker.get(req1.0), Some(SubmissionState::Pending));

        let (sent1, _) = outbox.send().unwrap();
        assert_eq!(sent1, req1);
        let (entry1, change1) = outbox.commit_direct(req1, None).unwrap();
        assert!(entry1.direct);
        let receipt1 = Uuid::from_u128(100);
        let waiting = tracker.on_committed(req1.0, change1, receipt1, outbox.base());
        assert!(waiting, "should wait for confirmed SSE row");
        assert_eq!(tracker.get(req1.0), Some(SubmissionState::Pending));
        // Dismissing while Pending must be a no-op!
        assert!(!tracker.dismiss(req1.0));
        assert_eq!(tracker.get(req1.0), Some(SubmissionState::Pending));

        // Unrelated order on SSE must NOT satisfy req1!
        outbox.stream(
            target,
            Some(book_with(vec![OrderRow {
                id: OrderId(Uuid::from_u128(999)),
                total: 500,
            }])),
        );
        assert!(!tracker.reconcile(outbox.base()));
        assert_eq!(tracker.get(req1.0), Some(SubmissionState::Pending));

        // Exact receipt arrives on SSE -> Applied(Some(receipt1))!
        outbox.stream(
            target,
            Some(book_with(vec![
                OrderRow {
                    id: OrderId(Uuid::from_u128(999)),
                    total: 500,
                },
                OrderRow {
                    id: OrderId(receipt1),
                    total: 500,
                },
            ])),
        );
        assert!(tracker.reconcile(outbox.base()));
        assert_eq!(
            tracker.get(req1.0),
            Some(SubmissionState::Applied(Some(receipt1)))
        );
        assert!(tracker.dismiss(req1.0));
        assert_eq!(tracker.get(req1.0), None);

        // 2. SSE-before-commit: immediately resolves Applied(Some(receipt2))!
        let req2 = outbox
            .click_direct(target, Command::PlaceOrder(PlaceOrder { total: 750 }))
            .unwrap();
        tracker.register_pending(req2.0);
        let receipt2 = Uuid::from_u128(200);
        outbox.stream(
            target,
            Some(book_with(vec![OrderRow {
                id: OrderId(receipt2),
                total: 750,
            }])),
        );
        let _ = outbox.send().unwrap();
        let (_, change2) = outbox.commit_direct(req2, None).unwrap();
        assert!(!tracker.on_committed(req2.0, change2, receipt2, outbox.base()));
        assert_eq!(
            tracker.get(req2.0),
            Some(SubmissionState::Applied(Some(receipt2)))
        );

        // 3. Mismatch on confirmed stream -> Refused(COMMITTED_DIFFERS_REASON)
        let req3 = outbox
            .click_direct(target, Command::PlaceOrder(PlaceOrder { total: 900 }))
            .unwrap();
        tracker.register_pending(req3.0);
        let _ = outbox.send().unwrap();
        let (_, change3) = outbox.commit_direct(req3, None).unwrap();
        let receipt3 = Uuid::from_u128(300);
        outbox.stream(
            target,
            Some(book_with(vec![OrderRow {
                id: OrderId(receipt3),
                total: 999, // differs!
            }])),
        );
        assert!(!tracker.on_committed(req3.0, change3, receipt3, outbox.base()));
        assert_eq!(
            tracker.get(req3.0),
            Some(SubmissionState::Refused(COMMITTED_DIFFERS_REASON.into()))
        );

        // 4. Server refusal + missing replay proposal + reload restore + session clear!
        let req4 = outbox
            .click_direct(target, Command::PlaceOrder(PlaceOrder { total: 100 }))
            .unwrap();
        tracker.register_pending(req4.0);
        let _ = outbox.send().unwrap();
        let gone = outbox.refuse(req4, false);
        for e in gone.entry.into_iter().chain(gone.dropped) {
            if e.direct {
                tracker.on_refused(e.id.0, "Insufficient balance");
            }
        }
        assert_eq!(
            tracker.get(req4.0),
            Some(SubmissionState::Refused("Insufficient balance".into()))
        );

        // Reload restores `direct = true` journal entry as Pending.
        let req5 = outbox
            .click_direct(target, Command::PlaceOrder(PlaceOrder { total: 250 }))
            .unwrap();
        outbox.reload();
        let mut tracker2 = DirectTracker::<Book>::default();
        tracker2.restore_entries(&outbox.journal().into_iter().cloned().collect::<Vec<_>>());
        assert_eq!(tracker2.get(req5.0), Some(SubmissionState::Pending));
        // Missing replay proposal (`change = None`) transitions to Refused with receipt text.
        let receipt5 = Uuid::from_u128(500);
        assert!(!tracker2.on_committed(req5.0, None, receipt5, outbox.base()));
        assert!(matches!(
            tracker2.get(req5.0),
            Some(SubmissionState::Refused(ref msg)) if msg.contains(&receipt5.to_string())
        ));
        // Session reset clears all tracked entries.
        tracker2.clear();
        assert_eq!(tracker2.get(req5.0), None);
    }
}
