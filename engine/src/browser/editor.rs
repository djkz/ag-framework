//! Hold the original binding, editable command and submitted change across redraws.
//! A receipt and the matching read model together settle an edit.
use super::{replica::Submitted, *};

/// Cancel an insertion before it moves the caret or enters undo history.
/// Check the final text again on input for IME, autofill and noncancelable edits.
pub fn guard_insert(event: web_sys::InputEvent, accepts: impl FnOnce(&str) -> bool) {
    if event.is_composing() || !event.input_type().starts_with("insert") {
        return;
    }
    let input = event_target::<web_sys::HtmlInputElement>(&event);
    let (Some(data), Ok(Some(start)), Ok(Some(end))) =
        (event.data(), input.selection_start(), input.selection_end())
    else {
        return;
    };
    let mut candidate = input.value();
    // Accepted drafts are ASCII. Leave unexpected DOM edits to the fallback.
    if candidate.is_ascii() && end as usize <= candidate.len() {
        candidate.replace_range(start as usize..end as usize, &data);
        if !accepts(&candidate) {
            event.prevent_default();
        }
    }
}

const CHANGED: &str = "This changed while you were editing.";
pub(super) struct Draft<M: Screen> {
    pub initial: M::Command,
    presentation: Owner,
    pub(super) rejection: Option<&'static str>,
    page: bool,
    // A reviewed action is immutable. Keep the original edit and its input
    // alongside it until cancellation or an observed commit.
    pub(super) confirmation: Option<M::Command>,
    pub(super) expected: Option<M::Change>,
    /// The request this form waits for. Only its answer settles the form.
    pub(super) request: Option<RequestId>,
    pub receipt: Option<Uuid>,
}
pub(super) struct Completed<M: Screen> {
    pub initial: M::Command,
    pub change: M::Change,
    pub receipt: Uuid,
}
pub struct Controls<M: Screen>(pub(super) Replica<M>);
impl<M: Screen> Copy for Controls<M> {}
impl<M: Screen> Clone for Controls<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Screen> Replica<M> {
    /// The unanswered request of a form, wherever it stands in the queue.
    fn waiting(self, on_page: impl Fn(&M::Command) -> bool) -> Option<(RequestId, M::Command)> {
        self.outbox.with_value(|o| {
            o.waiting(on_page)
                .filter(|e| Some(e.command.target) == self.target)
                .map(|e| (e.id, e.command().clone()))
        })
    }
    pub(super) fn reopen(self, initial: M::Command, input: M::Command, reason: &'static str) {
        self.input.set(Some(input));
        self.draft.set(Some(Draft {
            presentation: Owner::new(),
            initial,
            rejection: Some(reason),
            page: false,
            confirmation: None,
            request: None,
            receipt: None,
            expected: None,
        }));
    }
    /// Called as the page is drawn again. Its inputs are replaced, so the cursor
    /// is put back, and a draft that no form claims any more is not left behind.
    pub(super) fn redrawing(self) {
        if let Ok(event) = web_sys::Event::new("kit:redraw") {
            let _ = window().dispatch_event(&event);
        }
        self.claimed.set_value(false);
        let route = self.route.get_untracked();
        queue_microtask(move || {
            // The page itself may be gone by now.
            let Some(claimed) = self.claimed.try_get_value() else {
                return;
            };
            if self.model.with_untracked(Option::is_none) || self.route.get_untracked() != route {
                return;
            }
            if !claimed {
                self.strand(CHANGED);
            }
        });
    }
    /// Close an edit that has no form to finish it, preserving what was typed so
    /// the user can reopen it if the row or permission is available again.
    pub(super) fn strand(self, reason: &'static str) {
        let open = self.draft.with_untracked(|d| {
            d.as_ref()
                .filter(|d| d.confirmation.is_none() && d.request.is_none())
                .map(|d| d.initial.clone())
        });
        let Some(initial) = open else { return };
        let typed = self.input.get_untracked().filter(|c| *c != initial);
        self.close_editor();
        if let Some(command) = typed {
            self.lost.set(Some(replica::Stranded {
                command,
                reason,
                route: self.route.get_untracked(),
            }));
        }
    }
    pub(super) fn close_editor(self) {
        self.draft.set(None);
        self.input.set(None);
    }
    pub(super) fn delivered(
        self,
        id: RequestId,
        command: &M::Command,
        receipt: Uuid,
        version: Option<i32>,
    ) {
        // A newly mounted blank editor must not claim an older journal entry.
        if self.draft.with_untracked(|draft| {
            draft
                .as_ref()
                .is_some_and(|d| d.expected.is_some() && d.request == Some(id))
        }) {
            self.draft.update(|draft| {
                if let Some(d) = draft {
                    d.receipt = Some(receipt);
                    if let Some((change, version)) = d.expected.as_mut().zip(version) {
                        M::Command::wrote(change, version);
                    }
                }
            });
            self.reconcile_editor();
        } else {
            // A replay can succeed after a change in price or availability
            // makes it impossible to reconstruct the original proposal.
            if matches!(command.action().subject(), Subject::Row(..))
                && self.input.with_untracked(|v| v.as_ref() == Some(command))
                && let Some(initial) = self
                    .draft
                    .with_untracked(|d| d.as_ref().map(|d| d.initial.clone()))
            {
                self.input.set(Some(initial));
            }
            self.message.set(format!("Confirmed · Receipt {receipt}"));
        }
    }
    // Called on both receipt and stream delivery, in either order.
    pub(super) fn reconcile_editor(self) {
        let observation = self.draft.with_untracked(|d| {
            let draft = d.as_ref()?;
            let receipt = draft.receipt?;
            let change = draft.expected.as_ref()?;
            self.outbox.with_value(|o| match o.base()? {
                Resident::One(source) => Some(M::Command::observe(change, &source.model, receipt)),
                _ => None,
            })
        });
        let message = match observation {
            None | Some(Observation::Waiting) => return,
            Some(Observation::Applied) => {
                // The stream can unmount the submitting form before the reply.
                // Release the editor here. Only page transitions need a result
                // that survives redraws until the route changes.
                let completed = self.draft.try_update(|d| {
                    let d = d.take().filter(|d| d.page)?;
                    Some(Completed::<M> {
                        initial: d.confirmation.unwrap_or(d.initial),
                        change: d.expected?,
                        receipt: d.receipt?,
                    })
                });
                self.input.set(None);
                self.completed.set(completed.flatten());
                return;
            }
            Some(Observation::Superseded) => "A newer edit arrived. Review the latest value.",
            Some(Observation::Mismatch) => {
                "The saved value differs from your edit. Check the record."
            }
        };
        if let Some(initial) = self
            .draft
            .try_update(|draft| {
                let d = draft.as_mut().filter(|d| d.page)?;
                d.expected = None;
                d.request = None;
                d.receipt = None;
                Some(d.confirmation.is_none().then(|| d.initial.clone()))
            })
            .flatten()
        {
            // The newer row may already have rendered while the reply was in
            // flight. Rebind this page as a clean editor without marking it saved.
            if let Some(initial) = initial {
                self.input.set(Some(initial));
            }
            self.model.notify();
        } else {
            self.close_editor();
        }
        self.message.set(message.into());
    }
    pub(super) fn has_unsaved(self) -> bool {
        if self.typing.with_untracked(|t| !t.is_empty()) {
            return true;
        }
        self.draft.with_untracked(|draft| {
            draft.as_ref().is_some_and(|d| {
                d.request.is_none()
                    && d.receipt.is_none()
                    && self
                        .input
                        .with_untracked(|s| s.as_ref().is_some_and(|s| s != &d.initial))
            })
        })
    }
    pub(super) fn leave(self) -> bool {
        self.completed.set(None);
        // Leaving a value saves it, however the user leaves. What is left cannot be.
        if self.typing.with_untracked(|t| !t.is_empty())
            && let Some(active) = document().active_element()
            && let Ok(active) = wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(active)
        {
            let _ = active.blur();
        }
        if self.typing.with_untracked(|t| !t.is_empty()) {
            if !window()
                .confirm_with_message("Discard your changes?")
                .unwrap_or(false)
            {
                return false;
            }
            self.typing.set(vec![]);
        }
        let Some(dirty) = self.draft.with_untracked(|draft| {
            let d = draft.as_ref()?;
            Some(
                d.receipt.is_none()
                    && self
                        .input
                        .with_untracked(|s| s.as_ref().is_some_and(|s| s != &d.initial)),
            )
        }) else {
            return true;
        };
        if matches!(self.status.get_untracked(), Status::Sending | Status::Retry) {
            return false;
        }
        if dirty
            && !window()
                .confirm_with_message("Discard your changes?")
                .unwrap_or(false)
        {
            return false;
        }
        self.close_editor();
        true
    }
}

