use super::trace;
use crate::{
    delivery::Delivery,
    outbox::{DirectTracker, Entry, Outbox, SubmissionState, same_slot},
    *,
};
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

/// An edit the server refused after its editor closed.
pub(super) struct Refused<M: Screen> {
    pub id: RequestId,
    pub command: M::Command,
    pub overtaken: bool,
    pub reason: &'static str,
    pub route: String,
}

/// Unsubmitted typing whose form left the screen on a live update.
#[derive(Clone)]
pub(super) struct Stranded<M: Screen> {
    pub command: M::Command,
    pub reason: &'static str,
    pub route: String,
}

/// What became of a gesture.
pub(super) enum Submitted {
    /// Not taken. What the user typed is still theirs.
    No,
    /// Refused here, and a notice says why.
    Noted,
    Waiting(RequestId),
    Shown,
}
const SLOW: &str = "Still saving…";

pub struct Replica<M: Screen> {
    /// What the screen reads: confirmed rows with pending edits on top.
    pub model: RwSignal<Option<Resident<M>>>,
    /// Confirmed rows and every edit still on its way.
    pub(super) outbox: StoredValue<Outbox<M>>,
    pub(super) refused: RwSignal<Vec<Refused<M>>>,
    /// Stored edits this version of the page could not read.
    pub(super) unread: RwSignal<usize>,
    /// Stored records left out because this version cannot read them.
    pub(super) aside: RwSignal<usize>,
    /// Monotonic invalidation counters for key-scoped on-demand relations.
    pub touched: RwSignal<std::collections::BTreeMap<String, u64>>,
    /// Reactive tracking map for direct one-shot submissions (`Controls::submit_command`).
    pub(super) submissions: RwSignal<std::collections::BTreeMap<Uuid, SubmissionState>>,
    /// Private memory-only direct submission observation tracker.
    tracker: StoredValue<DirectTracker<M>>,
    /// Unsaved text per value, over the value it started from.
    pub(super) typing: RwSignal<Vec<(M::Command, String)>>,
    pub(super) undo: RwSignal<Option<(RequestId, &'static str, M::Command)>>,
    pub status: RwSignal<Status>,
    pub message: RwSignal<String>,
    pub(super) draft: RwSignal<Option<super::editor::Draft<M>>>,
    pub(super) input: RwSignal<Option<M::Command>>,
    /// Typing displaced when its form left the screen. Gone once the next edit starts.
    pub(super) lost: RwSignal<Option<Stranded<M>>>,
    /// Server reported a newer release than the booted WASM bundle.
    pub(super) outdated: RwSignal<bool>,
    boot_release: StoredValue<Option<String>>,
    /// A form on the page as drawn now holds the draft.
    pub(super) claimed: StoredValue<bool>,
    pub(super) completed: RwSignal<Option<super::editor::Completed<M>>>,
    pub review: RwSignal<Option<Intent<At<M::Command>>>>,
    pub target: Option<Uuid>,
    pub route: RwSignal<String>,
    session: StoredValue<Option<Uuid>>,
    endpoint: StoredValue<String>,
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
            outbox: StoredValue::new(Default::default()),
            refused: RwSignal::new(vec![]),
            unread: RwSignal::new(0),
            aside: RwSignal::new(0),
            touched: RwSignal::new(std::collections::BTreeMap::new()),
            submissions: RwSignal::new(std::collections::BTreeMap::new()),
            tracker: StoredValue::new(DirectTracker::default()),
            typing: RwSignal::new(vec![]),
            undo: RwSignal::new(None),
            status: RwSignal::new(Status::Loading),
            message: RwSignal::new(String::new()),
            draft: RwSignal::new(None),
            input: RwSignal::new(None),
            lost: RwSignal::new(None),
            outdated: RwSignal::new(false),
            boot_release: StoredValue::new(
                window()
                    .document()
                    .and_then(|d| {
                        d.query_selector(r#"meta[name="c1-release"]"#)
                            .ok()
                            .flatten()
                    })
                    .and_then(|el| el.get_attribute("content"))
                    .filter(|s| !s.is_empty()),
            ),
            claimed: StoredValue::new(false),
            completed: RwSignal::new(None),
            review: RwSignal::new(None),
            target,
            route: RwSignal::new(window().location().hash().unwrap_or_default()),
            session: StoredValue::new(None),
            endpoint: StoredValue::new(format!(
                "{}/state",
                web_sys::window().unwrap().location().pathname().unwrap()
            )),
            stream: StoredValue::new(None),
        }
    }
    /// No confirmed rows to stand on. Edits stay in the list.
    fn clear(self) {
        self.outbox.update_value(|o| {
            o.confirm(None);
        });
        self.model.set(None);
    }
    fn show(self) {
        let next = self.outbox.with_value(Outbox::shown);
        if self.model.with_untracked(|m| *m != next) {
            // Text over a row that left the page, or a value nobody may change here
            // any more, has nowhere to go. Any other change of the row leaves it.
            if let Some(Resident::One(desk)) = &next
                && self.typing.with_untracked(|t| !t.is_empty())
            {
                let stays = |over: &M::Command| {
                    over.rebase(&desk.model).is_some()
                        || offer(&desk.model, over).presentation != Presentation::Hidden
                };
                self.typing.update(|t| t.retain(|(over, _)| stays(over)));
            }
            self.model.set(next);
        }
    }
    pub fn retire(self, id: RequestId) -> bool {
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
        self.close_editor();
        self.lost.set(None);
        self.completed.set(None);
        self.session.set_value(None);
        self.clear();
        self.message.set(String::new());
        self.outbox.set_value(Default::default());
        self.aside.set(0);
        self.touched.set(std::collections::BTreeMap::new());
        self.tracker.update_value(DirectTracker::clear);
        self.submissions.set(std::collections::BTreeMap::new());
        self.refused.set(vec![]);
        self.typing.set(vec![]);
        self.undo.set(None);
        self.review.set(None);
    }
    fn slot(&self, session: Uuid) -> String {
        format!("c1:{}:{}", session, self.endpoint.get_value())
    }

