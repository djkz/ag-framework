//! Every edit from the click until the stream shows it, in one ordered list.
//! What the screen shows, what is sent next and what survives a reload are all
//! read from this list, so they cannot disagree. No browser API in here.
use crate::{
    At, Dispatch, Intent, RequestId, Resident, Screen,
    delivery::{Delivery, Sender, Settlement},
    fsm::Parallel,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One edit the server has not answered. This is what a reload restores.
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry<C> {
    pub id: RequestId,
    pub(crate) command: At<C>,
    /// Where it was made, for an edit already on screen with its editor closed.
    /// None belongs to a form or confirmation that waits for the answer.
    pub route: Option<String>,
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
                route: route.filter(|_| predicted),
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
    /// Returns the entry of a form, which settles it against the stream.
    pub(crate) fn committed(
        &mut self,
        id: RequestId,
        version: Option<i32>,
    ) -> Option<Entry<M::Command>> {
        let item = self.items.iter_mut().find(|i| i.entry.id == id)?;
        if item.entry.route.is_none() {
            return self.withdraw(id);
        }
        item.answer = Some(version);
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

    /// In order, everything the server has not answered.
    pub(crate) fn journal(&self) -> Vec<&Entry<M::Command>> {
        self.unanswered().collect()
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
        self.submit(At { target, command }, (!waits).then(String::new))
            .map(|e| e.id)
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