/// Structured forms and single fields share one draft and one delivery lifecycle.
type SameRecord<C> = Option<fn(&C, &C) -> bool>;

/// Keystrokes update a separate signal so typing never remounts the editor.
pub struct CommandForm<M: Screen> {
    app: Replica<M>,
    initial: StoredValue<M::Command>,
    exact: bool,
    same_record: SameRecord<M::Command>,
    blocked: Option<&'static str>,
}
impl<M: Screen> Copy for CommandForm<M> {}
impl<M: Screen> Clone for CommandForm<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Screen> Controls<M> {
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub(super) fn bind(
        self,
        schema: Option<crate::design::InputSchema>,
        same_record: SameRecord<M::Command>,
        initial: M::Command,
    ) -> Option<CommandForm<M>> {
        let app = self.0;
        let initial_offer = app.model.with_untracked(|model| {
            let Some(Resident::One(desk)) = model else {
                return None;
            };
            let candidate = offer(&desk.model, &initial);
            if candidate.presentation == Presentation::Hidden && !candidate.closed {
                return None;
            }
            // The test browser can inspect the same snapshot before any typing or
            // network activity. Never enumerate a large book to render a live editor.
            #[cfg(feature = "check-mounts")]
            if !desk
                .model
                .page()
                .forms()
                .any(|(_, form)| form.input == schema && form.commands.contains(&initial))
            {
                wasm_bindgen::throw_str(&format!(
                    "{}: visible {} editor requires matching command and {schema:?} in Screen::page",
                    M::NAME,
                    initial.name()
                ));
            }
            Some(candidate)
        })?;
        // Record only a successful binding, outside the closure so the
        // location belongs to the caller that supplied this command.
        #[cfg(feature = "check-mounts")]
        {
            let at = std::panic::Location::caller();
            let path = std::path::Path::new(at.file());
            let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap();
            let file = path.strip_prefix(root).unwrap_or(path);
            if file
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                let mount =
                    serde_json::json!({"action":initial.name(),"file":file,"line":at.line()});
                web_sys::console::debug_1(&format!("c1:mount {mount}").into());
            }
        }
        let form = CommandForm {
            app,
            exact: schema.is_none(),
            same_record,
            blocked: initial_offer
                .refusal
                .as_ref()
                .filter(|_| initial_offer.blocked)
                .map(M::refusal),
            initial: StoredValue::new(initial),
        };
        if initial_offer.closed && !untrack(|| form.editing() && !form.pending()) {
            return None;
        }
        form.refresh_clean();
        if !form.exact && untrack(|| form.editing()) {
            app.claimed.set_value(true);
        }
        Some(form)
    }
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub fn fields<T: 'static>(self, fields: Fields<M::Command, T>) -> Option<FieldsEditor<M, T>> {
        let form = self.bind(Some(fields.schema()), fields.same_record, fields.initial)?;
        Some(FieldsEditor {
            form,
            input: fields.input,
        })
    }
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub fn edit<T: crate::input::Codec + 'static>(
        self,
        edit: TextEdit<M::Command, T>,
    ) -> Option<Editor<M, T>> {
        let form = self.bind(Some(edit.schema()), None, edit.initial.clone())?;
        Some(Editor {
            form,
            binding: StoredValue::new(edit),
        })
    }
    /// A page can offer a second action with no editable inputs. Only the
    /// exact command reviewed may be sent. The route key locates that action
    /// after a refresh, including a retry after its row has disappeared.
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub fn action(
        self,
        current: Option<M::Command>,
        on_page: impl Fn(&M::Command) -> bool,
    ) -> Option<CommandForm<M>> {
        let app = self.0;
        let bound = match current {
            Some(cmd) if on_page(&cmd) => {
                #[cfg(feature = "check-mounts")]
                if cmd.submission() != crate::form::Submit::Current {
                    wasm_bindgen::throw_str(&format!(
                        "{}: exact controls.action({}) requires const SUBMIT = Submit::Current",
                        M::NAME,
                        cmd.name()
                    ));
                }
                Some(self.bind(None, None, cmd)?)
            }
            Some(_) => return None,
            None => None,
        };
        let held = app
            .draft
            .with_untracked(|d| {
                let d = d.as_ref()?;
                // Without its row, only a removal already sent can still finish.
                let live = bound.is_some() || d.expected.is_some();
                d.confirmation.clone().filter(|_| live)
            })
            .or_else(|| {
                app.completed
                    .with_untracked(|c| Some(c.as_ref()?.initial.clone()))
            })
            .filter(&on_page);
        let initial = if let Some(cmd) = held {
            cmd
        } else if app.draft.with_untracked(Option::is_none)
            && let Some((id, cmd)) = app.waiting(&on_page)
        {
            let allowed = app.model.with_untracked(|model| {
                matches!(
                model, Some(Resident::One(desk))
                    if offer(&desk.model, &cmd).presentation != Presentation::Hidden)
            });
            if !allowed {
                return None;
            }
            let expected = cmd.action().recover()?;
            app.draft.set(Some(Draft {
                presentation: Owner::new(),
                initial: cmd.clone(),
                rejection: None,
                confirmation: Some(cmd.clone()),
                page: true,
                request: Some(id),
                receipt: None,
                expected: Some(expected),
            }));
            cmd
        } else {
            return bound;
        };
        Some(CommandForm {
            app,
            exact: true,
            same_record: None,
            initial: {
                #[cfg(feature = "check-mounts")]
                if initial.submission() != crate::form::Submit::Current {
                    wasm_bindgen::throw_str(&format!(
                        "{}: exact controls.action({}) requires const SUBMIT = Submit::Current",
                        M::NAME,
                        initial.name()
                    ));
                }
                StoredValue::new(initial)
            },
            blocked: None,
        })
    }
    /// Submit a one-shot command (such as claiming a freshly staged blob) directly
    /// through the live replica outbox without opening an interactive `Draft`.
    /// Evaluates local admission first so refusals are surfaced explicitly instead
    /// of silently treated as queued.
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub fn submit_command(self, command: M::Command) -> DirectSubmit {
        let Some(target) = self.0.target else {
            return DirectSubmit::Unavailable;
        };
        let check = self.0.model.with_untracked(|model| {
            let Some(Resident::One(desk)) = model else {
                return Err(DirectSubmit::Unavailable);
            };
            let offered = offer(&desk.model, &command);
            match offered.presentation {
                Presentation::Enabled => Ok(()),
                Presentation::Disabled => Err(DirectSubmit::Refused(
                    offered
                        .refusal
                        .as_ref()
                        .map_or("Action refused.", M::refusal),
                )),
                Presentation::Hidden => Err(DirectSubmit::Unavailable),
            }
        });
        if let Err(outcome) = check {
            return outcome;
        }
        match self.0.submit_direct(At { target, command }) {
            super::replica::Submitted::Waiting(id) => DirectSubmit::Queued(id.0),
            super::replica::Submitted::Shown => DirectSubmit::Applied,
            super::replica::Submitted::Noted => DirectSubmit::Refused("Action refused."),
            super::replica::Submitted::No => DirectSubmit::Unavailable,
        }
    }
    /// Reactive delivery & observation state for a direct submission queued via `submit_command`.
    pub fn track(self, id: Uuid) -> Option<SubmissionState> {
        self.0.submissions.with(|m| m.get(&id).cloned())
    }
    /// Dismiss a terminal (`Applied` or `Refused`) direct submission entry.
    pub fn dismiss_submission(self, id: Uuid) {
        self.0.dismiss_submission(id);
    }
}

