use crate::{delivery::Flight, *};
use futures_util::{
    StreamExt,
    future::{AbortHandle, Abortable, Either, select},
};
use gloo_net::eventsource::futures::EventSource;
use gloo_storage::{SessionStorage, Storage};
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Sending,
    Retry,
    Forbidden,
    Offline,
    Incomplete,
}

impl<C> Intent<At<C>> {
    fn unscoped(&self) -> Intent<&C> {
        Intent {
            id: self.id,
            command: &self.command.command,
        }
    }
}

pub struct Replica<M: Screen> {
    pub model: RwSignal<Option<Resident<M>>>,
    pub status: RwSignal<Status>,
    pub message: RwSignal<String>,
    pub review: RwSignal<Option<Intent<At<M::Command>>>>,
    pub target: Option<Uuid>,
    pub route: RwSignal<String>,
    session: StoredValue<Option<Uuid>>,
    endpoint: StoredValue<String>,
    flight: StoredValue<Flight<At<M::Command>>>,
    stream: StoredValue<Option<AbortHandle>>,
}
impl<M: Screen> Copy for Replica<M> {}
impl<M: Screen> Clone for Replica<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Screen> Replica<M> {
    pub fn new(target: Option<Uuid>) -> Self {
        Self {
            model: RwSignal::new(None),
            status: RwSignal::new(Status::Loading),
            message: RwSignal::new(String::new()),
            review: RwSignal::new(None),
            target,
            route: RwSignal::new(window().location().hash().unwrap_or_default()),
            session: StoredValue::new(None),
            endpoint: StoredValue::new(format!(
                "{}/state",
                web_sys::window().unwrap().location().pathname().unwrap()
            )),
            flight: StoredValue::new(Flight::Idle),
            stream: StoredValue::new(None),
        }
    }
    pub fn retire(self, id: Uuid) -> bool {
        if self.status.get_untracked() != Status::Ready {
            return false;
        }
        self.review
            .try_update(|active| {
                if active.as_ref().is_some_and(|r| r.id == id) {
                    *active = None;
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
    }
    fn forget(&self) {
        self.session.set_value(None);
        self.model.set(None);
        self.message.set(String::new());
        self.flight.set_value(Flight::Idle);
        self.review.set(None);
    }
    fn slot(&self, session: Uuid) -> String {
        format!("c1:{}:{}", session, self.endpoint.get_value())
    }

    fn apply(self, candidate: Option<Resident<M>>) -> bool {
        let Some(model) = candidate else {
            self.review.set(None);
            self.model.set(None);
            self.status.set(Status::Incomplete);
            return false;
        };
        // A withdrawn offer retires its open review, even if it later returns.
        if self.review.with_untracked(|current| {
            current.as_ref().is_some_and(|intent| {
                let at = &intent.command;
                let selected = super::selection(&model, &self.route.get_untracked());
                let mounted =
                    |page: BoundPage<M::Command>| page.controls().any(|(_, cmd)| cmd == at);
                model.resolve(at).is_none_or(|source| {
                    offer(source, &at.command).presentation == Presentation::Hidden
                }) || if model.views().is_empty() || selected < model.views().len() {
                    !mounted(model.page(selected))
                } else {
                    !model.pages().any(mounted)
                }
            })
        }) {
            self.review.set(None);
        }
        if self.model.with_untracked(|m| m.as_ref() != Some(&model)) {
            self.model.set(Some(model));
        }
        true
    }

    fn revoked(self) {
        self.forget();
        self.status.set(Status::Forbidden);
    }

    fn receive(self, snapshot: Snapshot<Projection<M>>) {
        if self.session.get_value() != Some(snapshot.session) {
            self.forget();
            self.session.set_value(Some(snapshot.session));
            let slot = self.slot(snapshot.session);
            let pending = match self.target {
                Some(target) => SessionStorage::get::<Intent<M::Command>>(&slot).map(|i| Intent {
                    id: i.id,
                    command: At {
                        target,
                        command: i.command,
                    },
                }),
                None => SessionStorage::get::<Intent<At<M::Command>>>(&slot),
            };
            if let Ok(intent) = pending {
                self.flight.set_value(Flight::Uncertain(intent))
            }
        }
        if self.apply(Resident::load(snapshot.model, self.target).ok()) {
            self.status.set(match self.flight.get_value() {
                Flight::Sending(_) => Status::Sending,
                Flight::Uncertain(_) => Status::Retry,
                Flight::Idle => Status::Ready,
            });
        }
    }
    // One subscription owns confirmed state. POST replies only settle the journal.
    pub fn follow(self) {
        let (handle, cancel) = AbortHandle::new_pair();
        self.stream.set_value(Some(handle));
        spawn_local(async move {
            let _ = Abortable::new(
                async move {
                    loop {
                        self.listen().await;
                        if self.status.get_untracked() == Status::Forbidden {
                            return;
                        }
                        // A disconnected collection can no longer attest to visibility or counts.
                        if self.target.is_none() {
                            self.model.set(None);
                            self.review.set(None);
                        }
                        if !matches!(
                            self.status.get_untracked(),
                            Status::Retry | Status::Incomplete
                        ) {
                            self.status.set(Status::Offline);
                        }
                        TimeoutFuture::new(1000).await;
                    }
                },
                cancel,
            )
            .await;
        });
    }
    async fn listen(self) -> Option<()> {
        let mut stream = EventSource::new(&self.endpoint.get_value()).ok()?;
        let mut events = stream.subscribe("message").ok()?;
        let mut deadline = 5000;
        let mut cursor = None;
        loop {
            let Either::Left((Some(Ok((_, event))), _)) =
                select(events.next(), TimeoutFuture::new(deadline)).await
            else {
                return None;
            };
            let update = serde_json::from_str(&event.data().as_string()?).ok()?;
            match update {
                Refresh::Snapshot { revision, data } => {
                    self.receive(data);
                    cursor = Some(revision);
                }
                Refresh::Delta {
                    base,
                    revision,
                    edits,
                } => {
                    if cursor != Some(base) || revision == base {
                        self.apply(None);
                        return None;
                    }
                    if !edits.is_empty() {
                        let next = self.model.with_untracked(|m| m.as_ref()?.updated(edits));
                        if !self.apply(next) {
                            return None;
                        }
                    }
                    cursor = Some(revision);
                }
                Refresh::Revoked => {
                    self.revoked();
                    return None;
                }
            }
            deadline = MAX_SILENCE_SECS * 1000 + 5000;
        }
    }
    pub fn act(self, command: At<M::Command>) {
        if self.status.get_untracked() != Status::Ready {
            return;
        }
        let Some(session) = self.session.get_value() else {
            return;
        };
        if let Some(intent) = self.flight.try_update_value(|f| f.begin(command)).flatten() {
            // Journal once. An uncertain command already has a durable identity in this tab.
            let slot = self.slot(session);
            let saved = match self.target {
                Some(_) => SessionStorage::set(slot, intent.unscoped()),
                None => SessionStorage::set(slot, &intent),
            };
            if saved.is_err() {
                self.flight.set_value(Flight::Idle);
                self.message
                    .set("Could not save this request. Nothing was sent.".into());
                return;
            }
            self.send(intent)
        }
    }
    pub fn retry(self) {
        if let Some(intent) = self.flight.try_update_value(|f| f.retry()).flatten() {
            self.send(intent)
        }
    }
    fn send(self, intent: Intent<At<M::Command>>) {
        let Some(session) = self.session.get_value() else {
            return;
        };
        // Give the gesture immediate feedback without predicting a scarce unit.
        let pending = self.model.with_untracked(|m| {
            m.as_ref()
                .and_then(|model| model.resolve(&intent.command))
                .map(|model| format!("{} · Pending", model.label(&intent.command.command)))
                .unwrap_or_else(|| "Pending".to_owned())
        });
        self.message.set(pending);
        self.status.set(Status::Sending);
        let slot = self.slot(session);
        spawn_local(async move {
            let result = async {
                let target = intent.command.target;
                let path = self.endpoint.get_value();
                let base = path.rsplitn(3, '/').nth(2)?;
                let intent = intent.unscoped();
                let response = gloo_net::http::Request::post(&format!("{base}/{target}/state"))
                    .header("Prefer", "return=minimal")
                    .abort_signal(Some(&web_sys::AbortSignal::timeout_with_u32(12000)))
                    .json(&serde_json::json!({"session":session,"target":target,"intent":intent}))
                    .ok()?
                    .send()
                    .await
                    .ok()?;
                if !response.ok() {
                    return None;
                }
                response.json::<Answer<(), M::Refusal>>().await.ok()
            }
            .await;
            if self.session.get_value() != Some(session) {
                return;
            }
            self.message.set(String::new());
            let matching = self
                .flight
                .try_update_value(|f| f.resolve(intent.id, result.as_ref().map(|r| r.id)))
                .unwrap_or(false);

            let Some(answer) = result.filter(|_| matching) else {
                if self.status.get_untracked() != Status::Incomplete {
                    self.status.set(Status::Retry);
                }
                return;
            };
            SessionStorage::delete(&slot);
            match answer.outcome {
                Outcome::Committed { receipt, .. } => {
                    self.review.set(None);
                    self.message.set(format!("Confirmed · Receipt {receipt}"));
                }
                Outcome::Rejected { reason, .. } => self.message.set(M::refusal(&reason).into()),
                Outcome::Conflict { .. } => self
                    .message
                    .set("This request has already been used.".into()),
                Outcome::Forbidden => {
                    if let Some(stream) = self.stream.get_value() {
                        stream.abort();
                    }
                    if self.target.is_some() {
                        self.revoked();
                    } else {
                        self.model.set(None);
                        self.status.set(Status::Loading);
                        self.follow();
                    }
                    return;
                }
            }
            // A late answer cannot restore a disconnected or invalid projection.
            if self.status.get_untracked() == Status::Sending {
                self.status.set(Status::Ready);
            }
        })
    }
}