    fn apply(self, candidate: Option<Resident<M>>) -> bool {
        let Some(model) = candidate else {
            self.review.set(None);
            self.clear();
            self.status.set(Status::Incomplete);
            return false;
        };
        if let Resident::One(desk) = &model {
            // Someone still typing keeps the form when its row moves on.
            let typing = self.draft.with_untracked(|d| {
                d.as_ref()
                    .is_some_and(|d| d.request.is_none() && d.confirmation.is_none())
            });
            let hidden = |cmd: &M::Command| {
                let offer = offer(&desk.model, cmd);
                offer.presentation == Presentation::Hidden && !(offer.closed && typing)
            };
            // Edited fields can require stronger grants than the initial form.
            if self.draft.with_untracked(|draft| {
                draft.as_ref().is_some_and(|d| {
                    hidden(&d.initial)
                        || self.input.with_untracked(|input| {
                            input
                                .as_ref()
                                .is_some_and(|cmd| cmd != &d.initial && hidden(cmd))
                        })
                })
            }) {
                self.strand("You can no longer make this change here.");
                // A committed action may remove the row supplying the editor
                // before its POST returns. Drop the fields, keep only delivery.
                self.draft.update(|draft| {
                    if let Some(d) = draft
                        && d.expected.is_some()
                        && let Some(cmd) = &d.confirmation
                        && !hidden(cmd)
                    {
                        d.initial = cmd.clone();
                    } else {
                        *draft = None;
                    }
                });
                self.input.set(None);
            } else if self.draft.with_untracked(|d| {
                d.as_ref()
                    .and_then(|d| d.confirmation.as_ref())
                    .is_some_and(hidden)
            }) {
                self.draft.update(|draft| {
                    if let Some(d) = draft {
                        d.confirmation = None;
                        d.expected = None;
                        d.receipt = None;
                    }
                });
            }
            // A receipt confirms a particular effect, not every future value
            // at its key. Even Waiting is no longer confirmation after a removal.
            if self.completed.with_untracked(|result| {
                result.as_ref().is_some_and(|saved| {
                    hidden(&saved.initial)
                        || M::Command::observe(&saved.change, &desk.model, saved.receipt)
                            != Observation::Applied
                })
            }) {
                self.completed.set(None);
            }
        }
        // A withdrawn offer retires its open review, even if it later returns.
        if self.review.with_untracked(|current| {
            current.as_ref().is_some_and(|intent| {
                let at = &intent.command;
                let selected = super::selection(&model, &self.route.get_untracked());
                let mounted =
                    |page: BoundPage<M::Command>| page.forms().any(|(_, form)| form.matches(at));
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
        if self.outbox.try_update_value(|o| o.confirm(Some(model))) == Some(true) {
            self.show();
            self.reconcile_editor();
            self.reconcile_submissions();
        }
        true
    }

    fn sync_submissions(self) {
        let next = self.tracker.with_value(|t| t.states().clone());
        self.submissions.set(next);
    }

    fn reconcile_submissions(self) {
        let changed = self.outbox.with_value(|o| {
            let base = o.base();
            self.tracker
                .try_update_value(|t| t.reconcile(base))
                .unwrap_or(false)
        });
        if changed {
            self.sync_submissions();
        }
    }

    pub(super) fn dismiss_submission(self, id: Uuid) {
        if self
            .tracker
            .try_update_value(|t| t.dismiss(id))
            .unwrap_or(false)
        {
            self.sync_submissions();
        }
    }

    fn revoked(self) {
        if let Ok(event) = web_sys::Event::new("kit:revoked") {
            let _ = window().dispatch_event(&event);
        }
        self.forget();
        self.status.set(Status::Forbidden);
    }

    pub(super) fn check_release(self, live: Option<&str>) {
        if let Some(live) = live
            && self
                .boot_release
                .with_value(|boot| boot.as_deref().is_some_and(|b| b != live))
        {
            self.outdated.set(true);
        }
    }
    fn receive(self, snapshot: Snapshot<Projection<M>>) {
        self.check_release(snapshot.release.as_deref());
        if self.session.get_value() != Some(snapshot.session) {
            self.forget();
            self.session.set_value(Some(snapshot.session));
            let slot = self.slot(snapshot.session);
            let saved = SessionStorage::get::<Vec<serde_json::Value>>(&slot).unwrap_or_default();
            let count = saved.len();
            let entries: Vec<Entry<M::Command>> = saved
                .into_iter()
                .filter_map(|entry| serde_json::from_value(entry).ok())
                .collect();
            // Another version of this page wrote the rest. Say so.
            self.unread.set(count - entries.len());
            self.tracker.update_value(|t| t.restore_entries(&entries));
            self.sync_submissions();
            self.outbox.set_value(Outbox::restore(entries));
            let asked = self
                .outbox
                .with_value(|o| o.head().filter(|e| e.route.is_some()).map(|e| e.id));
            if let Some(id) = asked {
                self.resend(id, 0);
            }
        }
        self.aside.set(snapshot.aside.count());
        if self.apply(Resident::load(snapshot.model, self.target).ok()) {
            self.status.set(self.settled());
        }
    }
    // One subscription owns confirmed state. POST replies only settle the journal.
    pub fn follow(self) {
        // Only the check bundle accepts a frozen projection. No session,
        // command journal or stream. An invalid fixture must never fall through to live data.
        #[cfg(feature = "check-mounts")]
        if let Some(seed) = window()
            .document()
            .and_then(|d| d.get_element_by_id("c1-seed"))
        {
            let candidate = seed
                .text_content()
                .and_then(|s| serde_json::from_str::<M>(&s).ok())
                .and_then(|m| Resident::load(Projection::One(m), self.target).ok());
            seed.remove();
            if self.apply(candidate) {
                self.status.set(Status::Ready);
            }
            return;
        }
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
                            self.clear();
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
                    trace::event("Snapshot");
                    self.receive(data);
                    cursor = Some(revision);
                }
                Refresh::Delta {
                    base,
                    revision,
                    edits,
                    aside,
                    touched,
                } => {
                    if cursor != Some(base) || revision == base {
                        self.apply(None);
                        return None;
                    }
                    if let Some(aside) = aside {
                        self.aside.set(aside.count());
                    }
                    if !touched.is_empty() {
                        self.touched.update(|versions| {
                            for rel in touched {
                                *versions.entry(rel).or_default() += 1;
                            }
                        });
                    }
                    if !edits.is_empty() {
                        trace::event("Delta");
                        let next = self.outbox.with_value(|o| o.base()?.updated(edits));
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
    /// Ready, unless a form or confirmation is waiting for its answer. A lost
    /// one asks before it is sent again.
    fn settled(self) -> Status {
        self.outbox.with_value(|o| {
            let asks = o.head().is_some_and(|e| e.route.is_none());
            if asks && o.sender() == delivery::Sender::Uncertain {
                Status::Retry
            } else if o.waiting(|_| true).is_some() {
                Status::Sending
            } else {
                Status::Ready
            }
        })
    }
    /// Everything not yet answered, in order. Survives a reload of this tab.
    fn journal(self) -> bool {
        let Some(session) = self.session.get_value() else {
            return false;
        };
        let slot = self.slot(session);
        self.outbox.with_value(|o| {
            let all = o.journal();
            if all.is_empty() {
                SessionStorage::delete(&slot);
                return true;
            }
            SessionStorage::set(slot, &all).is_ok()
        })
    }
    /// An edit already on screen joins the queue whatever the connection is
    /// doing. Anything that waits for its answer starts from a live page.
    fn accepts(self, shown: bool) -> bool {
        self.session.with_value(Option::is_some)
            && match self.status.get_untracked() {
                Status::Ready => true,
                Status::Sending | Status::Retry | Status::Offline => shown,
                _ => false,
            }
    }
    fn settle_status(self) {
        if matches!(self.status.get_untracked(), Status::Ready | Status::Sending) {
            self.status.set(self.settled());
        }
    }
    pub fn act(self, command: At<M::Command>) {
        self.submit_inner(command, false, false);
    }
    /// With `show` the editor closes, and a refusal comes back as a notice.
    pub(super) fn submit(self, command: At<M::Command>, show: bool) -> Submitted {
        self.submit_inner(command, show, false)
    }
    /// Submit a direct one-shot command (`Controls::submit_command`) tracked by `Controls::track`.
    pub(super) fn submit_direct(self, command: At<M::Command>) -> Submitted {
        self.submit_inner(command, false, true)
    }
    fn submit_inner(self, command: At<M::Command>, show: bool, direct: bool) -> Submitted {
        if !self.accepts(show) {
            return Submitted::No;
        }
        let edit = command.command.clone();
        let route = (!direct && show).then(|| self.route.get_untracked());
        let taken = self
            .outbox
            .try_update_value(|o| {
                o.submit(command, route, direct)
                    .map(|e| (e.id, e.route.is_some()))
            })
            .unwrap();
        let (id, shown) = match taken {
            Ok(taken) => taken,
            Err(reason) => {
                self.note(Refused {
                    id: RequestId::fresh(),
                    command: edit,
                    overtaken: M::overtaken(&reason),
                    reason: M::refusal(&reason),
                    route: self.route.get_untracked(),
                });
                return Submitted::Noted;
            }
        };
        if !self.journal() {
            self.outbox.update_value(|o| {
                o.withdraw(id);
            });
            self.message
                .set("Could not save this request. Nothing was sent.".into());
            // A picker already shows the choice. Put the stored one back.
            self.model.notify();
            return Submitted::No;
        }
        if direct {
            self.tracker.update_value(|t| t.register_pending(id.0));
            self.sync_submissions();
        }
        self.settle_status();
        if shown {
            // This is the newest word on that value.
            self.refused.update(|all| {
                all.retain(|r| !same_slot::<M, _>(&r.command, &edit));
            });
            self.undo
                .set(edit.inverse().map(|back| (id, edit.action().label, back)));
            set_timeout(
                move || {
                    self.undo.try_update(|u| {
                        u.take_if(|(now, _, _)| *now == id);
                    });
                },
                std::time::Duration::from_secs(6),
            );
            self.show();
        }
        self.pump();
        if shown {
            Submitted::Shown
        } else {
            Submitted::Waiting(id)
        }
    }
    fn pump(self) {
        let from = self.outbox.with_value(Outbox::sender);
        if let Some(intent) = self.outbox.try_update_value(Outbox::begin).flatten() {
            self.send(intent, from, Delivery::Begin, 0);
        }
    }
    pub fn retry(self) {
        let from = self.outbox.with_value(Outbox::sender);
        if let Some(intent) = self.outbox.try_update_value(Outbox::retry).flatten() {
            self.send(intent, from, Delivery::Retry, 0)
        }
    }
    /// The same request again, a little later each time.
    fn resend(self, id: RequestId, attempt: u32) {
        spawn_local(async move {
            TimeoutFuture::new((500 << attempt.min(5)).min(15_000)).await;
            let from = self.outbox.with_value(Outbox::sender);
            if self
                .outbox
                .with_value(|o| o.head().is_some_and(|e| e.id == id))
                && let Some(intent) = self.outbox.try_update_value(Outbox::retry).flatten()
            {
                self.send(intent, from, Delivery::Retry, attempt + 1);
            }
        });
    }
    fn send(
        self,
        intent: Intent<At<M::Command>>,
        from: delivery::Sender,
        event: Delivery,
        attempt: u32,
    ) {
        let action = intent.command.command.name();
        trace::delivery(action, from, event, self.outbox.with_value(Outbox::sender));
        let Some(session) = self.session.get_value() else {
            return;
        };
        let shown = self
            .outbox
            .with_value(|o| o.head().is_some_and(|e| e.route.is_some()));
        if shown {
            self.say_if_slow(intent.id);
        } else {
            // Give the gesture immediate feedback without predicting a scarce unit.
            let pending = self.model.with_untracked(|m| {
                m.as_ref()
                    .and_then(|model| model.resolve(&intent.command))
                    .map(|model| {
                        let label = model
                            .label(&intent.command.command)
                            .unwrap_or_else(|| intent.command.command.action().label.into());
                        format!("{label} · Pending")
                    })
                    .unwrap_or_else(|| "Pending".to_owned())
            });
            if self.draft.with_untracked(Option::is_none) {
                self.message.set(pending);
            }
            self.status.set(self.settled());
        }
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
                self.check_release(response.headers().get("x-c1-release").as_deref());
                // The server read this request and cannot take it. Asking again
                // would get the same answer and hold up every later edit.
                if matches!(response.status(), 400 | 413 | 422) {
                    return Some(None);
                }
                if !response.ok() {
                    return None;
                }
                Some(Some(response.json::<Answer<(), M::Refusal>>().await.ok()?))
            }
            .await;
            if self.session.get_value() != Some(session) {
                return;
            }
            use crate::delivery::Settlement;
            let from = self.outbox.with_value(Outbox::sender);
            let reply = result
                .as_ref()
                .map(|r| r.as_ref().map_or(intent.id, |answer| answer.id));
            let Some(outcome @ (Settlement::Matched | Settlement::Uncertain)) =
                self.outbox.try_update_value(|o| o.settle(intent.id, reply))
            else {
                return;
            };
            // Observe the wire independently of the phase selected by settle().
            let event = if reply == Some(intent.id) {
                Delivery::Reply
            } else {
                Delivery::Lost
            };
            trace::delivery(action, from, event, self.outbox.with_value(Outbox::sender));
            self.message.set(String::new());
            let Some(answer) = result.filter(|_| outcome == Settlement::Matched) else {
                if shown {
                    self.message.set(SLOW.into());
                    self.resend(intent.id, attempt);
                } else if self.status.get_untracked() != Status::Incomplete {
                    self.status.set(Status::Retry);
                }
                return;
            };
            let rejected = match answer.map(|a| a.outcome) {
                Some(Outcome::Committed {
                    receipt, version, ..
                }) => {
                    let form = self
                        .outbox
                        .try_update_value(|o| o.committed(intent.id, version))
                        .flatten();
                    if let Some((entry, change)) = form {
                        self.review.set(None);
                        if entry.direct {
                            let waiting = self.outbox.with_value(|o| {
                                let base = o.base();
                                self.tracker
                                    .try_update_value(|t| {
                                        t.on_committed(entry.id.0, change, receipt, base)
                                    })
                                    .unwrap_or(false)
                            });
                            self.sync_submissions();
                            if waiting && self.draft.with_untracked(Option::is_none) {
                                self.message.set("Committed, waiting for refresh".into());
                            }
                        } else {
                            self.delivered(intent.id, &intent.command.command, receipt, version);
                        }
                    }
                    self.show();
                    None
                }
                Some(Outcome::Rejected { reason, .. }) => {
                    Some((M::overtaken(&reason), M::refusal(&reason)))
                }
                Some(Outcome::Conflict { .. }) => {
                    Some((false, "This request has already been used."))
                }
                None => Some((
                    false,
                    "The server could not accept this. Reload the page and try again.",
                )),
                Some(Outcome::Forbidden) => {
                    self.outbox.update_value(|o| {
                        o.withdraw(intent.id);
                    });
                    self.journal();
                    if let Some(stream) = self.stream.get_value() {
                        stream.abort();
                    }
                    if self.target.is_some() {
                        self.revoked();
                    } else {
                        self.clear();
                        self.status.set(Status::Loading);
                        self.follow();
                    }
                    return;
                }
            };
            if let Some((overtaken, reason)) = rejected {
                self.refuse(intent, overtaken, reason);
            }
            self.journal();
            // A late answer cannot restore a disconnected or invalid projection.
            if self.status.get_untracked() == Status::Sending {
                self.status.set(self.settled());
            }
            self.pump();
        })
    }
    /// An edit already on screen says nothing until its answer is late.
    fn say_if_slow(self, id: RequestId) {
        spawn_local(async move {
            TimeoutFuture::new(1000).await;
            if self
                .outbox
                .with_value(|o| o.head().is_some_and(|e| e.id == id))
            {
                self.message.set(SLOW.into());
            }
        });
    }
    /// Take the edit off the screen, with every edit that was built on it.
    fn refuse(self, intent: Intent<At<M::Command>>, overtaken: bool, reason: &'static str) {
        let gone = self
            .outbox
            .try_update_value(|o| o.refused(intent.id, overtaken))
            .unwrap();
        // Text typed over the refused value now belongs over the stored one.
        let restore = !overtaken && self.typing.with_untracked(|t| !t.is_empty());
        if let Some(Resident::One(desk)) = self.outbox.with_value(Outbox::shown).filter(|_| restore)
        {
            let spent = &intent.command.command;
            self.typing.update(|t| {
                for (over, _) in t.iter_mut().filter(|(o, _)| same_slot::<M, _>(o, spent)) {
                    if let Some((now, _)) = over.rebase(&desk.model) {
                        *over = now;
                    }
                }
            });
        }
        self.show();
        for entry in gone.entry.into_iter().chain(gone.dropped) {
            let (id, command) = (entry.id, entry.command.command);
            if let Some(route) = entry.route {
                self.note(Refused {
                    id,
                    command,
                    overtaken,
                    reason,
                    route,
                });
                continue;
            }
            self.message.set(reason.into());
            if entry.direct {
                self.tracker.update_value(|t| t.on_refused(id.0, reason));
                self.sync_submissions();
            }
            if self.draft.try_update(|draft| {
                let Some(d) = draft.as_mut().filter(|d| d.request == Some(id)) else {
                    return false;
                };
                // A removed row or restored journal has no underlying
                // edit to resume after the server refuses this action.
                if d.confirmation.is_some() && self.input.with_untracked(Option::is_none) {
                    *draft = None;
                    return true;
                }
                d.request = None;
                d.rejection = Some(reason);
                d.expected.take().is_some()
            }) == Some(true)
            {
                self.model.notify();
            }
        }
    }
    /// One notice per value. The latest attempt replaces an older one.
    pub(super) fn note(self, refused: Refused<M>) {
        self.undo.update(|u| {
            u.take_if(|(_, _, back)| same_slot::<M, _>(back, &refused.command));
        });
        self.refused.update(|all| {
            all.retain(|r| !same_slot::<M, _>(&r.command, &refused.command));
            all.push(refused);
        });
    }
    /// Undo is an ordinary edit back. Undoing that is a redo.
    pub(super) fn take_back(self, shown: Option<RequestId>) {
        if !self.accepts(true) {
            return;
        }
        let same = |(id, _, _): &mut (RequestId, _, _)| shown.is_none_or(|s| s == *id);
        if let Some((_, _, command)) = self.undo.try_update(|u| u.take_if(same)).flatten()
            && let Some(target) = self.target
        {
            self.submit(At { target, command }, true);
        }
    }
    /// The record as it is now, and the refused choice over it. None when it
    /// can no longer be made here.
    pub(super) fn refill(self, spent: &M::Command) -> Option<(M::Command, M::Command)> {
        self.model.with_untracked(|m| {
            let Some(Resident::One(desk)) = m else {
                return None;
            };
            spent
                .rebase(&desk.model)
                .filter(|(now, _)| offer(&desk.model, now).presentation != Presentation::Hidden)
        })
    }
    pub(super) fn dismiss(self, id: RequestId) -> Option<Refused<M>> {
        self.refused
            .try_update(|all| {
                let at = all.iter().position(|r| r.id == id)?;
                Some(all.remove(at))
            })
            .flatten()
    }
    /// Send the same text again, over the row as it is now.
    pub(super) fn insist(self, id: RequestId) {
        let command = self.refused.with_untracked(|all| {
            let refused = all.iter().find(|r| r.id == id)?;
            Some(self.refill(&refused.command)?.1)
        });
        if let Some(command) = command
            && let Some(target) = self.target
        {
            // Kept until the choice is really on its way.
            if !matches!(self.submit(At { target, command }, true), Submitted::No) {
                self.dismiss(id);
            }
        }
    }
    /// Return to where the edit was made, with the text still in it.
    pub(super) fn edit_again(self, id: RequestId) {
        if self.draft.with_untracked(Option::is_some) {
            self.message.set("Finish the open edit first.".into());
            return;
        }
        let Some(refused) = self.dismiss(id) else {
            return;
        };
        spawn_local(async move {
            if self.route.get_untracked() != refused.route {
                let _ = window().location().set_hash(&refused.route);
                for _ in 0..40 {
                    if self.route.get_untracked() == refused.route {
                        break;
                    }
                    TimeoutFuture::new(25).await;
                }
            }
            if let Some((initial, input)) = self.refill(&refused.command) {
                self.reopen(initial, input, refused.reason);
            }
        });
    }
    /// Reopen a displaced unsubmitted draft over the latest server row.
    pub(super) fn resume_stranded(self) {
        if self.draft.with_untracked(Option::is_some) {
            self.message.set("Finish the open edit first.".into());
            return;
        }
        let Some(stranded) = self.lost.try_update(Option::take).flatten() else {
            return;
        };
        spawn_local(async move {
            if self.route.get_untracked() != stranded.route {
                let _ = window().location().set_hash(&stranded.route);
                for _ in 0..40 {
                    if self.route.get_untracked() == stranded.route {
                        break;
                    }
                    TimeoutFuture::new(25).await;
                }
            }
            if let Some((initial, input)) = self.refill(&stranded.command) {
                self.reopen(initial, input, stranded.reason);
            }
        });
    }
}