/// Outcome of a direct one-shot submission via `Controls::submit_command`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectSubmit {
    Queued(Uuid),
    Applied,
    Refused(&'static str),
    Unavailable,
}
impl<M: Screen> CommandForm<M> {
    pub fn action_label(self) -> String {
        self.initial.with_value(|c| c.action().label.to_owned())
    }
    /// Only a refusal that prevents opening the editor, never an empty field.
    pub fn blocked(self) -> Option<&'static str> {
        self.blocked
    }
    fn matches(self, other: &M::Command) -> bool {
        self.initial.with_value(|c| {
            if self.exact {
                c == other
            } else {
                std::mem::discriminant(c) == std::mem::discriminant(other)
                    && c.action().subject() == other.action().subject()
                    && c.record() == other.record()
                    && self.same_record.is_none_or(|same| same(c, other))
            }
        })
    }
    pub fn editing(self) -> bool {
        self.app.draft.with(|draft| {
            draft.as_ref().is_some_and(|d| {
                if self.exact {
                    d.confirmation.as_ref().is_some_and(|cmd| self.matches(cmd))
                } else {
                    self.matches(&d.initial)
                }
            })
        })
    }
    pub fn receipt(self) -> Option<Uuid> {
        if self.editing() {
            self.app.draft.with(|d| d.as_ref()?.receipt)
        } else {
            None
        }
    }
    pub fn pending(self) -> bool {
        self.receipt().is_some() || matches!(self.app.status.get(), Status::Retry | Status::Sending)
    }
    /// Can this control accept input? Only one record owns the draft.
    /// A separate confirmation action can still act on that draft.
    pub fn ready(self) -> bool {
        // What cannot start is off. Whoever is already typing goes on.
        let closed = self.blocked.is_some() && !self.editing();
        if self.app.status.get() != Status::Ready || closed {
            return false;
        }
        if self.exact {
            return self.receipt().is_none();
        }
        self.app.draft.with(|draft| {
            draft.as_ref().is_none_or(|d| {
                d.receipt.is_none() && d.confirmation.is_none() && self.matches(&d.initial)
            })
        })
    }
    /// The last rejection of this edit. An unrelated status message cannot become a field error.
    pub fn rejection(self) -> Option<&'static str> {
        self.app.draft.with(|d| {
            let draft = d.as_ref()?;
            self.matches(draft.confirmation.as_ref().unwrap_or(&draft.initial))
                .then_some(draft.rejection)
                .flatten()
        })
    }
    /// Mount once inside the active form. One signal per presentation type
    /// survives a projection redraw and ends with this draft. Never serialized.
    /// Keep command values in FieldsEditor, not here.
    pub fn local<T: Default + Send + Sync + 'static>(self) -> Option<RwSignal<T>> {
        struct Local<T>(ArcRwSignal<T>);
        self.app.draft.with_untracked(|d| {
            let d = d.as_ref().filter(|d| self.matches(&d.initial))?;
            // The draft holds the Arc. Each render gets its own arena handle.
            let value = d.presentation.with(|| {
                with_context::<Local<T>, _>(|v| v.0.clone()).unwrap_or_else(|| {
                    let signal = ArcRwSignal::new(T::default());
                    provide_context(Local(signal.clone()));
                    signal
                })
            });
            Some(value.into())
        })
    }
    /// Return true to consume Back before the ordinary dirty-page guard.
    pub fn on_back(self, back: impl Fn() -> bool + 'static) {
        let listener = window_event_listener_untyped("kit:before-leave", move |event| {
            if !event.default_prevented() && self.editing() && (self.pending() || back()) {
                event.prevent_default();
            }
        });
        on_cleanup(move || listener.remove());
    }
    /// The completed page's receipt. An inline save needs no acknowledgment.
    pub fn saved(self) -> Option<Uuid> {
        self.app.completed.with(|result| {
            let saved = result.as_ref()?;
            self.matches(&saved.initial).then_some(saved.receipt)
        })
    }
    /// Did a refresh replace the source command while this editor stayed open?
    pub fn baseline_changed(self) -> bool {
        !self.exact
            && self.editing()
            && self.app.draft.with(|draft| {
                draft
                    .as_ref()
                    .is_some_and(|d| self.initial.with_value(|current| current != &d.initial))
            })
    }
    pub fn changed(self) -> bool {
        !self.exact
            && self.app.draft.with(|d| {
                d.as_ref().is_some_and(|d| {
                    self.matches(&d.initial)
                        && self.app.input.with(|v| v.as_ref() != Some(&d.initial))
                })
            })
    }
    /// Only an open, untouched draft follows its current binding. A prefilled
    /// confirmation can be in flight even when the field never changed.
    fn refresh_clean(self) {
        if self.blocked.is_some()
            || !untrack(|| self.baseline_changed() && !self.changed() && !self.pending())
            || self.app.waiting(|_| true).is_some()
        {
            return;
        }
        let initial = self.initial.get_value();
        self.app.draft.update(|draft| {
            if let Some(d) = draft {
                d.initial = initial.clone();
                d.expected = None;
            }
        });
        self.app.input.set(Some(initial));
    }
    pub fn begin(self) {
        self.start(false);
    }
    /// A route-owned edit may navigate or show another step when saved.
    /// Redrawing that route must not reopen the same form after confirmation.
    pub fn begin_page(self) {
        if untrack(|| self.saved()).is_none() {
            self.start(true);
        }
    }
    fn start(self, page: bool) {
        if self.exact {
            if self.ready() {
                let command = self.initial.get_value();
                self.app.draft.update(|d| match d {
                    Some(d) if d.page && d.confirmation.is_none() && d.receipt.is_none() => {
                        d.rejection = None;
                        d.confirmation = Some(command);
                    }
                    Some(_) => {}
                    // A page of values has no form underneath.
                    None => {
                        *d = Some(Draft {
                            presentation: Owner::new(),
                            initial: command.clone(),
                            rejection: None,
                            page,
                            confirmation: Some(command),
                            request: None,
                            receipt: None,
                            expected: None,
                        });
                    }
                });
            }
            return;
        }
        if self.blocked().is_some() || self.app.draft.with_untracked(Option::is_some) {
            return;
        }
        self.app.completed.set(None);
        self.app.lost.set(None);
        let initial = self.initial.get_value();
        self.app.claimed.set_value(true);
        self.app.message.set(String::new());
        // Recover only the submitted binding. Retry still reuses its original receipt key.
        let mut input = initial.clone();
        let mut expected = None;
        let mut request = None;
        if let Some((id, submitted)) = self.app.waiting(|c| self.matches(c)) {
            request = Some(id);
            // The rule can still say what most requests would write.
            expected = submitted
                .action()
                .recover()
                .or_else(|| self.change(&submitted)?.ok());
            if expected.is_some() || matches!(submitted.action().subject(), Subject::Row(..)) {
                input = submitted;
            }
        }
        self.app.input.set(Some(input));
        self.app.draft.set(Some(Draft {
            presentation: Owner::new(),
            initial,
            rejection: None,
            page,
            confirmation: None,
            request,
            receipt: None,
            expected,
        }));
    }
    fn command(self) -> Option<M::Command> {
        if !self.editing() {
            return None;
        }
        if self.exact {
            Some(self.initial.get_value())
        } else {
            self.app.input.get()
        }
    }
    fn update(self, change: impl FnOnce(&mut M::Command)) {
        if self.ready() && self.editing() {
            self.app.input.update(|c| {
                if let Some(c) = c {
                    change(c)
                }
            });
            if self
                .app
                .draft
                .with_untracked(|d| d.as_ref().is_some_and(|d| d.rejection.is_some()))
            {
                self.app.draft.update(|d| {
                    if let Some(d) = d {
                        d.rejection = None;
                    }
                });
            }
            // Undo can make an older draft clean after its replacement arrived.
            self.refresh_clean();
            self.app.message.set(String::new());
        }
    }
    pub fn cancel(self) {
        if !self.editing() || self.pending() {
            return;
        }
        if self.exact {
            if self.app.input.with_untracked(Option::is_none) {
                self.app.close_editor();
            } else {
                self.app.draft.update(|draft| {
                    if let Some(d) = draft {
                        d.confirmation = None;
                        d.rejection = None;
                    }
                });
            }
            self.app.message.set(String::new());
            self.app.model.notify();
        } else {
            self.app.close_editor();
        }
    }
    fn change(self, command: &M::Command) -> Option<Result<M::Change, M::Refusal>> {
        self.app
            .model
            .with_untracked(|model| match model.as_ref()? {
                Resident::One(desk) => Some(command.action().propose(&desk.model)),
                _ => None,
            })
    }
    fn evaluate(self, command: &M::Command) -> (form::Decision, Option<M::Change>) {
        if self.ready()
            && self.matches(command)
            && let Some(proposal) = self.change(command)
        {
            let stale = self.baseline_changed() && !command.compares();
            let mut decided = form::Decision::assess(
                command.submission(),
                !stale && self.blocked().is_none(),
                self.changed(),
                proposal,
                M::refusal,
            );
            if stale && self.changed() {
                decided.0.hint = decided.0.hint.or(Some(CHANGED));
            }
            decided
        } else {
            (form::Decision::BLOCKED, None)
        }
    }
    /// Read for rendering. Submission evaluates the current replica again.
    /// An action that cannot start says why, before anyone tries.
    pub fn decision(self) -> form::Decision {
        let mut decided = self
            .command()
            .map_or(form::Decision::BLOCKED, |command| self.evaluate(&command).0);
        decided.hint = decided.hint.or(self.blocked);
        decided
    }
    pub fn submit(self) {
        if let Some(command) = self.command()
            && let (_, Some(change)) = self.evaluate(&command)
        {
            self.deliver(command, change);
        }
    }
    fn deliver(self, command: M::Command, change: M::Change) {
        if let Some(target) = self.app.target {
            // An inline edit can let go. A page or a confirmation waits.
            let release = self.app.draft.with_untracked(|d| {
                d.as_ref()
                    .is_some_and(|d| !d.page && d.confirmation.is_none())
            });
            match self.app.submit(At { target, command }, release) {
                Submitted::No => {}
                Submitted::Shown | Submitted::Noted => self.app.close_editor(),
                Submitted::Waiting(id) => self.app.draft.update_untracked(|d| {
                    if let Some(d) = d {
                        d.expected = Some(change);
                        d.request = Some(id);
                    }
                }),
            }
        }
    }
}

pub struct FieldsEditor<M: Screen, T> {
    form: CommandForm<M>,
    input: fn(&mut M::Command) -> Option<&mut T>,
}
impl<M: Screen, T> Copy for FieldsEditor<M, T> {}
impl<M: Screen, T> Clone for FieldsEditor<M, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<M: Screen, T> std::ops::Deref for FieldsEditor<M, T> {
    type Target = CommandForm<M>;
    fn deref(&self) -> &Self::Target {
        &self.form
    }
}
impl<M: Screen, T: Clone> FieldsEditor<M, T> {
    /// Before the first edit, the page and the first change both see the
    /// bound document. An empty draft would lose existing lines on append.
    pub fn value(self) -> T {
        let mut cmd = self
            .command()
            .unwrap_or_else(|| self.form.initial.get_value());
        (self.input)(&mut cmd)
            .expect("bound field must belong to its command")
            .clone()
    }
    pub fn update(self, change: impl FnOnce(&mut T)) {
        self.form.update(|cmd| {
            if let Some(fields) = (self.input)(cmd) {
                change(fields)
            }
        })
    }
}

pub struct Editor<M: Screen, T: 'static = String> {
    form: CommandForm<M>,
    binding: StoredValue<TextEdit<M::Command, T>>,
}
impl<M: Screen, T: 'static> Copy for Editor<M, T> {}
impl<M: Screen, T: 'static> Clone for Editor<M, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<M: Screen, T: 'static> std::ops::Deref for Editor<M, T> {
    type Target = CommandForm<M>;
    fn deref(&self) -> &Self::Target {
        &self.form
    }
}
impl<M: Screen, T: crate::input::Codec + 'static> Editor<M, T> {
    /// Only normalize complete values. Preserve unparseable text for correction.
    pub fn format(self) {
        // A live redraw can blur the old input after its owner was disposed.
        // That input must never format the replacement draft.
        if self.binding.is_disposed() || self.form.initial.is_disposed() {
            return;
        }
        let text = self.value();
        if let Some(value) = crate::input::Draft::<T>::read(&text).emit() {
            let formatted = value.to_string();
            if formatted != text {
                self.set(formatted)
            }
        }
    }
    pub fn label(self) -> &'static str {
        self.binding.with_value(|b| b.label)
    }

    pub fn property(self) -> &'static str {
        self.binding.with_value(|b| b.property)
    }
    pub fn value(self) -> String {
        self.command()
            .and_then(|mut c| self.binding.with_value(|b| (b.field)(&mut c).cloned()))
            .unwrap_or_default()
    }
    pub fn set(self, value: String) {
        self.form.update(|c| {
            self.binding.with_value(|b| {
                if let Some(field) = (b.field)(c) {
                    *field = value
                }
            })
        });
    }
}
